use std::any::Any;
use std::collections::{HashMap, VecDeque};
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use virtax_host_module::MemoryLayerName;
use virtax_machine::VolumeName;

use crate::blocks::Blocks;
use crate::engine::{Engine, EngineError, LayerName, LocalLayer, PointId, Refused, SeenFile, Told};
use crate::link::Link;
use crate::memory::Module;
use crate::wire::{self, Order};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Subject {
    Volume(VolumeName),
    Memory(MemoryLayerName),
    Point(PointId),
    Local,
}

#[derive(Debug, Clone)]
enum Job {
    Warm(VolumeName),
    Freeze {
        volume: VolumeName,
        live: LayerName,
    },
    Save(MemoryLayerName),
    Bring(MemoryLayerName),
    Keep {
        point: PointId,
        state: Vec<u8>,
        seen: Option<SeenFile>,
    },
    Fetch {
        point: PointId,
        seen: bool,
    },
    Drop(VolumeName),
    Grow {
        volume: VolumeName,
        size: u64,
    },
    Forget(Vec<LocalLayer>),
    Local,
}

impl Job {
    fn subject(&self) -> Subject {
        match self {
            Self::Warm(volume)
            | Self::Freeze { volume, .. }
            | Self::Drop(volume)
            | Self::Grow { volume, .. } => Subject::Volume(volume.clone()),
            Self::Save(layer) | Self::Bring(layer) => Subject::Memory(layer.clone()),
            Self::Keep { point, .. } | Self::Fetch { point, .. } => Subject::Point(point.clone()),
            Self::Forget(_) | Self::Local => Subject::Local,
        }
    }

    fn ordered(&self) -> crate::Ordered {
        crate::Ordered {
            order: Some(match self {
                Self::Warm(volume) => crate::ordered::Order::Warm(crate::OrderWarm {
                    volume: volume.as_str().to_owned(),
                }),
                Self::Freeze { volume, live } => {
                    crate::ordered::Order::Freeze(crate::OrderFreeze {
                        volume: volume.as_str().to_owned(),
                        live: live.as_str().to_owned(),
                    })
                }
                Self::Save(layer) => crate::ordered::Order::Save(crate::OrderSave {
                    layer: layer.as_str().to_owned(),
                }),
                Self::Bring(layer) => crate::ordered::Order::Bring(crate::OrderBring {
                    layers: vec![layer.as_str().to_owned()],
                }),
                Self::Keep { point, state, seen } => {
                    crate::ordered::Order::Keep(crate::OrderKeep {
                        point: point.as_str().to_owned(),
                        state: state.clone(),
                        seen: seen.as_ref().map(wire::seen_out),
                    })
                }
                Self::Fetch { point, seen } => crate::ordered::Order::Fetch(crate::OrderFetch {
                    point: point.as_str().to_owned(),
                    seen: *seen,
                }),
                Self::Drop(volume) => crate::ordered::Order::Drop(crate::OrderDrop {
                    volume: volume.as_str().to_owned(),
                }),
                Self::Grow { volume, size } => crate::ordered::Order::Grow(crate::OrderGrow {
                    volume: volume.as_str().to_owned(),
                    size: *size,
                }),
                Self::Forget(layers) => crate::ordered::Order::Forget(crate::OrderForget {
                    layers: layers.iter().map(wire::local_layer_out).collect(),
                }),
                Self::Local => crate::ordered::Order::Local(crate::OrderLocal {}),
            }),
            trace: None,
        }
    }

    fn kind_name(&self) -> Option<&'static str> {
        match self {
            Self::Warm(_) => Some("warm"),
            Self::Freeze { .. } => Some("freeze"),
            Self::Save(_) => Some("save"),
            Self::Bring(_) => Some("bring"),
            Self::Keep { .. } => Some("keep"),
            Self::Fetch { .. } => Some("fetch"),
            Self::Drop(_) => Some("drop"),
            Self::Grow { .. } => Some("grow"),
            Self::Forget(_) => Some("forget"),
            Self::Local => None,
        }
    }
}

struct QueuedJob {
    job: Job,
    trace: Option<virtax_program::TraceContext>,
}

#[derive(Debug, thiserror::Error)]
enum Failed {
    #[error(transparent)]
    Engine(#[from] EngineError),
    #[error("the host module's storage device refused")]
    Module(#[source] std::io::Error),
}

pub struct Orders {
    engine: Arc<Engine>,
    link: Arc<Link>,
    module: Arc<dyn Module>,
    blocks: Arc<Blocks>,
    queues: Mutex<HashMap<Subject, VecDeque<QueuedJob>>>,
}

impl Orders {
    pub fn new(
        engine: Arc<Engine>,
        link: Arc<Link>,
        module: Arc<dyn Module>,
        blocks: Arc<Blocks>,
    ) -> Arc<Self> {
        Arc::new(Self {
            engine,
            link,
            module,
            blocks,
            queues: Mutex::new(HashMap::new()),
        })
    }

    fn queues(&self) -> MutexGuard<'_, HashMap<Subject, VecDeque<QueuedJob>>> {
        self.queues.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn order(self: &Arc<Self>, order: Order) {
        self.order_with_trace(order, None);
    }

    pub fn order_with_trace(
        self: &Arc<Self>,
        order: Order,
        trace: Option<virtax_program::TraceContext>,
    ) {
        tracing::info!(?order, "ordered");
        let jobs = match order {
            Order::Warm(volume) => vec![Job::Warm(volume)],
            Order::Freeze { volume, live } => vec![Job::Freeze { volume, live }],
            Order::Save(layer) => vec![Job::Save(layer)],
            Order::Bring(layers) => layers.into_iter().map(Job::Bring).collect(),
            Order::Keep { point, state, seen } => vec![Job::Keep { point, state, seen }],
            Order::Fetch { point, seen } => vec![Job::Fetch { point, seen }],
            Order::Drop(volume) => vec![Job::Drop(volume)],
            Order::Grow { volume, size } => vec![Job::Grow { volume, size }],
            Order::Forget(layers) => vec![Job::Forget(layers)],
            Order::Local => vec![Job::Local],
        };
        for job in jobs {
            self.queue(QueuedJob {
                job,
                trace: trace.clone(),
            });
        }
    }

    fn queue(self: &Arc<Self>, queued: QueuedJob) {
        let subject = queued.job.subject();
        let mut queues = self.queues();
        if let Some(waiting) = queues.get_mut(&subject) {
            waiting.push_back(queued);
            return;
        }
        queues.insert(subject.clone(), VecDeque::new());
        drop(queues);
        let orders = self.clone();
        let ordered = queued.job.ordered();
        let working = subject.clone();
        let spawned = std::thread::Builder::new()
            .name("virtax-order".into())
            .spawn(move || orders.work(working, queued));
        if let Err(error) = spawned {
            self.queues().remove(&subject);
            self.link.failed(
                ordered,
                format!("cannot start a thread for the order: {error}"),
            );
        }
    }

    fn work(&self, subject: Subject, first: QueuedJob) {
        let mut queued = first;
        loop {
            let span = queued.job.kind_name().map(|kind| {
                let span = tracing::info_span!(
                    parent: None,
                    "virtax.storage.order",
                    otel.name = virtax_program::telemetry::metrics::spans::STORAGE_ORDER,
                    "virtax.storage.order" = kind,
                );
                virtax_program::telemetry::propagate::parent_span(&span, queued.trace.as_ref());
                span
            });
            let _entered = span.as_ref().map(tracing::Span::enter);
            let job = &queued.job;
            match std::panic::catch_unwind(AssertUnwindSafe(|| self.carry_out(job))) {
                Ok(Ok(())) => {}
                Ok(Err(error)) => self.link.failed(job.ordered(), causes(&error)),
                Err(panic) => {
                    let why = panicked(panic.as_ref());
                    tracing::error!(?job, %why, "carrying out an order panicked; it is answered as failed and the next order goes on");
                    self.link.failed(
                        job.ordered(),
                        format!("the storage server failed while carrying it out: {why}"),
                    );
                }
            }
            drop(_entered);
            drop(span);
            let mut queues = self.queues();
            match queues.get_mut(&subject).and_then(VecDeque::pop_front) {
                Some(next) => queued = next,
                None => {
                    queues.remove(&subject);
                    return;
                }
            }
        }
    }

    fn carry_out(&self, job: &Job) -> Result<(), Failed> {
        match job {
            Job::Warm(volume) => {
                self.engine.warm(volume)?;
                self.link.tell(Told::Warm(volume.clone()));
            }
            Job::Keep { point, state, seen } => {
                self.engine.keep_state_seeing(point, state, seen.as_ref())?;
            }
            Job::Fetch { point, seen } => {
                self.engine.fetch_state_seeing(point, *seen)?;
            }
            Job::Drop(volume) => {
                self.blocks.let_go(volume);
                self.engine.drop_volume(volume)?;
            }
            Job::Grow { volume, size } => {
                if self.engine.grow(volume, *size)? {
                    self.blocks.grown(volume);
                }
            }
            Job::Freeze { volume, live } => {
                self.engine.freeze(volume, live.clone())?;
            }
            Job::Save(layer) => {
                let source = self.module.outgoing(layer).map_err(Failed::Module)?;
                self.engine.save_memory(layer, source.as_ref())?;
                tracing::info!(%layer, "saved");
            }
            Job::Local => {
                self.link.tell(Told::Local(self.engine.local_layers()?));
            }
            Job::Forget(layers) => {
                let refused = self.engine.forget(layers)?;
                if !refused.is_empty() {
                    self.link.refused(
                        Job::Forget(refused_layers(&refused)).ordered(),
                        in_use(&refused),
                    );
                }
            }
            Job::Bring(layer) => {
                let sink = match self.module.incoming(layer) {
                    Ok(sink) => sink,
                    Err(refused)
                        if refused.raw_os_error() == Some(libc::EPERM)
                            && self.module.outgoing(layer).is_ok() =>
                    {
                        tracing::info!(%layer, "the layer of memory is here and whole already; it is not brought again");
                        self.link.tell(Told::Here(layer.clone()));
                        return Ok(());
                    }
                    Err(refused) => return Err(Failed::Module(refused)),
                };
                self.engine.bring_memory(layer, sink.as_ref())?;
                tracing::info!(%layer, "brought");
                self.link.tell(Told::Here(layer.clone()));
            }
        }
        Ok(())
    }
}

fn refused_layers(refused: &[Refused]) -> Vec<LocalLayer> {
    refused
        .iter()
        .map(|refused| refused.layer.clone())
        .collect()
}

fn in_use(refused: &[Refused]) -> String {
    let each: Vec<String> = refused
        .iter()
        .map(|Refused { layer, by }| format!("{layer} is {by}"))
        .collect();
    format!("still in use on this worker: {}", each.join(", "))
}

fn panicked(panic: &(dyn Any + Send)) -> String {
    match (panic.downcast_ref::<&str>(), panic.downcast_ref::<String>()) {
        (Some(why), _) => (*why).to_owned(),
        (_, Some(why)) => why.clone(),
        _ => "a panic that says nothing".to_owned(),
    }
}

fn causes(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::engine::{EngineConfig, NodeName, PageSink, PageSource};
    use crate::vhost;

    struct Panicking;

    impl Module for Panicking {
        fn outgoing(&self, layer: &MemoryLayerName) -> std::io::Result<Box<dyn PageSource>> {
            panic!("the module broke on {layer}");
        }

        fn incoming(&self, _: &MemoryLayerName) -> std::io::Result<Box<dyn PageSink>> {
            Err(std::io::Error::other("no memory comes in here"))
        }
    }

    struct Plenty;

    impl vhost::Room for Plenty {
        fn free(&self) -> std::io::Result<vhost::Free> {
            Ok(vhost::Free {
                free: 1 << 40,
                total: 1 << 40,
            })
        }
    }

    #[test]
    fn an_order_whose_carrying_out_panics_is_answered_as_failed_and_the_next_one_goes_on() {
        let directory = tempfile::tempdir().unwrap();
        let link = Link::new();
        let engine = Engine::new(EngineConfig {
            node: NodeName::from("worker-test"),
            local: directory.path().to_path_buf(),
            pools: HashMap::new(),
            chunk: crate::engine::CHUNK,
            segment: crate::engine::SEGMENT,
            cluster: link.clone(),
            pieces: 4,
        })
        .unwrap();
        let blocks = Arc::new(Blocks::new(
            engine.clone(),
            vhost::Watcher::start(Arc::new(Plenty), vhost::BUDGET).unwrap(),
            directory.path().join("vhost"),
            1,
        ));
        let orders = Orders::new(engine, link.clone(), Arc::new(Panicking), blocks);
        let layer = MemoryLayerName::try_from("mem_panics".to_owned()).unwrap();
        orders.order(Order::Save(layer.clone()));
        orders.order(Order::Save(layer));
        let started = Instant::now();
        while link.failures().len() < 2 {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "answered: {:?}",
                link.failures()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        for failed in link.failures() {
            assert!(
                failed.why.contains("the module broke on mem_panics"),
                "{}",
                failed.why
            );
            assert!(matches!(
                failed.order.and_then(|order| order.order),
                Some(crate::ordered::Order::Save(_))
            ));
        }
        assert!(orders.queues().is_empty(), "nothing waits behind the panic");
    }

    struct HeldWhole;

    struct NoPages;

    impl PageSource for NoPages {
        fn pages(&self) -> Vec<crate::engine::Pages> {
            Vec::new()
        }

        fn read(&self, _: u64, _: &mut [u8]) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Module for HeldWhole {
        fn outgoing(&self, _: &MemoryLayerName) -> std::io::Result<Box<dyn PageSource>> {
            Ok(Box::new(NoPages))
        }

        fn incoming(&self, _: &MemoryLayerName) -> std::io::Result<Box<dyn PageSink>> {
            Err(std::io::Error::from_raw_os_error(libc::EPERM))
        }
    }

    #[test]
    fn a_bring_of_a_layer_the_module_holds_whole_already_is_answered_here() {
        let directory = tempfile::tempdir().unwrap();
        let link = Link::new();
        let engine = Engine::new(EngineConfig {
            node: NodeName::from("worker-test"),
            local: directory.path().to_path_buf(),
            pools: HashMap::new(),
            chunk: crate::engine::CHUNK,
            segment: crate::engine::SEGMENT,
            cluster: link.clone(),
            pieces: 4,
        })
        .unwrap();
        let blocks = Arc::new(Blocks::new(
            engine.clone(),
            vhost::Watcher::start(Arc::new(Plenty), vhost::BUDGET).unwrap(),
            directory.path().join("vhost"),
            1,
        ));
        let orders = Orders::new(engine, link.clone(), Arc::new(HeldWhole), blocks);
        let layer = MemoryLayerName::try_from("mem_here".to_owned()).unwrap();
        orders.order(Order::Bring(vec![layer.clone()]));
        let started = Instant::now();
        while !link.said_here(&layer) {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "failed: {:?}",
                link.failures()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(link.failures().is_empty(), "{:?}", link.failures());
    }
}
