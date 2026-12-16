//! The worker's side of the host's speaker: the speaker kept running as one
//! of the worker's programs, and kept told of every connected network and of
//! every net of one at this host.

use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use tonic::Code;
use tonic::transport::{Channel, Endpoint, Uri};
use virtax_fabric::service::proto;
use virtax_fabric::service::proto::speaker_client::SpeakerClient;

/// How long a link's session is up before it is said to be up.
pub const HELD: Duration = Duration::from_secs(10);
const AGAIN: Duration = Duration::from_secs(1);
const SEEN_EVERY: Duration = Duration::from_secs(1);
const ANSWER_WITHIN: Duration = Duration::from_secs(10);
/// The most export targets the speaker takes for one network.
const MOST_EXPORTS: usize = 400;
const MOST_VNI: u32 = (1 << 24) - 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evpn {
    pub vni: u32,
    pub import: Vec<String>,
    pub export: Vec<String>,
}

/// A connected network as the speaker is told of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Network {
    pub evpn: Evpn,
    pub range: String,
    pub nets: BTreeSet<Ipv4Addr>,
}

impl Network {
    fn same_but_nets(&self, other: &Self) -> bool {
        self.evpn == other.evpn && self.range == other.range
    }

    /// Why the speaker would refuse this network, when it would.
    fn unfit(&self) -> Option<&'static str> {
        if !(1..=MOST_VNI).contains(&self.evpn.vni) {
            return Some("its VNI is no routed network's");
        }
        if self.evpn.import.is_empty() || self.evpn.export.is_empty() {
            return Some("it imports or exports no target");
        }
        if self.evpn.export.len() > MOST_EXPORTS {
            return Some("it exports more targets than one route carries");
        }
        if self.range.is_empty() {
            return Some("it has no range");
        }
        None
    }

    fn connected(&self, network: &str) -> proto::Connected {
        proto::Connected {
            network: network.to_owned(),
            evpn: Some(proto::Evpn {
                vni: self.evpn.vni,
                import: self.evpn.import.clone(),
                export: self.evpn.export.clone(),
            }),
            range: self.range.clone(),
            nets: self.nets.iter().map(ToString::to_string).collect(),
        }
    }
}

/// Every connected network by its id.
pub type Told = BTreeMap<String, Network>;

/// What the speaker says of this host, as the worker reports it: the
/// endpoint with each link's session as the worker says it, and what the
/// host learned and announced for each connected network.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Said {
    pub endpoint: virtax_cluster::proto::EndpointSeen,
    pub networks: Vec<virtax_cluster::proto::NetworkSeen>,
}

/// What the worker reports of its host's endpoint: what the speaker said
/// last, or, while it does not answer, the endpoint as configured with no
/// session up and no numbers, never what it said before.
pub fn reported(
    said: Option<&Said>,
    configured: &virtax_cluster::configuration::Endpoint,
) -> (
    virtax_cluster::proto::EndpointSeen,
    Vec<virtax_cluster::proto::NetworkSeen>,
) {
    match said {
        Some(said) => (said.endpoint.clone(), said.networks.clone()),
        None => (
            unanswered(
                configured.number.get(),
                configured.address,
                configured
                    .links
                    .iter()
                    .map(virtax_cluster::configuration::Link::as_str),
            ),
            Vec::new(),
        ),
    }
}

/// The endpoint as configured, with no session up.
fn unanswered<'a>(
    number: u32,
    address: Ipv4Addr,
    links: impl Iterator<Item = &'a str>,
) -> virtax_cluster::proto::EndpointSeen {
    virtax_cluster::proto::EndpointSeen {
        r#as: number,
        endpoint: address.to_string(),
        links: links
            .map(|link| virtax_cluster::proto::LinkSeen {
                link: link.to_owned(),
                up: false,
            })
            .collect(),
    }
}

/// A net of a machine that is to run here or is on its way here, announced
/// before the routes place it here: before it runs, and on a move before
/// this worker says it is ready for the switch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Early {
    pub network: String,
    pub address: Ipv4Addr,
    pub tap: virtax_network::TapName,
}

/// The nets of machine `owner` on connected networks, as the routes have
/// them wherever they place it, with the taps they are to have here.
pub fn early_of(
    owner: &str,
    routes: &virtax_network::Routes,
    tap: &dyn Fn(&str) -> String,
) -> Vec<Early> {
    routes
        .nets
        .iter()
        .filter(|net| net.owner == owner && matches!(net.scope, virtax_network::Scope::Evpn(_)))
        .filter_map(|net| {
            Some(Early {
                network: net.network.as_str().to_owned(),
                address: net.address,
                tap: tap(&net.name).parse().ok()?,
            })
        })
        .collect()
}

/// Whether a machine's early nets are still to be told as early: until the
/// routes place every one of them here, which tells them from then on, or
/// none of its taps is left here, the move called off or the start given up.
pub fn early_stays(
    nets: &[Early],
    routes: &virtax_network::Routes,
    tapped: &dyn Fn(&virtax_network::TapName) -> bool,
) -> bool {
    let placed = |early: &Early| {
        routes.nets.iter().any(
            |net| matches!(&net.place, virtax_network::Place::Here { tap } if *tap == early.tap),
        )
    };
    nets.iter().any(|early| tapped(&early.tap)) && !nets.iter().all(placed)
}

/// Whether the speaker has announced every one of `nets` it is to: those of
/// a network connected and fit to be told.
pub fn holds(announced: &Told, connected: &Told, nets: &[Early]) -> bool {
    nets.iter()
        .all(|early| match connected.get(&early.network) {
            Some(network) if network.unfit().is_none() => announced
                .get(&early.network)
                .is_some_and(|told| told.nets.contains(&early.address)),
            Some(_) | None => true,
        })
}

/// `connected` with the nets of each that are at this host: those of its
/// machines here whose tap carries them, from the moment the machine is to
/// run here until it no longer runs or is paused here, and the `early` ones
/// whose tap is made.
pub fn wanted(
    mut connected: Told,
    routes: &virtax_network::Routes,
    tapped: &dyn Fn(&virtax_network::TapName) -> bool,
    early: &[Early],
) -> Told {
    for net in early {
        if !tapped(&net.tap) {
            continue;
        }
        if let Some(network) = connected.get_mut(&net.network) {
            network.nets.insert(net.address);
        }
    }
    for net in &routes.nets {
        let (virtax_network::Scope::Evpn(_), virtax_network::Place::Here { tap }) =
            (&net.scope, &net.place)
        else {
            continue;
        };
        if !tapped(tap) {
            continue;
        }
        if let Some(network) = connected.get_mut(net.network.as_str()) {
            network.nets.insert(net.address);
        }
    }
    connected
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Connect(String, Network),
    Hold(String, Ipv4Addr),
    Release(String, Ipv4Addr),
    Disconnect(String),
}

/// What brings the speaker from `told` to `wanted`: what is new first, then
/// what goes, so that a net that moves from one network to another is never
/// in neither.
pub fn steps(told: &Told, wanted: &Told) -> Vec<Step> {
    let mut first = Vec::new();
    let mut then = Vec::new();
    for (id, network) in wanted {
        match told.get(id) {
            Some(before) if before.same_but_nets(network) => {
                first.extend(
                    network
                        .nets
                        .difference(&before.nets)
                        .map(|address| Step::Hold(id.clone(), *address)),
                );
                then.extend(
                    before
                        .nets
                        .difference(&network.nets)
                        .map(|address| Step::Release(id.clone(), *address)),
                );
            }
            Some(before) if *before == *network => {}
            _ => first.push(Step::Connect(id.clone(), network.clone())),
        }
    }
    then.extend(
        told.keys()
            .filter(|id| !wanted.contains_key(*id))
            .map(|id| Step::Disconnect(id.clone())),
    );
    first.extend(then);
    first
}

/// The links' sessions as the worker says them: a session is said up once it
/// has been up for [`HELD`], and down the moment the speaker sees it down.
#[derive(Debug, Default)]
pub struct Sessions {
    up_since: BTreeMap<String, Instant>,
    said: BTreeMap<String, bool>,
}

impl Sessions {
    /// Takes what the speaker sees of each link now, and answers each link
    /// whose session is said otherwise than before, as it is said now.
    pub fn seen(&mut self, links: &[(String, bool)], now: Instant) -> Vec<(String, bool)> {
        let seen: BTreeSet<&str> = links.iter().map(|(link, _)| link.as_str()).collect();
        self.up_since.retain(|link, _| seen.contains(link.as_str()));
        self.said.retain(|link, _| seen.contains(link.as_str()));
        let mut changed = Vec::new();
        for (link, up) in links {
            let up = match up {
                true => {
                    let since = *self.up_since.entry(link.clone()).or_insert(now);
                    now.saturating_duration_since(since) >= HELD
                }
                false => {
                    self.up_since.remove(link);
                    false
                }
            };
            if self.said.insert(link.clone(), up) != Some(up) {
                changed.push((link.clone(), up));
            }
        }
        changed
    }

    pub fn said(&self) -> &BTreeMap<String, bool> {
        &self.said
    }
}

fn channel(socket: &Path, made: Arc<AtomicU64>) -> Channel {
    let socket = socket.to_owned();
    Endpoint::from_static("http://speaker").connect_with_connector_lazy(tower::service_fn(
        move |_: Uri| {
            let (socket, made) = (socket.clone(), Arc::clone(&made));
            async move {
                let stream = tokio::net::UnixStream::connect(socket).await?;
                made.fetch_add(1, Ordering::SeqCst);
                Ok::<_, std::io::Error>(hyper_util::rt::TokioIo::new(stream))
            }
        },
    ))
}

enum Failed {
    /// The speaker could not be reached or did not answer in time.
    Absent(String),
    /// The speaker no longer knows a network it was told of.
    Forgot,
    /// The speaker refused what it was told.
    Refused(tonic::Status),
}

fn failed(status: tonic::Status) -> Failed {
    match status.code() {
        Code::NotFound => Failed::Forgot,
        Code::InvalidArgument | Code::FailedPrecondition | Code::OutOfRange => {
            Failed::Refused(status)
        }
        _ => Failed::Absent(status.message().to_owned()),
    }
}

async fn within<T>(
    call: impl Future<Output = Result<tonic::Response<T>, tonic::Status>>,
) -> Result<T, Failed> {
    match tokio::time::timeout(ANSWER_WITHIN, call).await {
        Ok(Ok(answer)) => Ok(answer.into_inner()),
        Ok(Err(status)) => Err(failed(status)),
        Err(_) => Err(Failed::Absent(format!(
            "it did not answer within {ANSWER_WITHIN:?}"
        ))),
    }
}

/// The networks of `wanted` the speaker would take, each one it would not
/// said once.
fn fit(wanted: &Told, refused: &mut BTreeMap<String, Network>) -> Told {
    refused.retain(|id, network| wanted.get(id) == Some(network));
    wanted
        .iter()
        .filter(|(id, network)| match network.unfit() {
            None => true,
            Some(why) => {
                if refused.insert((*id).clone(), (*network).clone()).is_none() {
                    tracing::warn!(network = %id, why, "a connected network is not told to the speaker: it would refuse it");
                }
                false
            }
        })
        .map(|(id, network)| (id.clone(), network.clone()))
        .collect()
}

struct Talk {
    client: SpeakerClient<Channel>,
    made: Arc<AtomicU64>,
    known_at: Option<u64>,
    told: Told,
    refused: BTreeMap<String, Network>,
    absent: Option<String>,
    sessions: Sessions,
    passed_over: BTreeMap<String, u32>,
    said: watch::Sender<Option<Said>>,
}

impl Talk {
    fn new(socket: &Path, said: watch::Sender<Option<Said>>) -> Self {
        let made = Arc::new(AtomicU64::new(0));
        Self {
            client: SpeakerClient::new(channel(socket, Arc::clone(&made))),
            made,
            known_at: None,
            told: Told::new(),
            refused: BTreeMap::new(),
            absent: None,
            sessions: Sessions::default(),
            passed_over: BTreeMap::new(),
            said,
        }
    }

    fn away(&mut self, why: String) {
        self.known_at = None;
        self.said.send_replace(None);
        if self.absent.is_none() {
            tracing::warn!(
                why,
                "the speaker is not there: the connected networks carry on by what the host keeps, and nothing new of them is announced until it is back"
            );
        }
        self.absent = Some(why);
    }

    fn there(&mut self) {
        if self.absent.take().is_some() {
            tracing::info!("the speaker is there again");
        }
    }

    /// Whether the speaker was told everything over the connection it has
    /// now: a new connection may be to a speaker started anew.
    fn knows(&self) -> bool {
        self.known_at == Some(self.made.load(Ordering::SeqCst))
    }

    async fn know(&mut self, wanted: &Told) -> Result<(), Failed> {
        let told = fit(wanted, &mut self.refused);
        let request = proto::KnowRequest {
            connected: told
                .iter()
                .map(|(id, network)| network.connected(id))
                .collect(),
        };
        let answer = within(self.client.know(request)).await?;
        let made = self.made.load(Ordering::SeqCst);
        tracing::info!(
            connected = answer.connected,
            "the speaker is told every connected network and every net of one at this host"
        );
        self.told = told;
        self.known_at = Some(made);
        Ok(())
    }

    async fn step(&mut self, step: &Step) -> Result<(), Failed> {
        match step {
            Step::Connect(id, network) => {
                let request = proto::ConnectRequest {
                    network: id.clone(),
                    evpn: Some(proto::Evpn {
                        vni: network.evpn.vni,
                        import: network.evpn.import.clone(),
                        export: network.evpn.export.clone(),
                    }),
                    range: network.range.clone(),
                    nets: network.nets.iter().map(ToString::to_string).collect(),
                };
                within(self.client.connect(request)).await?;
                tracing::info!(network = %id, vni = network.evpn.vni, "the speaker is told of a connected network");
                self.told.insert(id.clone(), network.clone());
            }
            Step::Hold(id, address) => {
                let request = proto::HoldRequest {
                    network: id.clone(),
                    address: address.to_string(),
                };
                within(self.client.hold(request)).await?;
                tracing::info!(network = %id, %address, "a net of a connected network is announced from this host");
                if let Some(network) = self.told.get_mut(id) {
                    network.nets.insert(*address);
                }
            }
            Step::Release(id, address) => {
                let request = proto::ReleaseRequest {
                    network: id.clone(),
                    address: address.to_string(),
                };
                within(self.client.release(request)).await?;
                tracing::info!(network = %id, %address, "a net of a connected network is withdrawn from this host");
                if let Some(network) = self.told.get_mut(id) {
                    network.nets.remove(address);
                }
            }
            Step::Disconnect(id) => {
                let request = proto::DisconnectRequest {
                    network: id.clone(),
                };
                match within(self.client.disconnect(request)).await {
                    Ok(_) | Err(Failed::Forgot) => {}
                    Err(other) => return Err(other),
                }
                tracing::info!(network = %id, "the speaker is told a connected network is gone");
                self.told.remove(id);
            }
        }
        Ok(())
    }

    /// Brings the speaker to `wanted`: everything at once when it has not
    /// been told over this connection, else what changed.
    async fn tell(&mut self, wanted: &Told) -> Result<(), Failed> {
        if !self.knows() {
            return self.know(wanted).await;
        }
        let fitting = fit(wanted, &mut self.refused);
        for step in steps(&self.told, &fitting) {
            match self.step(&step).await {
                Ok(()) => {}
                Err(Failed::Forgot) => {
                    self.known_at = None;
                    return self.know(wanted).await;
                }
                Err(other) => return Err(other),
            }
            if !self.knows() {
                return self.know(wanted).await;
            }
        }
        Ok(())
    }

    async fn look(&mut self) -> Result<(), Failed> {
        let seen = within(self.client.seen(proto::SeenRequest {})).await?;
        let (number, address) = seen
            .endpoint
            .as_ref()
            .map(|endpoint| (endpoint.r#as, endpoint.endpoint.clone()))
            .unwrap_or_default();
        let networks = seen
            .connected
            .iter()
            .map(|connected| virtax_cluster::proto::NetworkSeen {
                network: connected.network.clone(),
                learned: u64::from(connected.learned),
                announced: u64::from(connected.announced),
            })
            .collect();
        let links: Vec<(String, bool)> = seen
            .endpoint
            .map(|endpoint| {
                endpoint
                    .links
                    .into_iter()
                    .map(|link| (link.link, link.up))
                    .collect()
            })
            .unwrap_or_default();
        for (link, up) in self.sessions.seen(&links, Instant::now()) {
            match up {
                true => {
                    tracing::info!(link, "the link's session to its switch is up, and has held")
                }
                false => tracing::warn!(link, "the link's session to its switch is not up"),
            }
        }
        self.said.send_replace(Some(Said {
            endpoint: virtax_cluster::proto::EndpointSeen {
                r#as: number,
                endpoint: address,
                links: self
                    .sessions
                    .said()
                    .iter()
                    .map(|(link, up)| virtax_cluster::proto::LinkSeen {
                        link: link.clone(),
                        up: *up,
                    })
                    .collect(),
            },
            networks,
        }));
        let passed_over: BTreeMap<String, u32> = seen
            .passed_over
            .into_iter()
            .filter(|passed| passed.blocks > 0)
            .map(|passed| (passed.link, passed.blocks))
            .collect();
        if passed_over != self.passed_over {
            for (link, blocks) in &passed_over {
                if self.passed_over.get(link) != Some(blocks) {
                    tracing::warn!(
                        link,
                        blocks,
                        "the link's switch tells blocks of several addresses where an endpoint's own address is expected: they are passed over, and an endpoint known only by such a block cannot be reached"
                    );
                }
            }
            for link in self.passed_over.keys() {
                if !passed_over.contains_key(link) {
                    tracing::info!(
                        link,
                        "the link's switch tells no block of several addresses any more"
                    );
                }
            }
            self.passed_over = passed_over;
        }
        Ok(())
    }

    fn handle(&mut self, result: Result<(), Failed>) {
        match result {
            Ok(()) => self.there(),
            Err(Failed::Absent(why)) => self.away(why),
            Err(Failed::Forgot) => self.known_at = None,
            Err(Failed::Refused(status)) => {
                self.there();
                tracing::error!(
                    why = status.message(),
                    "the speaker refused what it was told; it is told everything again"
                );
                self.known_at = None;
            }
        }
    }
}

/// Keeps the speaker at `socket` told of what `wanted` holds, and
/// `announced` to what it has answered for, from the first
/// time it answers to `stop`: everything at once when the worker starts and
/// whenever it finds the speaker started anew, and what changes as it
/// changes. While the speaker is not there it says so once and tries again
/// each second.
pub async fn tell(
    socket: PathBuf,
    mut wanted: watch::Receiver<Told>,
    announced: watch::Sender<Told>,
    said: watch::Sender<Option<Said>>,
    stop: CancellationToken,
) {
    let mut talk = Talk::new(&socket, said);
    let mut seen = tokio::time::interval(SEEN_EVERY);
    seen.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let now = wanted.borrow_and_update().clone();
        let told = talk.tell(&now).await;
        let settled = told.is_ok();
        talk.handle(told);
        announced.send_if_modified(|said| {
            let changed = *said != talk.told;
            if changed {
                said.clone_from(&talk.told);
            }
            changed
        });
        tokio::select! {
            () = stop.cancelled() => return,
            changed = wanted.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            _ = seen.tick(), if settled => {
                let looked = talk.look().await;
                talk.handle(looked);
            }
            () = tokio::time::sleep(AGAIN), if !settled => {}
        }
    }
}

#[cfg(test)]
mod tests;
