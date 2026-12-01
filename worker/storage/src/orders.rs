use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use virtax_host_module::MemoryLayerName;
use virtax_machine::VolumeName;

use crate::blocks::Blocks;
use crate::engine::{Engine, EngineError, LayerName, PointId, Told};
use crate::link::Link;
use crate::memory::Module;
use crate::wire::Order;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Subject {
    Volume(VolumeName),
    Memory(MemoryLayerName),
    Point(PointId),
}

#[derive(Debug, Clone)]
enum Job {
    Warm(VolumeName),
    Freeze { volume: VolumeName, live: LayerName },
    Save(MemoryLayerName),
    Bring(MemoryLayerName),
    Keep { point: PointId, state: Vec<u8> },
    Fetch(PointId),
    Drop(VolumeName),
}

impl Job {
    fn subject(&self) -> Subject {
        match self {
            Self::Warm(volume) | Self::Freeze { volume, .. } | Self::Drop(volume) => {
                Subject::Volume(volume.clone())
            }
            Self::Save(layer) | Self::Bring(layer) => Subject::Memory(layer.clone()),
            Self::Keep { point, .. } | Self::Fetch(point) => Subject::Point(point.clone()),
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
                Self::Keep { point, state } => crate::ordered::Order::Keep(crate::OrderKeep {
                    point: point.as_str().to_owned(),
                    state: state.clone(),
                }),
                Self::Fetch(point) => crate::ordered::Order::Fetch(crate::OrderFetch {
                    point: point.as_str().to_owned(),
                }),
                Self::Drop(volume) => crate::ordered::Order::Drop(crate::OrderDrop {
                    volume: volume.as_str().to_owned(),
                }),
            }),
        }
    }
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
    queues: Mutex<HashMap<Subject, VecDeque<Job>>>,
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

    fn queues(&self) -> MutexGuard<'_, HashMap<Subject, VecDeque<Job>>> {
        self.queues.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn order(self: &Arc<Self>, order: Order) {
        tracing::info!(?order, "ordered");
        let jobs = match order {
            Order::Warm(volume) => vec![Job::Warm(volume)],
            Order::Freeze { volume, live } => vec![Job::Freeze { volume, live }],
            Order::Save(layer) => vec![Job::Save(layer)],
            Order::Bring(layers) => layers.into_iter().map(Job::Bring).collect(),
            Order::Keep { point, state } => vec![Job::Keep { point, state }],
            Order::Fetch(point) => vec![Job::Fetch(point)],
            Order::Drop(volume) => vec![Job::Drop(volume)],
        };
        for job in jobs {
            self.queue(job);
        }
    }

    fn queue(self: &Arc<Self>, job: Job) {
        let subject = job.subject();
        let mut queues = self.queues();
        if let Some(waiting) = queues.get_mut(&subject) {
            waiting.push_back(job);
            return;
        }
        queues.insert(subject.clone(), VecDeque::new());
        drop(queues);
        let orders = self.clone();
        let ordered = job.ordered();
        let working = subject.clone();
        let spawned = std::thread::Builder::new()
            .name("virtax-order".into())
            .spawn(move || orders.work(working, job));
        if let Err(error) = spawned {
            self.queues().remove(&subject);
            self.link.failed(
                ordered,
                format!("cannot start a thread for the order: {error}"),
            );
        }
    }

    fn work(&self, subject: Subject, first: Job) {
        let mut job = first;
        loop {
            if let Err(error) = self.carry_out(&job) {
                self.link.failed(job.ordered(), causes(&error));
            }
            let mut queues = self.queues();
            match queues.get_mut(&subject).and_then(VecDeque::pop_front) {
                Some(next) => job = next,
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
            Job::Keep { point, state } => {
                self.engine.keep_state(point, state)?;
            }
            Job::Fetch(point) => {
                self.engine.fetch_state(point)?;
            }
            Job::Drop(volume) => {
                self.blocks.let_go(volume);
                self.engine.drop_volume(volume)?;
            }
            Job::Freeze { volume, live } => {
                self.engine.freeze(volume, live.clone())?;
            }
            Job::Save(layer) => {
                let source = self.module.outgoing(layer).map_err(Failed::Module)?;
                self.engine.save_memory(layer, source.as_ref())?;
                tracing::info!(%layer, "saved");
            }
            Job::Bring(layer) => {
                let sink = self.module.incoming(layer).map_err(Failed::Module)?;
                self.engine.bring_memory(layer, sink.as_ref())?;
                tracing::info!(%layer, "brought");
                self.link.tell(Told::Here(layer.clone()));
            }
        }
        Ok(())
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
