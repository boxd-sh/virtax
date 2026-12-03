use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, watch};
use tokio_stream::wrappers::ReceiverStream;
use virtax_storage as wire;
use virtax_storage::storage_link_client::StorageLinkClient;

use crate::cluster::Cluster;
use crate::names::*;
use crate::state::{AnyLayer, Change, Saved, segment, wire_layer};

const AGAIN: Duration = Duration::from_millis(500);
const KNOWING: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum LocalLayer {
    Disk(LayerName),
    Memory(MemoryLayerName),
}

impl From<LocalLayer> for wire::AnyLayer {
    fn from(layer: LocalLayer) -> Self {
        Self {
            kind: Some(match layer {
                LocalLayer::Disk(name) => wire::any_layer::Kind::Disk(name.0),
                LocalLayer::Memory(name) => wire::any_layer::Kind::Memory(name.0),
            }),
        }
    }
}

impl TryFrom<wire::AnyLayer> for LocalLayer {
    type Error = ();

    fn try_from(layer: wire::AnyLayer) -> Result<Self, ()> {
        match layer.kind.ok_or(())? {
            wire::any_layer::Kind::Disk(name) => Ok(LocalLayer::Disk(name.into())),
            wire::any_layer::Kind::Memory(name) => Ok(LocalLayer::Memory(name.into())),
            wire::any_layer::Kind::State(_) => Err(()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Order {
    Warm(VolumeName),
    Freeze {
        volume: VolumeName,
        live: LayerName,
    },
    Save(MemoryLayerName),
    Bring(Vec<MemoryLayerName>),
    Keep {
        point: PointId,
        state: Saved,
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

impl From<Order> for wire::Ordered {
    fn from(order: Order) -> Self {
        ordered_wire(order, None)
    }
}

fn ordered_wire(order: Order, trace: Option<virtax_program::TraceContext>) -> wire::Ordered {
    use wire::ordered::Order as O;
    let trace = match &order {
        Order::Local => None,
        _ => trace.map(|tc| wire::TraceContext {
            traceparent: tc.traceparent,
            tracestate: tc.tracestate,
        }),
    };
    wire::Ordered {
        order: Some(match order {
            Order::Warm(volume) => O::Warm(wire::OrderWarm { volume: volume.0 }),
            Order::Freeze { volume, live } => O::Freeze(wire::OrderFreeze {
                volume: volume.0,
                live: live.0,
            }),
            Order::Save(layer) => O::Save(wire::OrderSave { layer: layer.0 }),
            Order::Bring(layers) => O::Bring(wire::OrderBring {
                layers: layers.into_iter().map(|layer| layer.0).collect(),
            }),
            Order::Keep { point, state, seen } => O::Keep(wire::OrderKeep {
                point: point.0,
                state: state.0,
                seen: seen.map(|seen| wire::Seen {
                    assets: seen.assets,
                    file: seen.file.display().to_string(),
                }),
            }),
            Order::Fetch { point, seen } => O::Fetch(wire::OrderFetch {
                point: point.0,
                seen,
            }),
            Order::Drop(volume) => O::Drop(wire::OrderDrop { volume: volume.0 }),
            Order::Grow { volume, size } => O::Grow(wire::OrderGrow {
                volume: volume.0,
                size,
            }),
            Order::Forget(layers) => O::Forget(wire::OrderForget {
                layers: layers.into_iter().map(Into::into).collect(),
            }),
            Order::Local => O::Local(wire::OrderLocal {}),
        }),
        trace,
    }
}

impl TryFrom<wire::Ordered> for Order {
    type Error = ();

    fn try_from(ordered: wire::Ordered) -> Result<Self, ()> {
        use wire::ordered::Order as O;
        Ok(match ordered.order.ok_or(())? {
            O::Warm(warm) => Order::Warm(warm.volume.into()),
            O::Freeze(freeze) => Order::Freeze {
                volume: freeze.volume.into(),
                live: freeze.live.into(),
            },
            O::Save(save) => Order::Save(save.layer.into()),
            O::Bring(bring) => Order::Bring(bring.layers.into_iter().map(Into::into).collect()),
            O::Keep(keep) => Order::Keep {
                point: keep.point.into(),
                state: Saved(keep.state),
                seen: keep.seen.map(SeenFile::from),
            },
            O::Fetch(fetch) => Order::Fetch {
                point: fetch.point.into(),
                seen: fetch.seen,
            },
            O::Drop(drop) => Order::Drop(drop.volume.into()),
            O::Forget(forget) => Order::Forget(
                forget
                    .layers
                    .into_iter()
                    .map(LocalLayer::try_from)
                    .collect::<Result<_, _>>()?,
            ),
            O::Local(wire::OrderLocal {}) => Order::Local,
            O::Grow(grow) => Order::Grow {
                volume: grow.volume.into(),
                size: grow.size,
            },
        })
    }
}

/// An oci machine's assets exactly as it saw them, as one file on this
/// worker, with their name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenFile {
    pub assets: String,
    pub file: PathBuf,
}

impl From<wire::Seen> for SeenFile {
    fn from(seen: wire::Seen) -> Self {
        Self {
            assets: seen.assets,
            file: seen.file.into(),
        }
    }
}

/// `saved` of the `of` bytes of a layer of memory are in the pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Saving {
    pub saved: u64,
    pub of: u64,
}

#[derive(Debug, Default)]
pub struct Heard {
    pub failed: Vec<(Order, String)>,
    pub warm: BTreeSet<VolumeName>,
    pub dropped: BTreeSet<VolumeName>,
    pub fetched: BTreeMap<PointId, Saved>,
    /// How far each save of a layer of memory this worker's storage server
    /// is making has come, until the layer is whole.
    pub saving: BTreeMap<MemoryLayerName, Saving>,
    pub seen: BTreeMap<PointId, SeenFile>,
    pub frozen: BTreeMap<VolumeName, LayerName>,
    pub local: Option<Vec<LocalLayer>>,
    pub kept: BTreeSet<PointId>,
    pub saved: BTreeSet<MemoryLayerName>,
}

pub struct Hearing {
    heard: Mutex<Heard>,
    changed: watch::Sender<u64>,
    unanswered: Mutex<Vec<Order>>,
    last_heard: Mutex<Instant>,
    disk: Mutex<Option<Disk>>,
}

/// The worker's own disk for local data, as the storage server last told it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Disk {
    pub size: u64,
    pub used: u64,
    pub unpushed: u64,
    pub cached: u64,
}

impl Default for Hearing {
    fn default() -> Self {
        Self {
            heard: Mutex::default(),
            changed: watch::Sender::default(),
            unanswered: Mutex::default(),
            last_heard: Mutex::new(Instant::now()),
            disk: Mutex::new(None),
        }
    }
}

impl Order {
    /// Whether the storage server answers the order, by telling what it
    /// did or that it failed.
    fn is_answered(&self) -> bool {
        match self {
            Order::Warm(_)
            | Order::Freeze { .. }
            | Order::Save(_)
            | Order::Bring(_)
            | Order::Keep { .. }
            | Order::Fetch { .. }
            | Order::Drop(_) => true,
            Order::Grow { .. } | Order::Forget(_) | Order::Local => false,
        }
    }

    /// Whether the order may be given again while the storage server may
    /// still be carrying it out: what it does a second time changes nothing.
    /// A save or a bring writes a layer of memory again, and a freeze makes
    /// another layer, so those are given once only.
    pub fn is_repeatable(&self) -> bool {
        match self {
            Order::Warm(_) | Order::Keep { .. } | Order::Fetch { .. } | Order::Drop(_) => true,
            Order::Freeze { .. }
            | Order::Save(_)
            | Order::Bring(_)
            | Order::Grow { .. }
            | Order::Forget(_)
            | Order::Local => false,
        }
    }

    /// Whether `other` is the same order, for the same thing.
    fn same(&self, other: &Order) -> bool {
        match (self, other) {
            (Order::Keep { point, .. }, Order::Keep { point: other, .. }) => point == other,
            _ => self == other,
        }
    }
}

impl Hearing {
    pub fn disk(&self) -> Option<Disk> {
        *self
            .disk
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn told_disk(&self, disk: Disk) {
        *self
            .disk
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(disk);
    }

    fn change(&self, change: impl FnOnce(&mut Heard)) {
        change(&mut self.heard.lock().expect("what was heard is not poisoned"));
        self.changed.send_modify(|generation| *generation += 1);
    }

    pub fn read<T>(&self, look: impl FnOnce(&Heard) -> T) -> T {
        look(&self.heard.lock().expect("what was heard is not poisoned"))
    }

    pub fn failure(&self, of: &dyn Fn(&Order) -> bool) -> Option<(Order, String)> {
        let mut heard = self.heard.lock().expect("what was heard is not poisoned");
        let at = heard.failed.iter().position(|(order, _)| of(order))?;
        Some(heard.failed.remove(at))
    }

    pub fn changes(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    /// The orders the storage server has not answered yet that `of` picks.
    pub fn unanswered(&self, of: &dyn Fn(&Order) -> bool) -> Vec<Order> {
        self.unanswered
            .lock()
            .expect("the unanswered orders are not poisoned")
            .iter()
            .filter(|order| of(order))
            .cloned()
            .collect()
    }

    /// How long the storage server has said nothing at all.
    pub fn silent_for(&self) -> Duration {
        self.last_heard
            .lock()
            .expect("the last word is not poisoned")
            .elapsed()
    }

    fn heard_from(&self) {
        *self
            .last_heard
            .lock()
            .expect("the last word is not poisoned") = Instant::now();
    }

    fn ordered(&self, order: &Order) {
        if !order.is_answered() {
            return;
        }
        let mut unanswered = self
            .unanswered
            .lock()
            .expect("the unanswered orders are not poisoned");
        unanswered.retain(|waiting| !waiting.same(order));
        unanswered.push(order.clone());
    }

    fn answered(&self, answered: impl Fn(&mut Order) -> bool) {
        self.unanswered
            .lock()
            .expect("the unanswered orders are not poisoned")
            .retain_mut(|order| !answered(order));
    }

    /// The orders of `sent` that are not answered yet.
    fn still_unanswered(
        &self,
        sent: &[(Order, Option<virtax_program::TraceContext>)],
    ) -> Vec<(Order, Option<virtax_program::TraceContext>)> {
        let unanswered = self
            .unanswered
            .lock()
            .expect("the unanswered orders are not poisoned");
        sent.iter()
            .filter(|(order, _)| unanswered.iter().any(|waiting| waiting.same(order)))
            .cloned()
            .collect()
    }

    pub fn take_local(&self) -> Option<Vec<LocalLayer>> {
        self.heard
            .lock()
            .expect("what was heard is not poisoned")
            .local
            .take()
    }
}

#[derive(Clone)]
pub struct Link {
    orders: mpsc::UnboundedSender<(Order, Option<virtax_program::TraceContext>)>,
    pub heard: Arc<Hearing>,
}

impl Link {
    pub fn open<C: Cluster>(at: PathBuf, cluster: Arc<C>) -> Self {
        let (orders, waiting) = mpsc::unbounded_channel();
        let heard = Arc::new(Hearing::default());
        tokio::spawn(talk(at, cluster, waiting, heard.clone()));
        Self { orders, heard }
    }

    pub fn order(&self, order: Order) {
        match &order {
            Order::Warm(volume) | Order::Drop(volume) => self.heard.change(|heard| {
                heard.warm.remove(volume);
                heard.dropped.remove(volume);
            }),
            Order::Fetch { point, .. } => self.heard.change(|heard| {
                heard.fetched.remove(point);
                heard.seen.remove(point);
            }),
            Order::Freeze { .. }
            | Order::Save(_)
            | Order::Bring(_)
            | Order::Keep { .. }
            | Order::Grow { .. }
            | Order::Forget(_)
            | Order::Local => {}
        }
        match &order {
            Order::Keep { point, state, seen } => {
                tracing::info!(%point, bytes = state.0.len(), assets = ?seen.as_ref().map(|seen| &seen.assets), "ordering the storage server to keep a point's state");
            }
            order => tracing::info!(?order, "ordering the storage server"),
        }
        let trace = match &order {
            Order::Local => None,
            _ => virtax_program::telemetry::propagate::current_trace_context(),
        };
        self.heard.ordered(&order);
        if self.orders.send((order, trace)).is_err() {
            tracing::error!("the link to the storage server is gone");
        }
    }
}

async fn talk<C: Cluster>(
    at: PathBuf,
    cluster: Arc<C>,
    mut orders: mpsc::UnboundedReceiver<(Order, Option<virtax_program::TraceContext>)>,
    heard: Arc<Hearing>,
) {
    let mut connected_before = false;
    let mut in_flight: Vec<(Order, Option<virtax_program::TraceContext>)> = Vec::new();
    loop {
        let mut client = StorageLinkClient::new(virtax_program::unix_channel(&at));
        let (sending, sent) = mpsc::channel(256);
        let mut said = match client.talk(ReceiverStream::new(sent)).await {
            Ok(said) => said.into_inner(),
            Err(status) => {
                tracing::debug!(%status, "the storage server does not talk yet");
                tokio::time::sleep(AGAIN).await;
                continue;
            }
        };
        tracing::info!(again = connected_before, at = %at.display(), "talking with the storage server");
        connected_before = true;
        heard.heard_from();
        let lost: Vec<_> = heard
            .still_unanswered(&in_flight)
            .into_iter()
            .filter(|(order, _)| order.is_repeatable())
            .collect();
        in_flight.clear();
        if !lost.is_empty() {
            tracing::warn!(
                orders = lost.len(),
                "the orders the storage server did not answer before the conversation broke are sent again"
            );
        }
        if send_again(&sending, lost, &mut in_flight).await {
            loop {
                tokio::select! {
                    order = orders.recv() => {
                        let Some((order, trace)) = order else { return };
                        if order.is_answered() {
                            in_flight.retain(|(waiting, _)| !waiting.same(&order));
                            in_flight.push((order.clone(), trace.clone()));
                        }
                        let request = wire::TalkRequest {
                            from_worker: Some(wire::talk_request::FromWorker::Ordered(ordered_wire(order, trace))),
                        };
                        if sending.send(request).await.is_err() {
                            break;
                        }
                    }
                    message = said.message() => {
                        if let Ok(Some(_)) = &message {
                            heard.heard_from();
                        }
                        match message {
                            Ok(Some(wire::TalkAnswer {
                                said: Some(wire::talk_answer::Said::Asked(asked)),
                            })) => {
                                tokio::spawn(answer_once_known(cluster.clone(), asked, sending.clone()));
                            }
                            Ok(Some(wire::TalkAnswer { said: Some(said) })) => {
                                if let Some(answered) = hear(cluster.as_ref(), &heard, said).await {
                                    let request = wire::TalkRequest {
                                        from_worker: Some(wire::talk_request::FromWorker::Answered(answered)),
                                    };
                                    if sending.send(request).await.is_err() {
                                        break;
                                    }
                                }
                            }
                            Ok(Some(wire::TalkAnswer { said: None })) => {
                                tracing::warn!("the storage server said nothing in a message");
                            }
                            Ok(None) => {
                                tracing::warn!("the storage server ended the conversation");
                                break;
                            }
                            Err(status) => {
                                tracing::warn!(%status, "the conversation with the storage server broke");
                                break;
                            }
                        }
                    }
                }
            }
        }
        tokio::time::sleep(AGAIN).await;
    }
}

/// Sends `lost` again on a new conversation; says whether it still holds.
async fn send_again(
    sending: &mpsc::Sender<wire::TalkRequest>,
    lost: Vec<(Order, Option<virtax_program::TraceContext>)>,
    in_flight: &mut Vec<(Order, Option<virtax_program::TraceContext>)>,
) -> bool {
    for (order, trace) in lost {
        in_flight.push((order.clone(), trace.clone()));
        let request = wire::TalkRequest {
            from_worker: Some(wire::talk_request::FromWorker::Ordered(ordered_wire(
                order, trace,
            ))),
        };
        if sending.send(request).await.is_err() {
            return false;
        }
    }
    true
}

async fn hear<C: Cluster>(
    cluster: &C,
    heard: &Hearing,
    said: wire::talk_answer::Said,
) -> Option<wire::Answered> {
    match said {
        wire::talk_answer::Said::Asked(asked) => Some(answer(cluster, asked).await),
        wire::talk_answer::Said::Told(wire::Told {
            told: Some(wire::told::Told::Failed(failed)),
        }) => {
            let failed_order = failed.order.map(Order::try_from);
            if let Some(Ok(order)) = &failed_order {
                heard.answered(|waiting| waiting.same(order));
            }
            match failed_order {
                Some(Ok(order @ (Order::Forget(_) | Order::Local))) => {
                    tracing::warn!(?order, why = failed.why, "the storage server kept layers");
                }
                Some(Ok(order)) => {
                    tracing::error!(
                        ?order,
                        why = failed.why,
                        "the storage server says an order failed"
                    );
                    heard.change(|heard| heard.failed.push((order, failed.why)));
                }
                _ => tracing::error!(
                    why = failed.why,
                    "the storage server says an unreadable order failed"
                ),
            }
            None
        }
        wire::talk_answer::Said::Told(wire::Told { told: Some(told) }) => {
            use wire::told::Told as T;
            match told {
                T::Warm(warm) => {
                    tracing::info!(volume = warm.volume, "told warm");
                    heard.answered(
                        |order| matches!(order, Order::Warm(volume) if volume.0 == warm.volume),
                    );
                    heard.change(|heard| {
                        heard.warm.insert(warm.volume.into());
                    });
                }
                T::Dropped(dropped) => {
                    tracing::info!(volume = dropped.volume, "told dropped");
                    heard.answered(
                        |order| matches!(order, Order::Drop(volume) if volume.0 == dropped.volume),
                    );
                    heard.change(|heard| {
                        let volume = VolumeName::from(dropped.volume.clone());
                        heard.frozen.remove(&volume);
                        heard.dropped.insert(volume);
                    });
                    cluster.register(Change::Dropped {
                        volumes: vec![dropped.volume.into()],
                        by: cluster.node().clone(),
                    });
                }
                T::Fetched(fetched) => {
                    heard.answered(
                        |order| matches!(order, Order::Fetch { point, .. } if point.0 == fetched.point),
                    );
                    tracing::info!(
                        point = fetched.point,
                        bytes = fetched.state.len(),
                        "told fetched"
                    );
                    heard.change(|heard| {
                        let point = PointId::from(fetched.point);
                        if let Some(seen) = fetched.seen {
                            heard.seen.insert(point.clone(), SeenFile::from(seen));
                        }
                        heard.fetched.insert(point, Saved(fetched.state));
                    });
                }
                T::Sizes(sizes) => {
                    tracing::info!(?sizes, "told the pool volumes' sizes");
                    cluster.sizes(
                        sizes
                            .pools
                            .into_iter()
                            .map(|seen| (seen.pool, seen.size))
                            .collect(),
                    );
                }
                T::Waiting(waiting) => {
                    let volumes: std::collections::BTreeSet<String> =
                        waiting.volumes.into_iter().collect();
                    let state = cluster.state();
                    for (id, machine) in &state.machines {
                        if machine.on.as_ref() != Some(cluster.node()) {
                            continue;
                        }
                        match machine
                            .disks
                            .iter()
                            .any(|disk| volumes.contains(&disk.volume.0))
                        {
                            true => crate::waiting::says(
                                id,
                                crate::waiting::Source::PoolRoom,
                                "its disk waits for room in the pool to be freed",
                            ),
                            false => crate::waiting::over(id, crate::waiting::Source::PoolRoom),
                        }
                    }
                }
                T::Saving(saving) => heard.change(|heard| {
                    heard.saving.insert(
                        MemoryLayerName::from(saving.layer),
                        Saving {
                            saved: saving.saved,
                            of: saving.of,
                        },
                    );
                }),
                T::Disk(disk) => heard.told_disk(Disk {
                    size: disk.size,
                    used: disk.used,
                    unpushed: disk.unpushed,
                    cached: disk.cached,
                }),
                T::Local(local) => {
                    cluster.register(Change::Local {
                        kept: local
                            .layers
                            .iter()
                            .cloned()
                            .filter_map(|kept| layer(Some(kept)))
                            .collect(),
                        agreed: cluster.agreed_reports(),
                    });
                    let layers: Vec<LocalLayer> = local
                        .layers
                        .into_iter()
                        .filter_map(|layer| LocalLayer::try_from(layer).ok())
                        .collect();
                    tracing::info!(layers = layers.len(), "told the layers kept locally");
                    heard.change(|heard| heard.local = Some(layers));
                }
                T::Frozen(frozen) => {
                    let (volume, live) = (
                        VolumeName::from(frozen.volume),
                        LayerName::from(frozen.live),
                    );
                    heard.answered(|order| {
                        matches!(order, Order::Freeze { volume: ordered, live: made } if *ordered == volume && *made == live)
                    });
                    register_unless_known(
                        cluster,
                        Change::Frozen {
                            volume: volume.clone(),
                            live: live.clone(),
                        },
                    );
                    heard.change(|heard| {
                        heard.frozen.insert(volume, live);
                    });
                }
                T::Kept(kept) => {
                    let point = PointId::from(kept.point);
                    heard.answered(|order| matches!(order, Order::Keep { point: ordered, .. } if *ordered == point));
                    register_unless_known(cluster, Change::Kept(point.clone()));
                    heard.change(|heard| {
                        heard.kept.insert(point);
                    });
                }
                told => match change(told, cluster.node()) {
                    Some(change) => {
                        match &change {
                            Change::Whole(AnyLayer::Memory(whole)) => {
                                heard.answered(
                                    |order| matches!(order, Order::Save(layer) if layer == whole),
                                );
                                heard.change(|heard| {
                                    heard.saved.insert(whole.clone());
                                    heard.saving.remove(whole);
                                });
                            }
                            Change::Here { layer: here, .. } => {
                                heard.answered(|order| match order {
                                    Order::Bring(layers) => {
                                        layers.retain(|layer| layer != here);
                                        layers.is_empty()
                                    }
                                    _ => false,
                                })
                            }
                            _ => {}
                        }
                        register_unless_known(cluster, change);
                    }
                    None => tracing::warn!("the storage server told something unreadable"),
                },
            }
            None
        }
        wire::talk_answer::Said::Told(wire::Told { told: None }) => {
            tracing::warn!("the storage server told nothing");
            None
        }
    }
}

/// Reports `change` to the cluster unless the cluster's state shows it
/// already: what a storage server tells again on a new link is mostly what
/// the cluster has, and reporting it again would pile reports up behind
/// which a disk's writes wait. A change the state does not show is reported
/// as it is, for the cluster to apply or refuse.
fn register_unless_known<C: Cluster>(cluster: &C, change: Change) {
    if known(&cluster.state(), &change) {
        tracing::debug!(
            ?change,
            "told what the cluster has already: not reported again"
        );
        return;
    }
    cluster.register(change);
}

/// Whether the cluster's state shows `change` already. A change about a
/// point or a layer the state does not have yet is reported: this worker's
/// own report of it may not be applied here yet.
fn known(state: &crate::state::State, change: &Change) -> bool {
    match change {
        Change::Kept(point) | Change::Whole(AnyLayer::State(point)) => state
            .points
            .get(point)
            .is_some_and(|known| known.kept_in_pool),
        Change::Whole(AnyLayer::Memory(layer)) => {
            state.memory.get(layer).is_some_and(|known| known.whole)
        }
        Change::Whole(AnyLayer::Disk(layer)) => state
            .layers
            .get(layer)
            .is_some_and(|known| matches!(known.is, crate::state::LayerIs::Frozen { whole: true })),
        Change::Here { layer, on } => state
            .memory
            .get(layer)
            .is_some_and(|known| known.here.contains(on)),
        Change::Frozen { volume, live } => state
            .volumes
            .get(volume)
            .is_some_and(|known| known.live.as_ref() == Some(live)),
        _ => false,
    }
}

fn layer(layer: Option<wire::AnyLayer>) -> Option<AnyLayer> {
    match layer?.kind? {
        wire::any_layer::Kind::Disk(name) => Some(AnyLayer::Disk(name.into())),
        wire::any_layer::Kind::Memory(name) => Some(AnyLayer::Memory(name.into())),
        wire::any_layer::Kind::State(point) => Some(AnyLayer::State(point.into())),
    }
}

fn change(told: wire::told::Told, node: &NodeName) -> Option<Change> {
    use wire::told::Told as T;
    Some(match told {
        T::Frozen(frozen) => Change::Frozen {
            volume: frozen.volume.into(),
            live: frozen.live.into(),
        },
        T::Pushed(pushed) => Change::Pushed {
            layer: pushed.layer.into(),
            through: pushed.through,
        },
        T::Whole(whole) => Change::Whole(layer(whole.layer)?),
        T::Here(here) => Change::Here {
            layer: here.layer.into(),
            on: node.clone(),
        },
        T::Kept(kept) => Change::Kept(kept.point.into()),
        T::GivenBack(given) => Change::GivenBack {
            layer: layer(given.layer).unwrap_or_else(|| AnyLayer::Disk(given.disk.into())),
            segments: given
                .segments
                .into_iter()
                .map(|segment| (segment.on.into(), segment.at))
                .collect(),
            by: node.clone(),
        },
        T::Failed(_)
        | T::Warm(_)
        | T::Dropped(_)
        | T::Fetched(_)
        | T::Local(_)
        | T::Sizes(_)
        | T::Disk(_)
        | T::Waiting(_)
        | T::Saving(_) => {
            return None;
        }
    })
}

/// Whether `asked` is about a point this worker's copy of the state does not
/// know yet: one that a report of this worker names and the cluster has not
/// applied here.
fn not_known_yet<C: Cluster>(cluster: &C, asked: &wire::Asked) -> bool {
    match &asked.ask {
        Some(wire::asked::Ask::State(ask)) => cluster
            .state()
            .state_segments(&PointId::from(ask.point.as_str()))
            .is_err(),
        _ => false,
    }
}

/// Answers a question about a point once this worker's copy of the state knows
/// it, or after waiting long enough, without holding up anything else the
/// storage server asks or is ordered meanwhile.
async fn answer_once_known<C: Cluster>(
    cluster: Arc<C>,
    asked: wire::Asked,
    sending: mpsc::Sender<wire::TalkRequest>,
) {
    let mut changes = cluster.changes();
    let known = tokio::time::timeout(KNOWING, async {
        loop {
            changes.mark_unchanged();
            if !not_known_yet(cluster.as_ref(), &asked) || changes.changed().await.is_err() {
                return;
            }
        }
    })
    .await;
    if known.is_err() {
        tracing::warn!(
            question = asked.question,
            "waited {KNOWING:?} for this worker to know the point it was asked about"
        );
    }
    let answered = answer(cluster.as_ref(), asked).await;
    let _ = sending
        .send(wire::TalkRequest {
            from_worker: Some(wire::talk_request::FromWorker::Answered(answered)),
        })
        .await;
}

/// Adds to `segments` the places this worker granted to `layer` that the
/// agreed state does not hold yet and that `segments` does not have: an
/// answer is made from the state without the pool's reports on their way, so
/// these are added from what this worker granted, for the asked layer alone.
fn with_own_grants<C: Cluster>(cluster: &C, segments: &mut Vec<wire::Segment>, layer: &AnyLayer) {
    for placed in cluster.granted_to(layer) {
        let known = segments
            .iter()
            .any(|known| known.on == placed.on.0 && known.at == placed.at);
        if !known {
            segments.push(segment(&placed, wire_layer(layer), false));
        }
    }
}

pub async fn answer<C: Cluster>(cluster: &C, asked: wire::Asked) -> wire::Answered {
    use wire::answered::To;
    let question = asked.question;
    let to = match asked.ask {
        Some(wire::asked::Ask::Volume(ask)) => {
            let name = VolumeName::from(ask.volume);
            match cluster.state().volume(&name) {
                Ok((volume, mut segments)) => {
                    for layer in &volume.chain {
                        let layer = AnyLayer::Disk(LayerName::from(layer.layer.as_str()));
                        with_own_grants(cluster, &mut segments, &layer);
                    }
                    tracing::info!(question, volume = %name, layers = volume.chain.len(), segments = segments.len(), "answered a volume");
                    To::Volume(wire::VolumeAnswer {
                        volume: Some(volume),
                        segments,
                    })
                }
                Err(refused) => {
                    tracing::warn!(question, %refused, "asked for a volume");
                    To::Missing(wire::NoSuchVolume { volume: name.0 })
                }
            }
        }
        Some(wire::asked::Ask::Layer(ask)) => {
            let name = MemoryLayerName::from(ask.layer);
            let own = AnyLayer::Memory(name.clone());
            let found = cluster.state().memory_layer(&name).or_else(|refused| {
                match cluster.granted_to(&own).is_empty() {
                    true => Err(refused),
                    false => Ok(Vec::new()),
                }
            });
            match found {
                Ok(mut segments) => {
                    with_own_grants(cluster, &mut segments, &own);
                    tracing::info!(question, layer = %name, segments = segments.len(), "answered a layer of memory");
                    To::Layer(wire::LayerAnswer {
                        layer: name.0,
                        segments,
                    })
                }
                Err(refused) => {
                    tracing::info!(question, %refused, "asked for a layer of memory no segment is granted to yet");
                    To::MissingLayer(wire::NoSuchLayer { layer: name.0 })
                }
            }
        }
        Some(wire::asked::Ask::State(ask)) => {
            let point = PointId::from(ask.point);
            match cluster.state().state_segments(&point) {
                Ok(mut segments) => {
                    with_own_grants(cluster, &mut segments, &AnyLayer::State(point.clone()));
                    tracing::info!(question, %point, segments = segments.len(), "answered a point's state");
                    To::State(wire::StateAnswer {
                        point: point.0,
                        segments,
                    })
                }
                Err(refused) => {
                    tracing::warn!(question, %refused, "asked for a point's state");
                    To::MissingPoint(wire::NoSuchPoint { point: point.0 })
                }
            }
        }
        Some(wire::asked::Ask::Segment(ask)) => match layer(ask.layer) {
            Some(wanted) => match cluster.grant(&wanted).await {
                Ok(placed) => {
                    tracing::info!(question, layer = %wanted, on = %placed.on, at = placed.at, "granted a segment");
                    To::Segment(wire::SegmentAnswer {
                        segment: Some(segment(&placed, wire_layer(&wanted), false)),
                    })
                }
                Err(refused) => {
                    tracing::warn!(question, layer = %wanted, %refused, "no segment granted");
                    To::None(wire::PoolFull {})
                }
            },
            None => {
                tracing::warn!(question, "asked for a segment of no layer");
                To::None(wire::PoolFull {})
            }
        },
        None => {
            tracing::warn!(question, "asked nothing");
            To::None(wire::PoolFull {})
        }
    };
    wire::Answered {
        question,
        to: Some(to),
    }
}

#[cfg(test)]
mod answer_tests;
#[cfg(test)]
mod dropped_tests;
#[cfg(test)]
mod given_back_tests;
#[cfg(test)]
mod known_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster::Local;
    use crate::state::{Boot, Kept, Point, Shape, State};

    #[tokio::test]
    async fn a_question_about_a_point_not_known_yet_is_answered_once_it_is() {
        let directory = tempfile::tempdir().unwrap();
        let local = Arc::new(
            Local::open(
                "worker-0".into(),
                directory.path().join("record.json"),
                || State::new(64 << 20, Vec::new()),
            )
            .unwrap(),
        );
        let asked = wire::Asked {
            question: 7,
            ask: Some(wire::asked::Ask::State(wire::AskState {
                point: "mch_a.18ed".into(),
            })),
        };
        assert!(not_known_yet(local.as_ref(), &asked));
        let (sending, mut sent) = mpsc::channel(4);
        tokio::spawn(answer_once_known(local.clone(), asked, sending));
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            sent.try_recv().is_err(),
            "nothing is answered while the point is not known here"
        );
        local
            .change(|state| {
                state.points.insert(
                    PointId::from("mch_a.18ed"),
                    Point {
                        of: MachineId::from("mch_a"),
                        kept: Kept::WhileMoving,
                        shape: Shape {
                            cpus: 1,
                            memory: 64 << 20,
                            boot: "root".into(),
                            nets: Vec::new(),
                        },
                        boot: Boot::Firmware {
                            firmware: "/firmware.fd".into(),
                        },
                        taken: None,
                        kept_in_pool: false,
                        segments: Vec::new(),
                        disks: Vec::new(),
                        ready: false,
                    },
                );
            })
            .unwrap();
        let answered = tokio::time::timeout(Duration::from_secs(5), sent.recv())
            .await
            .expect("the question is answered once the point is known")
            .unwrap();
        let Some(wire::talk_request::FromWorker::Answered(answered)) = answered.from_worker else {
            panic!("the worker answered nothing");
        };
        assert_eq!(answered.question, 7);
        assert!(
            matches!(answered.to, Some(wire::answered::To::State(_))),
            "{:?}",
            answered.to
        );
    }

    /// A cluster that notes, as each change is registered, whether the link
    /// already shows it as heard.
    struct Watching {
        local: Local,
        heard: Arc<Hearing>,
        heard_first: Mutex<Vec<bool>>,
    }

    impl Cluster for Watching {
        fn node(&self) -> &NodeName {
            self.local.node()
        }

        fn state(&self) -> Arc<State> {
            self.local.state()
        }

        fn changes(&self) -> watch::Receiver<u64> {
            self.local.changes()
        }

        fn position(&self) -> u64 {
            self.local.position()
        }

        fn register(&self, change: Change) {
            let heard_first = self.heard.read(|heard| match &change {
                Change::Kept(point) => heard.kept.contains(point),
                Change::Frozen { volume, .. } => heard.frozen.contains_key(volume),
                _ => false,
            });
            self.heard_first.lock().unwrap().push(heard_first);
        }

        async fn decide(&self, change: Change) -> Result<(), String> {
            self.local.decide(change).await
        }

        async fn grant(
            &self,
            layer: &AnyLayer,
        ) -> Result<crate::state::Placed, crate::state::Refused> {
            self.local.grant(layer).await
        }

        async fn usage(&self, usage: virtax_cluster::Usage) {
            self.local.usage(usage).await;
        }
    }

    #[tokio::test]
    async fn what_the_storage_server_tells_is_in_the_cluster_s_state_before_it_is_marked_heard() {
        let directory = tempfile::tempdir().unwrap();
        let heard = Arc::new(Hearing::default());
        let cluster = Watching {
            local: Local::open(
                "worker-0".into(),
                directory.path().join("record.json"),
                || State::new(64 << 20, Vec::new()),
            )
            .unwrap(),
            heard: Arc::clone(&heard),
            heard_first: Mutex::default(),
        };
        let told =
            |told: wire::told::Told| wire::talk_answer::Said::Told(wire::Told { told: Some(told) });
        hear(
            &cluster,
            &heard,
            told(wire::told::Told::Kept(wire::TellKept {
                point: "mch_a.18ed".into(),
            })),
        )
        .await;
        hear(
            &cluster,
            &heard,
            told(wire::told::Told::Frozen(wire::TellFrozen {
                volume: "dsk_a".into(),
                live: "dsk_a.2".into(),
            })),
        )
        .await;
        assert!(heard.read(|heard| heard.kept.contains(&PointId::from("mch_a.18ed"))));
        assert_eq!(
            cluster.heard_first.lock().unwrap().as_slice(),
            [false, false],
            "a point kept and a volume frozen reach the state before anything that waits on them sees them"
        );
    }
}
