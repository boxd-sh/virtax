use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio_stream::wrappers::UnboundedReceiverStream;
use tonic::{Request, Response, Status, Streaming};
use virtax_host_module::MemoryLayerName;
use virtax_machine::VolumeName;

use crate::engine::{
    AnyLayer, Asking, Cluster, LayerName, NoSuchLayer, NoSuchPoint, NoSuchVolume, PointId,
    PoolFull, PoolName, SeenFile, Segment, Told, Volume,
};
use crate::orders::Orders;
use crate::wire;

struct Waiting {
    ask: crate::asked::Ask,
    answer: SyncSender<crate::answered::To>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Served {
    Warm,
    Dropped,
}

#[derive(Default)]
struct Said {
    served: BTreeMap<VolumeName, Served>,
    kept: BTreeSet<PointId>,
    fetched: BTreeMap<PointId, (Vec<u8>, Option<SeenFile>)>,
    frozen: BTreeMap<VolumeName, LayerName>,
    pushed: BTreeMap<LayerName, u64>,
    whole: HashSet<AnyLayer>,
    here: HashSet<MemoryLayerName>,
    saving: HashMap<MemoryLayerName, (u64, u64)>,
    given_back: BTreeMap<LayerName, BTreeSet<(PoolName, u64)>>,
    failed: Vec<crate::TellFailed>,
    sizes: Option<crate::TellSizes>,
}

impl Said {
    fn remember(&mut self, told: &Told) {
        match told {
            Told::Warm(volume) => {
                self.served.insert(volume.clone(), Served::Warm);
            }
            Told::Dropped(volume) => {
                self.served.insert(volume.clone(), Served::Dropped);
            }
            Told::Kept(point) => {
                self.kept.insert(point.clone());
            }
            Told::Fetched { point, state, seen } => {
                self.fetched
                    .insert(point.clone(), (state.clone(), seen.clone()));
            }
            Told::Frozen { volume, live } => {
                self.frozen.insert(volume.clone(), live.clone());
            }
            Told::Pushed { layer, through } => {
                let kept = self.pushed.entry(layer.clone()).or_insert(*through);
                *kept = (*kept).max(*through);
            }
            Told::Saving { layer, saved, of } => {
                self.saving.insert(layer.clone(), (*saved, *of));
            }
            Told::Whole(layer) => {
                if let AnyLayer::Memory(memory) = layer {
                    self.saving.remove(memory);
                }
                self.whole.insert(layer.clone());
            }
            Told::Here(layer) => {
                self.here.insert(layer.clone());
            }
            Told::GivenBack { layer, segments } => {
                self.given_back
                    .entry(layer.clone())
                    .or_default()
                    .extend(segments.iter().cloned());
            }
            Told::Local(_) | Told::Disk(_) | Told::Waiting(_) => {}
        }
    }

    fn all(&self) -> impl Iterator<Item = crate::Told> + '_ {
        let frozen = self.frozen.iter().map(|(volume, live)| Told::Frozen {
            volume: volume.clone(),
            live: live.clone(),
        });
        let pushed = self.pushed.iter().map(|(layer, through)| Told::Pushed {
            layer: layer.clone(),
            through: *through,
        });
        let whole = self.whole.iter().cloned().map(Told::Whole);
        let here = self.here.iter().cloned().map(Told::Here);
        let saving = self.saving.iter().map(|(layer, (saved, of))| Told::Saving {
            layer: layer.clone(),
            saved: *saved,
            of: *of,
        });
        let served = self.served.iter().map(|(volume, served)| match served {
            Served::Warm => Told::Warm(volume.clone()),
            Served::Dropped => Told::Dropped(volume.clone()),
        });
        let kept = self.kept.iter().cloned().map(Told::Kept);
        let fetched = self
            .fetched
            .iter()
            .map(|(point, (state, seen))| Told::Fetched {
                point: point.clone(),
                state: state.clone(),
                seen: seen.clone(),
            });
        let given_back = self
            .given_back
            .iter()
            .map(|(layer, segments)| Told::GivenBack {
                layer: layer.clone(),
                segments: segments.iter().cloned().collect(),
            });
        let failed = self.failed.iter().cloned().map(|failed| crate::Told {
            told: Some(crate::told::Told::Failed(failed)),
        });
        let sizes = self.sizes.iter().cloned().map(|sizes| crate::Told {
            told: Some(crate::told::Told::Sizes(sizes)),
        });
        served
            .chain(frozen)
            .chain(pushed)
            .chain(whole)
            .chain(here)
            .chain(saving)
            .chain(kept)
            .chain(fetched)
            .chain(given_back)
            .map(|told| wire::told(&told))
            .chain(failed)
            .chain(sizes)
    }
}

type Outgoing = Result<crate::TalkAnswer, Status>;

struct Talk {
    id: u64,
    out: UnboundedSender<Outgoing>,
}

#[derive(Default)]
struct State {
    next_question: u64,
    next_talk: u64,
    waiting: BTreeMap<u64, Waiting>,
    said: Said,
    talk: Option<Talk>,
    stopped: bool,
    background_asks: usize,
}

/// How many asks for background work may wait for the worker's answer at
/// once: an ask a machine waits on is sent at once, and the worker, which
/// answers in turn, has at most this many asks of background work before it.
pub const BACKGROUND_ASKS: usize = 2;

#[derive(Default)]
pub struct Link {
    state: Mutex<State>,
    freed: std::sync::Condvar,
}

fn asked(question: u64, ask: crate::asked::Ask) -> crate::TalkAnswer {
    crate::TalkAnswer {
        said: Some(crate::talk_answer::Said::Asked(crate::Asked {
            question,
            ask: Some(ask),
        })),
    }
}

fn telling(told: crate::Told) -> crate::TalkAnswer {
    crate::TalkAnswer {
        said: Some(crate::talk_answer::Said::Told(told)),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Remembered {
    Yes,
    No,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the storage server is stopping")]
pub struct Stopped;

impl Link {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn open(&self, out: UnboundedSender<Outgoing>) -> u64 {
        let mut state = self.state();
        state.next_talk += 1;
        let id = state.next_talk;
        let repeated = state
            .waiting
            .iter()
            .map(|(question, waiting)| asked(*question, waiting.ask.clone()))
            .chain(state.said.all().map(telling));
        for message in repeated {
            if out.send(Ok(message)).is_err() {
                break;
            }
        }
        if state.talk.replace(Talk { id, out }).is_some() {
            tracing::info!("the worker opened the link again; the earlier conversation is over");
        }
        id
    }

    fn close(&self, id: u64) {
        let mut state = self.state();
        if state.talk.as_ref().is_some_and(|talk| talk.id == id) {
            state.talk = None;
            tracing::info!("the worker closed the link");
        }
    }

    fn answer(&self, answered: crate::Answered) {
        let Some(to) = answered.to else {
            tracing::warn!(question = answered.question, "an answer to nothing");
            return;
        };
        let mut state = self.state();
        let Some(waiting) = state.waiting.get(&answered.question) else {
            tracing::warn!(
                question = answered.question,
                "an answer to a question that is not waiting"
            );
            return;
        };
        if wire::asked_kind(&waiting.ask) != wire::answered_kind(&to) {
            tracing::warn!(
                question = answered.question,
                "an answer of the wrong kind; the question waits for another"
            );
            return;
        }
        if let Some(waiting) = state.waiting.remove(&answered.question) {
            let _ = waiting.answer.send(to);
        }
    }

    pub fn unanswerable(&self) -> bool {
        let state = self.state();
        state.stopped || (state.talk.is_none() && !state.waiting.is_empty())
    }

    pub fn stop(&self) {
        let mut state = self.state();
        state.stopped = true;
        state.waiting.clear();
        state.talk = None;
        self.freed.notify_all();
    }

    fn ask(&self, ask: crate::asked::Ask) -> Result<crate::answered::To, Stopped> {
        let background = virtax_pool::class() == virtax_pool::Class::Background;
        let (answer, answered) = sync_channel(1);
        {
            let mut state = self.state();
            while background && !state.stopped && state.background_asks >= BACKGROUND_ASKS {
                state = self
                    .freed
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            if state.stopped {
                return Err(Stopped);
            }
            if background {
                state.background_asks += 1;
            }
            state.next_question += 1;
            let question = state.next_question;
            if let Some(talk) = &state.talk {
                let _ = talk.out.send(Ok(asked(question, ask.clone())));
            }
            tracing::debug!(question, kind = ?wire::asked_kind(&ask), "asking the worker");
            state.waiting.insert(question, Waiting { ask, answer });
        }
        let got = answered.recv().map_err(|_| Stopped);
        if background {
            let mut state = self.state();
            state.background_asks = state.background_asks.saturating_sub(1);
            self.freed.notify_all();
        }
        got
    }

    fn ask_until_read<T, E>(
        &self,
        ask: crate::asked::Ask,
        read: impl Fn(crate::answered::To) -> Result<Result<T, E>, wire::Unreadable>,
    ) -> Result<T, Asking<E>> {
        loop {
            let to = self
                .ask(ask.clone())
                .map_err(|Stopped| Asking::Unanswered(Stopped.to_string()))?;
            match read(to) {
                Ok(answer) => return answer.map_err(Asking::No),
                Err(error) => tracing::warn!(%error, "asking again"),
            }
        }
    }

    pub fn tell(&self, told: Told) {
        let mut state = self.state();
        state.said.remember(&told);
        if let Some(talk) = &state.talk {
            let _ = talk.out.send(Ok(telling(wire::told(&told))));
        }
        tracing::debug!(?told, "told the worker");
    }

    /// Tells the worker how large each pool volume is, now and on every
    /// reconnection.
    pub fn sizes(&self, sizes: impl IntoIterator<Item = (String, u64)>) {
        let told = crate::TellSizes {
            pools: sizes
                .into_iter()
                .map(|(pool, size)| crate::PoolSize { pool, size })
                .collect(),
        };
        let mut state = self.state();
        state.said.sizes = Some(told.clone());
        if let Some(talk) = &state.talk {
            let _ = talk.out.send(Ok(telling(crate::Told {
                told: Some(crate::told::Told::Sizes(told)),
            })));
        }
    }

    pub fn failed(&self, order: crate::Ordered, why: String) {
        self.fail(order, why, Remembered::Yes);
    }

    #[cfg(test)]
    pub fn failures(&self) -> Vec<crate::TellFailed> {
        self.state().said.failed.clone()
    }

    #[cfg(test)]
    pub fn said_here(&self, layer: &MemoryLayerName) -> bool {
        self.state().said.here.contains(layer)
    }

    pub fn refused(&self, order: crate::Ordered, why: String) {
        self.fail(order, why, Remembered::No);
    }

    fn fail(&self, order: crate::Ordered, why: String, remembered: Remembered) {
        tracing::warn!(?order, %why, "an order failed");
        let failed = crate::TellFailed {
            order: Some(order),
            why,
        };
        let mut state = self.state();
        if remembered == Remembered::Yes {
            state.said.failed.push(failed.clone());
        }
        if let Some(talk) = &state.talk {
            let _ = talk.out.send(Ok(telling(crate::Told {
                told: Some(crate::told::Told::Failed(failed)),
            })));
        }
    }
}

impl Cluster for Link {
    fn volume(&self, volume: &VolumeName) -> Result<(Volume, Vec<Segment>), Asking<NoSuchVolume>> {
        self.ask_until_read(
            crate::asked::Ask::Volume(crate::AskVolume {
                volume: volume.as_str().to_owned(),
            }),
            wire::volume_answer,
        )
    }

    fn segment(&self, layer: AnyLayer) -> Result<Segment, Asking<PoolFull>> {
        self.ask_until_read(
            crate::asked::Ask::Segment(crate::AskSegment {
                layer: Some(wire::any_layer_out(&layer)),
            }),
            wire::segment_answer,
        )
    }

    fn layer(&self, layer: &MemoryLayerName) -> Result<Vec<Segment>, Asking<NoSuchLayer>> {
        self.ask_until_read(
            crate::asked::Ask::Layer(crate::AskLayer {
                layer: layer.as_str().to_owned(),
            }),
            wire::layer_answer,
        )
    }

    fn state(&self, point: &PointId) -> Result<Vec<Segment>, Asking<NoSuchPoint>> {
        self.ask_until_read(
            crate::asked::Ask::State(crate::AskState {
                point: point.as_str().to_owned(),
            }),
            wire::state_answer,
        )
    }

    fn tell(&self, told: Told) {
        Link::tell(self, told);
    }
}

pub struct LinkService {
    pub link: Arc<Link>,
    pub orders: Arc<Orders>,
}

#[tonic::async_trait]
impl crate::storage_link_server::StorageLink for LinkService {
    async fn talk(
        &self,
        request: Request<Streaming<crate::TalkRequest>>,
    ) -> Result<Response<tonic::codegen::BoxStream<crate::TalkAnswer>>, Status> {
        let mut from_worker = request.into_inner();
        let (out, said) = unbounded_channel();
        let id = self.link.open(out);
        tracing::info!("the worker opened the link");
        self.orders.order(wire::Order::Local);
        let link = self.link.clone();
        let orders = self.orders.clone();
        tokio::spawn(async move {
            loop {
                match from_worker.message().await {
                    Ok(Some(message)) => match message.from_worker {
                        Some(crate::talk_request::FromWorker::Answered(answered)) => {
                            link.answer(answered);
                        }
                        Some(crate::talk_request::FromWorker::Ordered(ordered)) => {
                            let trace =
                                ordered
                                    .trace
                                    .as_ref()
                                    .map(|t| virtax_program::TraceContext {
                                        traceparent: t.traceparent.clone(),
                                        tracestate: t.tracestate.clone(),
                                    });
                            match wire::order(ordered.clone()) {
                                Ok(order) => orders.order_with_trace(order, trace),
                                Err(error) => link.failed(ordered, error.to_string()),
                            }
                        }
                        None => tracing::warn!("the worker said nothing in a message"),
                    },
                    Ok(None) => break,
                    Err(status) => {
                        tracing::info!(%status, "the link broke");
                        break;
                    }
                }
            }
            link.close(id);
        });
        Ok(Response::new(Box::pin(UnboundedReceiverStream::new(said))))
    }
}
