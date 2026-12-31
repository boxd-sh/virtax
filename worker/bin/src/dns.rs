use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use hickory_proto::op::{Edns, Header, Message, MessageType, Metadata, OpCode, ResponseCode};
use hickory_proto::rr::rdata::A;
use hickory_proto::rr::{DNSClass, LowerName, Name, RData, Record, RecordType};
use hickory_proto::serialize::binary::BinDecodable;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use virtax_cluster::proto as cluster;
use virtax_machine::proto as model;

use virtax_network::{Scope, Vni};

use crate::cluster::Cluster;

pub const PORT: u16 = 53;
const TTL: u32 = 5;
const UPSTREAM: Duration = Duration::from_secs(2);
/// The longest a machine's question is searched for among the name servers,
/// under the patience of the commonest clients (glibc asks again at 5 s;
/// musl gives the whole lookup 5 s): what is kept by then is passed back.
const SEARCH: Duration = Duration::from_secs(4);
const PLAIN_UDP: u16 = 512;
const MOST_UDP: u16 = 1232;
const LARGEST: usize = 65_535;
/// How long a TCP connection may wait for each question, its first among
/// them: one that asks nothing in that while is closed.
const TCP_IDLE: Duration = Duration::from_secs(3);
/// The most TCP connections one machine holds open at the resolver: more are
/// closed as they come, and take nothing from another machine's.
const CONVERSATIONS: usize = 16;
/// The most of one machine's questions by UDP waiting on a name server: more
/// are dropped, as a name server too busy drops them, and take nothing from
/// another machine's. Each waits on a socket of its own, on a port of the
/// host's: 1,000 machines at this bound take 16,000 of its 28,232.
const FORWARDED: usize = 16;
/// The most of one machine's questions by UDP waiting for one of its own
/// places to be free, beyond [`FORWARDED`]: 256 in hand at one moment, asked
/// and waiting together. A waiting question holds its bytes (at most
/// [`MOST_UDP`]: a longer one does not wait), a count and a task, so a
/// machine's flood costs that machine under 1 MiB.
/// More are answered at once as failed, and take nothing from another
/// machine's.
const WAITING: usize = 240;
/// How long a question waits for one of its machine's places: under the 2.5 s
/// after which musl's resolver asks again (glibc's at 5 s), so that a wait
/// never meets its own second asking; a name server that takes 100 ms clears
/// 256 through 16 places in 1.6 s.
const WAIT_FOR_PLACE: Duration = Duration::from_secs(2);
const BIND_AGAIN: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Transport {
    Udp,
    Tcp,
}

impl Transport {
    const fn other(self) -> Self {
        match self {
            Self::Udp => Self::Tcp,
            Self::Tcp => Self::Udp,
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Directory {
    networks: HashMap<(Scope, Ipv4Addr), String>,
    /// The machine of each net, by the scope and the address it asks from.
    machines: HashMap<(Scope, Ipv4Addr), Arc<str>>,
    names: HashMap<String, HashMap<LowerName, Vec<Ipv4Addr>>>,
    /// What each net may send out, as its tap holds it.
    egress: HashMap<(Scope, Ipv4Addr), virtax_network::Egress>,
    /// The name servers each net may itself reach, by the transport it asks
    /// by: those it is asked of for its outside names.
    asks: HashMap<(Scope, Ipv4Addr), Asks>,
    /// The routed networks with a net of a machine on this worker: those
    /// whose names are answered here, each at its own device.
    here: BTreeSet<Vni>,
    /// The cluster's zones, answered as its DNS listeners answer them.
    zones: Zones,
}

/// The cluster's zones as the agreed state holds them, with the authority
/// that answers for them: the same the ingress nodes' DNS listeners answer
/// from, so that a machine and the outside are told the same.
#[derive(Clone, Default)]
struct Zones {
    /// The zones as the agreed state holds them: a rebuild that finds them
    /// so, and the rules as they were, keeps the authority already built.
    rows: Arc<[virtax_cluster::proto::Zone]>,
    held: Vec<virtax_zones::Zone>,
    keyed: bool,
    authority: Arc<Option<virtax_zones::Authority>>,
}

impl Zones {
    /// The zones of `state`, the same `previous` (its authority shared, not
    /// built again) when its zones and its rules are as `previous` found
    /// them.
    fn after(state: &virtax_cluster::state::State, previous: &Self) -> Self {
        let table = state.table::<virtax_cluster::state::Zones>();
        let keyed = virtax_cluster::rules::fifth(state);
        if keyed == previous.keyed && table.in_order().eq(previous.rows.iter()) {
            return previous.clone();
        }
        let rows: Arc<[virtax_cluster::proto::Zone]> = table.in_order().cloned().collect();
        let held: Vec<virtax_zones::Zone> = rows
            .iter()
            .filter_map(|zone| match virtax_zones::Zone::from_proto(zone) {
                Ok(zone) => Some(zone),
                Err(error) => {
                    tracing::warn!(zone = %zone.id, %error, "a zone the cluster holds is not answered here");
                    None
                }
            })
            .collect();
        let authority =
            (!held.is_empty()).then(|| virtax_zones::Authority::new(&held, None, keyed));
        Self {
            rows,
            held,
            keyed,
            authority: Arc::new(authority),
        }
    }

    fn authority(&self) -> Option<&virtax_zones::Authority> {
        self.authority.as_ref().as_ref()
    }
}

impl PartialEq for Zones {
    fn eq(&self, other: &Self) -> bool {
        self.keyed == other.keyed && self.held == other.held
    }
}

impl Eq for Zones {}

impl std::fmt::Debug for Zones {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Zones")
            .field("zones", &self.held.len())
            .field("keyed", &self.keyed)
            .finish()
    }
}

/// The name servers a net may itself reach on the DNS port, over UDP and
/// over TCP.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Asks {
    udp: Arc<[SocketAddr]>,
    tcp: Arc<[SocketAddr]>,
}

fn answers(machine: &cluster::Placed) -> bool {
    matches!(
        machine.phase(),
        model::Phase::Running | model::Phase::Paused
    )
}

fn nets(machine: &cluster::Placed) -> impl Iterator<Item = &model::NetDevice> {
    machine
        .shape
        .iter()
        .flat_map(|shape| &shape.devices)
        .filter_map(|device| match &device.kind {
            Some(model::device::Kind::Net(net)) => Some(net),
            _ => None,
        })
}

/// Whether a net with `egress` may itself reach the name server `server` by
/// `transport`, as its tap judges what the machine sends. Its rules can name
/// no IPv6 address, so only a net that lets everything out reaches one.
fn reaches(egress: &virtax_network::Egress, server: SocketAddr, transport: Transport) -> bool {
    let transport = match transport {
        Transport::Udp => virtax_network::Transport::Udp,
        Transport::Tcp => virtax_network::Transport::Tcp,
    };
    match server.ip() {
        IpAddr::V4(address) => {
            virtax_network::lets_reach(egress, address, transport, server.port())
        }
        IpAddr::V6(_) => *egress == virtax_network::Egress::Everything,
    }
}

fn whole(mut name: Name) -> Option<LowerName> {
    name.set_fqdn(true);
    (!name.is_root()).then(|| LowerName::new(&name))
}

fn name(text: &str) -> Option<LowerName> {
    let name = match text.is_ascii() {
        true => Name::from_ascii(text),
        false => Name::from_utf8(text),
    };
    whole(name.ok()?)
}

impl Directory {
    /// [`Directory::after`] none before.
    #[cfg(test)]
    pub fn new(state: &virtax_cluster::state::State, node: &str) -> Self {
        Self::after(state, node, &Self::default())
    }

    /// The names of every net, by the scope and the address each asks from,
    /// and the routed networks with a net on the worker `node`. A net whose
    /// scope cannot be read is no part of it. No net asks a name server of
    /// it until it is given the cluster's ([`Directory::with_name_servers`]).
    /// Built after `previous`: the cluster's zones it holds are kept, not
    /// parsed and built again, when `state`'s are as they were.
    pub fn after(state: &virtax_cluster::state::State, node: &str, previous: &Self) -> Self {
        let mut directory = Self {
            zones: Zones::after(state, &previous.zones),
            ..Self::default()
        };
        for machine in state.taken_order::<virtax_cluster::state::Machines>() {
            let answering = answers(machine);
            let on_this_worker = machine.on.as_deref() == Some(node);
            for net in nets(machine) {
                let Some(scope) = crate::net::scope_of(net) else {
                    continue;
                };
                if let (Scope::Evpn(vni), true) = (scope, on_this_worker) {
                    directory.here.insert(vni);
                }
                let Some(address) = net
                    .address
                    .as_deref()
                    .and_then(|address| address.parse::<Ipv4Addr>().ok())
                else {
                    continue;
                };
                directory
                    .networks
                    .insert((scope, address), net.network.clone());
                directory
                    .machines
                    .insert((scope, address), Arc::from(machine.id.as_str()));
                directory
                    .egress
                    .insert((scope, address), crate::net::egress(net.egress.as_ref()));
                if !answering {
                    continue;
                }
                let names = directory.names.entry(net.network.clone()).or_default();
                for found in net.names.iter().filter_map(|given| name(given)) {
                    let addresses = names.entry(found).or_default();
                    if !addresses.contains(&address) {
                        addresses.push(address);
                    }
                }
            }
        }
        directory
    }

    /// The directory, each net asking of `servers` only those it may itself
    /// reach on the DNS port: the host's resolver does nothing for a machine
    /// that the machine's own rules forbid it.
    #[must_use]
    pub fn with_name_servers(mut self, servers: &[SocketAddr]) -> Self {
        let of = |egress: &virtax_network::Egress, transport| -> Arc<[SocketAddr]> {
            servers
                .iter()
                .copied()
                .filter(|server| reaches(egress, *server, transport))
                .collect()
        };
        self.asks = self
            .egress
            .iter()
            .map(|(at, egress)| {
                let asks = Asks {
                    udp: of(egress, Transport::Udp),
                    tcp: of(egress, Transport::Tcp),
                };
                (*at, asks)
            })
            .collect();
        self
    }

    /// The name servers the net of `scope` at `from` may be asked of by
    /// `transport`: none where its rules let it reach none.
    fn asks(
        &self,
        scope: Scope,
        from: Ipv4Addr,
        transport: Transport,
    ) -> Option<&Arc<[SocketAddr]>> {
        let asks = self.asks.get(&(scope, from))?;
        let servers = match transport {
            Transport::Udp => &asks.udp,
            Transport::Tcp => &asks.tcp,
        };
        (!servers.is_empty()).then_some(servers)
    }

    /// The addresses `asked` has on the network of `from`, for the tests
    /// that read a worker's directory whole.
    #[cfg(test)]
    pub(crate) fn addresses_of(&self, from: Ipv4Addr, asked: &str) -> Option<Vec<Ipv4Addr>> {
        self.addresses_in(Scope::Cluster, from, asked)
    }

    /// As [`addresses_of`](Self::addresses_of), for a net of `scope`.
    #[cfg(test)]
    pub(crate) fn addresses_in(
        &self,
        scope: Scope,
        from: Ipv4Addr,
        asked: &str,
    ) -> Option<Vec<Ipv4Addr>> {
        let network = self.network(scope, from)?;
        self.named(network, &name(asked)?).map(<[Ipv4Addr]>::to_vec)
    }

    fn network(&self, scope: Scope, from: Ipv4Addr) -> Option<&str> {
        self.networks.get(&(scope, from)).map(String::as_str)
    }

    fn named(&self, network: &str, name: &LowerName) -> Option<&[Ipv4Addr]> {
        self.names
            .get(network)?
            .get(name)
            .map(Vec::as_slice)
            .filter(|addresses| !addresses.is_empty())
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Reply {
    Answer(Vec<u8>),
    /// Asked of these name servers, in turn.
    Forward(Arc<[SocketAddr]>),
    Silence,
}

fn respond(
    directory: &Directory,
    scope: Scope,
    from: Ipv4Addr,
    question: &[u8],
    transport: Transport,
) -> Reply {
    let request = match Message::from_vec(question) {
        Ok(request) => request,
        Err(_) => return malformed(question),
    };
    if request.metadata.message_type == MessageType::Response {
        return Reply::Silence;
    }
    let Some(network) = directory.network(scope, from) else {
        return error(&request.metadata, ResponseCode::Refused);
    };
    let elsewhere = || match directory.asks(scope, from, transport) {
        Some(servers) => Reply::Forward(Arc::clone(servers)),
        None if directory.asks(scope, from, transport.other()).is_some() => {
            unasked(&request, ResponseCode::Refused)
        }
        None => unasked(&request, ResponseCode::NXDomain),
    };
    let (OpCode::Query, [query]) = (request.metadata.op_code, request.queries.as_slice()) else {
        return elsewhere();
    };
    if query.query_class() != DNSClass::IN {
        return elsewhere();
    }
    let asked = whole(query.name().clone());
    // A transfer of one of the cluster's zones is refused here, as its DNS
    // listeners refuse it, and never leaves the host.
    if matches!(query.query_type(), RecordType::AXFR | RecordType::IXFR)
        && asked.as_ref().is_some_and(|asked| {
            directory
                .zones
                .authority()
                .is_some_and(|authority| authority.zone(asked).is_some())
        })
    {
        return unasked(&request, ResponseCode::Refused);
    }
    // A net's name on the machine's own network first; then a name under
    // one of the cluster's zones, as its DNS listeners answer it, but for one
    // a zone not handed to the cluster lacks, which the name servers are
    // asked, so that such a zone hides no public name.
    let local = match asked
        .as_ref()
        .and_then(|asked| directory.named(network, asked))
    {
        Some(addresses) => Local::Net(addresses),
        None => match asked
            .as_ref()
            .and_then(|asked| in_a_zone(directory, asked, query.query_type()))
        {
            Some(found) => Local::Zone(found),
            None => return elsewhere(),
        },
    };
    let mut response = Message::response(request.metadata.id, request.metadata.op_code);
    response.metadata = Metadata::response_from_request(&request.metadata);
    response.metadata.authoritative = true;
    response.metadata.recursion_available = true;
    response.add_queries(request.queries.iter().cloned());
    let limit = match (transport, &request.edns) {
        (Transport::Tcp, _) => u16::MAX,
        (Transport::Udp, None) => PLAIN_UDP,
        (Transport::Udp, Some(edns)) => edns.max_payload().clamp(PLAIN_UDP, MOST_UDP),
    };
    if let Some(edns) = &request.edns {
        let mut ours = Edns::new();
        ours.set_max_payload(MOST_UDP);
        response.set_edns(ours);
        if edns.version() > 0 {
            response.metadata.response_code = ResponseCode::BADVERS;
            return encoded(&response, limit);
        }
    }
    match local {
        Local::Net(addresses) => {
            if matches!(query.query_type(), RecordType::A | RecordType::ANY) {
                response.add_answers(addresses.iter().map(|address| {
                    Record::from_rdata(query.name().clone(), TTL, RData::A(A(*address)))
                }));
            }
        }
        Local::Zone(found) => {
            response.metadata.response_code = found.code;
            response.add_answers(found.answers);
            response.add_authorities(found.authorities);
            response.add_additionals(found.additionals);
        }
    }
    encoded(&response, limit)
}

/// What a worker answers itself, of a machine's question.
enum Local<'a> {
    /// The addresses of a net of the machine's own network.
    Net(&'a [Ipv4Addr]),
    /// What one of the cluster's zones says.
    Zone(virtax_zones::Found),
}

/// What one of the cluster's zones says of `asked`, as its DNS listeners
/// answer it; none when no zone covers it, or when a zone not handed to the
/// cluster does not have it.
fn in_a_zone(
    directory: &Directory,
    asked: &LowerName,
    kind: RecordType,
) -> Option<virtax_zones::Found> {
    let authority = directory.zones.authority()?;
    let zone = authority.zone(asked)?;
    match virtax_zones::answer(authority, asked, kind) {
        virtax_zones::Answer::Authoritative(found)
            if found.code == ResponseCode::NXDomain && !zone.delegated() =>
        {
            None
        }
        virtax_zones::Answer::Authoritative(found) => Some(found),
        virtax_zones::Answer::Refused => None,
    }
}

/// The answer for a name that is not of the net's own network, asked by a
/// transport by which the net may itself reach no name server, so that
/// nothing it asks leaves. `code` is NXDOMAIN where the net reaches no name
/// server at all (it lets nothing out, or its rules reach none), and REFUSED
/// where it reaches one by the other transport: the name may well be there,
/// and a resolver that retries a truncated answer over TCP must not take it
/// for missing.
fn unasked(request: &Message, code: ResponseCode) -> Reply {
    let mut response = Message::response(request.metadata.id, request.metadata.op_code);
    response.metadata = Metadata::response_from_request(&request.metadata);
    response.metadata.recursion_available = true;
    response.metadata.response_code = code;
    response.add_queries(request.queries.iter().cloned());
    encoded(&response, PLAIN_UDP)
}

fn encoded(response: &Message, limit: u16) -> Reply {
    let whole = match response.to_vec() {
        Ok(whole) => whole,
        Err(error) => {
            tracing::warn!(error = %error, "cannot write a DNS answer");
            return error_reply(
                response.metadata.id,
                response.metadata.op_code,
                ResponseCode::ServFail,
            );
        }
    };
    if whole.len() <= usize::from(limit) {
        return Reply::Answer(whole);
    }
    match response.truncate().to_vec() {
        Ok(cut) => Reply::Answer(cut),
        Err(_) => Reply::Silence,
    }
}

fn error(metadata: &Metadata, code: ResponseCode) -> Reply {
    error_reply(metadata.id, metadata.op_code, code)
}

fn error_reply(id: u16, op_code: OpCode, code: ResponseCode) -> Reply {
    match Message::error_msg(id, op_code, code).to_vec() {
        Ok(reply) => Reply::Answer(reply),
        Err(_) => Reply::Silence,
    }
}

fn malformed(question: &[u8]) -> Reply {
    let Ok(header) = Header::from_bytes(question) else {
        return Reply::Silence;
    };
    match header.metadata.message_type {
        MessageType::Response => Reply::Silence,
        MessageType::Query => error(&header.metadata, ResponseCode::FormErr),
    }
}

fn unanswered(question: &[u8]) -> Option<Vec<u8>> {
    let header = Header::from_bytes(question).ok()?;
    match error(&header.metadata, ResponseCode::ServFail) {
        Reply::Answer(reply) => Some(reply),
        Reply::Forward(_) | Reply::Silence => None,
    }
}

async fn forward(
    question: &[u8],
    upstream: &[SocketAddr],
    transport: Transport,
) -> Option<Vec<u8>> {
    let id = question.get(..2)?;
    // The first answer that says its server cannot answer the question, kept
    // for the machine should no later server answer it.
    let mut cannot = None;
    let deadline = tokio::time::Instant::now() + SEARCH;
    for server in upstream {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            tracing::debug!(%server, "the search's time ran out before this name server was asked");
            break;
        }
        let wait = UPSTREAM.min(left);
        let asked = match transport {
            Transport::Udp => tokio::time::timeout(wait, over_udp(question, id, *server)).await,
            Transport::Tcp => tokio::time::timeout(wait, over_tcp(question, id, *server)).await,
        };
        match asked {
            Ok(Ok(answer)) => {
                // It answers, whatever it says: it is not one that cannot be
                // asked.
                let again = failing().remove(&(*server, transport));
                if again {
                    tracing::info!(%server, ?transport, "a name server that could not be asked answers again");
                }
                if says_it_cannot_answer(&answer) {
                    tracing::debug!(%server, ?transport, "a name server says it cannot answer the question: the next is asked");
                    cannot.get_or_insert(answer);
                    continue;
                }
                return Some(answer);
            }
            Ok(Err(error)) => {
                let first = failing().insert((*server, transport));
                match first {
                    true => {
                        tracing::warn!(%server, ?transport, error = %error, "a name server cannot be asked: machines' questions go to the next, and are answered as failed when none answers; said again once it answers")
                    }
                    false => {
                        tracing::debug!(%server, error = %error, "a name server did not answer")
                    }
                }
            }
            Err(_) => tracing::debug!(%server, "a name server did not answer in time"),
        }
    }
    cannot.or_else(|| unanswered(question))
}

/// Whether `answer` says its server cannot answer the question (a server
/// failure, a refusal, not implemented), not what the answer is: the next
/// server is asked then. That there is no such name is an answer.
fn says_it_cannot_answer(answer: &[u8]) -> bool {
    const SERVER_FAILURE: u8 = 2;
    const NOT_IMPLEMENTED: u8 = 4;
    const REFUSED: u8 = 5;
    answer
        .get(3)
        .is_some_and(|flags| matches!(flags & 0x0f, SERVER_FAILURE | NOT_IMPLEMENTED | REFUSED))
}

/// The name servers that could not be asked, by how, since they last
/// answered: each is said once, when it first fails, not at every question.
fn failing() -> std::sync::MutexGuard<'static, BTreeSet<(SocketAddr, Transport)>> {
    static FAILING: Mutex<BTreeSet<(SocketAddr, Transport)>> = Mutex::new(BTreeSet::new());
    FAILING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where a question to `server` is sent from: any address of its own family,
/// so that a server at an IPv6 address is asked as one at an IPv4 address.
fn from_for(server: SocketAddr) -> SocketAddr {
    match server {
        SocketAddr::V4(_) => SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
        SocketAddr::V6(_) => SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0),
    }
}

async fn over_udp(question: &[u8], id: &[u8], server: SocketAddr) -> io::Result<Vec<u8>> {
    let socket = UdpSocket::bind(from_for(server)).await?;
    socket.connect(server).await?;
    socket.send(question).await?;
    // The room for an answer is taken only once one is there: a question
    // waiting holds none of it.
    loop {
        socket.readable().await?;
        let mut answer = vec![0; LARGEST];
        let length = match socket.try_recv(&mut answer) {
            Ok(length) => length,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
            Err(error) => return Err(error),
        };
        if answer.get(..length.min(2)) == Some(id) {
            answer.truncate(length);
            answer.shrink_to_fit();
            return Ok(answer);
        }
    }
}

async fn over_tcp(question: &[u8], id: &[u8], server: SocketAddr) -> io::Result<Vec<u8>> {
    let mut stream = TcpStream::connect(server).await?;
    let length = u16::try_from(question.len()).map_err(io::Error::other)?;
    let mut framed = Vec::with_capacity(question.len() + 2);
    framed.extend_from_slice(&length.to_be_bytes());
    framed.extend_from_slice(question);
    stream.write_all(&framed).await?;
    let length = stream.read_u16().await?;
    let mut answer = vec![0; usize::from(length)];
    stream.read_exact(&mut answer).await?;
    match answer.get(..2) == Some(id) {
        true => Ok(answer),
        false => Err(io::Error::other("the answer is to another question")),
    }
}

type Current = watch::Receiver<Arc<Directory>>;

/// Who asks: the machine of the net at an address, or the address itself
/// where no machine's net has it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Asker {
    Machine(Arc<str>),
    Address(Scope, Ipv4Addr),
}

impl Directory {
    fn asker(&self, scope: Scope, from: Ipv4Addr) -> Asker {
        match self.machines.get(&(scope, from)) {
            Some(machine) => Asker::Machine(Arc::clone(machine)),
            None => Asker::Address(scope, from),
        }
    }
}

/// What each asker holds of one kind at the resolver, at most `most` each,
/// whatever its scope and its nets: what one holds takes nothing from
/// another's. All askers together hold at most `ceiling`, sized against what
/// the host needs to go on working: at it, a new one is refused as over an
/// asker's own bound.
#[derive(Debug)]
struct Held {
    what: &'static str,
    most: usize,
    ceiling: usize,
    holding: Mutex<Holding>,
    /// How many questions were let in to be asked or to wait, for the tests
    /// that count what a flood is given.
    #[cfg(test)]
    admitted: std::sync::atomic::AtomicUsize,
}

#[derive(Debug, Default)]
struct Holding {
    by: HashMap<Asker, usize>,
    all: usize,
    /// Each asker's questions waiting for one of its places, with what tells
    /// them one of its own is free: no other asker's place wakes them.
    waiting: HashMap<Asker, Waiters>,
    /// The questions of all askers waiting: at most the ceiling, as places.
    waiting_all: usize,
    /// When the log last said the ceiling was reached.
    said: Option<Instant>,
    /// How many times each asker's waiting questions were woken, for the
    /// tests that count it.
    #[cfg(test)]
    woken: HashMap<Asker, usize>,
}

/// One asker's waiting questions: how many, and what its freed places tell.
#[derive(Debug)]
struct Waiters {
    count: usize,
    freed: Arc<tokio::sync::Notify>,
}

/// How often at most the log says the resolver is at a ceiling.
const SAID_AGAIN: Duration = Duration::from_secs(60);

/// One of an asker's places, given back when dropped.
struct Place {
    held: Arc<Held>,
    asker: Asker,
}

/// What a question is let in to: a place, a wait for one, or neither.
enum Admitted {
    Place(Place),
    Wait(Waiting),
    Refused,
}

impl Held {
    fn new(what: &'static str, most: usize, ceiling: usize) -> Arc<Self> {
        Arc::new(Self {
            what,
            most,
            ceiling,
            holding: Mutex::new(Holding::default()),
            #[cfg(test)]
            admitted: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    /// What `asker`'s question is let in to, judged at once under the lock
    /// alone: a place when it holds fewer than its most and all askers fewer
    /// than the ceiling; else, while it holds its most, a wait counted against
    /// it, when it has fewer than `may_wait` waiting and all askers fewer than
    /// the ceiling waiting; else neither.
    fn admit(self: &Arc<Self>, asker: &Asker, may_wait: usize) -> Admitted {
        let mut holding = self.holding.lock().unwrap_or_else(PoisonError::into_inner);
        match self.taken_in(&mut holding, asker) {
            Taken::Place(place) => return self.counted(Admitted::Place(place)),
            Taken::AtTheCeiling => return Admitted::Refused,
            Taken::AtItsMost => {}
        }
        if holding.waiting_all >= self.ceiling {
            return Admitted::Refused;
        }
        let count = holding
            .waiting
            .get(asker)
            .map_or(0, |waiters| waiters.count);
        if count >= may_wait {
            return Admitted::Refused;
        }
        let waiters = holding
            .waiting
            .entry(asker.clone())
            .or_insert_with(|| Waiters {
                count: 0,
                freed: Arc::new(tokio::sync::Notify::new()),
            });
        waiters.count += 1;
        let freed = Arc::clone(&waiters.freed);
        holding.waiting_all += 1;
        self.counted(Admitted::Wait(Waiting {
            held: Arc::clone(self),
            asker: asker.clone(),
            freed,
        }))
    }

    fn counted(&self, admitted: Admitted) -> Admitted {
        #[cfg(test)]
        self.admitted
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        admitted
    }

    /// A place for `asker`, or none when it holds its most or all askers
    /// together hold the ceiling.
    fn take(self: &Arc<Self>, asker: Asker) -> Option<Place> {
        match self.taken(&asker) {
            Taken::Place(place) => Some(place),
            Taken::AtItsMost | Taken::AtTheCeiling => None,
        }
    }

    fn taken(self: &Arc<Self>, asker: &Asker) -> Taken {
        let mut holding = self.holding.lock().unwrap_or_else(PoisonError::into_inner);
        self.taken_in(&mut holding, asker)
    }

    fn taken_in(self: &Arc<Self>, holding: &mut Holding, asker: &Asker) -> Taken {
        if holding.by.get(asker).copied().unwrap_or_default() >= self.most {
            return Taken::AtItsMost;
        }
        if holding.all >= self.ceiling {
            if holding.said.is_none_or(|said| said.elapsed() >= SAID_AGAIN) {
                holding.said = Some(Instant::now());
                tracing::warn!(
                    what = self.what,
                    ceiling = self.ceiling,
                    "the resolver is at its ceiling for all machines together: new ones are refused until some end"
                );
            }
            return Taken::AtTheCeiling;
        }
        *holding.by.entry(asker.clone()).or_default() += 1;
        holding.all += 1;
        Taken::Place(Place {
            held: Arc::clone(self),
            asker: asker.clone(),
        })
    }

    #[cfg(test)]
    fn of(&self, asker: &Asker) -> usize {
        let holding = self.holding.lock().unwrap_or_else(PoisonError::into_inner);
        holding.by.get(asker).copied().unwrap_or_default()
    }

    #[cfg(test)]
    fn all(&self) -> usize {
        self.holding
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .all
    }

    #[cfg(test)]
    fn waiting(&self) -> (usize, HashMap<Asker, usize>) {
        let holding = self.holding.lock().unwrap_or_else(PoisonError::into_inner);
        (holding.waiting_all, holding.woken.clone())
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let freed = {
            let mut holding = self
                .held
                .holding
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(holds) = holding.by.get_mut(&self.asker) {
                *holds -= 1;
                if *holds == 0 {
                    holding.by.remove(&self.asker);
                }
                holding.all -= 1;
            }
            holding
                .waiting
                .get(&self.asker)
                .map(|waiters| Arc::clone(&waiters.freed))
        };
        // One of the asker's own waiting questions, and no other asker's.
        if let Some(freed) = freed {
            freed.notify_one();
        }
    }
}

/// What a take finds.
enum Taken {
    Place(Place),
    /// The asker holds its most.
    AtItsMost,
    /// All askers together hold the ceiling.
    AtTheCeiling,
}

/// One of an asker's questions waiting for a place, uncounted when dropped.
struct Waiting {
    held: Arc<Held>,
    asker: Asker,
    freed: Arc<tokio::sync::Notify>,
}

impl Waiting {
    /// The first of its asker's own places freed within `within`, or none:
    /// nothing of another asker's is ever taken for it.
    async fn place(self, within: Duration) -> Option<Place> {
        let until = tokio::time::Instant::now() + within;
        loop {
            let freed = self.freed.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            match self.held.taken(&self.asker) {
                Taken::Place(place) => return Some(place),
                Taken::AtTheCeiling => return None,
                Taken::AtItsMost => {}
            }
            if tokio::time::timeout_at(until, freed).await.is_err() {
                return None;
            }
            #[cfg(test)]
            {
                let mut holding = self
                    .held
                    .holding
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                *holding.woken.entry(self.asker.clone()).or_default() += 1;
            }
        }
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let mut holding = self
            .held
            .holding
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(waiters) = holding.waiting.get_mut(&self.asker) {
            waiters.count -= 1;
            if waiters.count == 0 {
                holding.waiting.remove(&self.asker);
            }
            holding.waiting_all -= 1;
        }
    }
}

/// The bounds of every machine at the resolver, one for each kind, kept
/// across every scope a worker answers in, and the ceilings of all machines
/// together.
#[derive(Debug, Clone)]
struct Bounds {
    conversations: Arc<Held>,
    forwarded: Arc<Held>,
}

/// The ceilings when the host does not say what it has: as for this many
/// machines at their bounds.
const MACHINES_WHEN_UNSAID: usize = 64;

impl Bounds {
    fn within(conversations: usize, forwarded: usize) -> Self {
        Self {
            conversations: Held::new("connections", CONVERSATIONS, conversations),
            forwarded: Held::new("questions waiting on a name server", FORWARDED, forwarded),
        }
    }

    /// The ceilings this host allows, read as the resolver starts:
    /// - the questions waiting on a name server, each on a port of the
    ///   host's own, at half the host's ephemeral ports, so that the host
    ///   keeps the other half for its own connections (to the storage
    ///   server, the control nodes, the other workers);
    /// - the connections at a quarter of the worker's descriptors: each
    ///   holds its own, and one to a name server while it is forwarded, so
    ///   they take at most half, and the worker keeps the rest.
    fn of_this_host() -> Self {
        let forwarded = match ephemeral_ports() {
            Ok(ports) => ports / 2,
            Err(error) => {
                tracing::warn!(error = %error, "cannot read the host's ephemeral ports; the resolver's ceiling is kept small");
                FORWARDED * MACHINES_WHEN_UNSAID
            }
        };
        let conversations = match descriptors() {
            Ok(descriptors) => descriptors / 4,
            Err(error) => {
                tracing::warn!(error = %error, "cannot read the worker's descriptor limit; the resolver's ceiling is kept small");
                CONVERSATIONS * MACHINES_WHEN_UNSAID
            }
        };
        tracing::info!(
            conversations,
            forwarded,
            "the resolver's ceilings for all machines together"
        );
        Self::within(conversations, forwarded)
    }
}

/// How many ephemeral ports the host has: the span its kernel gives out
/// for connections that name none.
fn ephemeral_ports() -> io::Result<usize> {
    let said = std::fs::read_to_string("/proc/sys/net/ipv4/ip_local_port_range")?;
    ports_in(&said).ok_or_else(|| io::Error::other(format!("not a range of ports: {said:?}")))
}

/// The span of a range of ports as the kernel writes it: its first and its
/// last, both given out.
fn ports_in(said: &str) -> Option<usize> {
    let mut ends = said.split_whitespace().map(str::parse::<u16>);
    let (Some(Ok(first)), Some(Ok(last)), None) = (ends.next(), ends.next(), ends.next()) else {
        return None;
    };
    (first <= last).then(|| usize::from(last - first) + 1)
}

/// The worker's own limit of open descriptors.
fn descriptors() -> io::Result<usize> {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit writes one rlimit into the one it is given.
    let read = unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) };
    if read != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(usize::try_from(limit.rlim_cur).unwrap_or(usize::MAX))
}

/// Answers names at `gateway`: the cluster's own nets' questions on the
/// worker's own device `device`, or by any device on a worker whose host has
/// no endpoint, as before there were routed networks, and each routed
/// network's with a net here
/// on that routed network's own device, once the network has made it. A
/// socket hears only what arrives by its device, so a question is answered
/// in the scope it was asked in, and its answer leaves by the same device.
pub async fn serve<C: Cluster>(
    gateway: Ipv4Addr,
    device: Option<String>,
    upstream: Vec<SocketAddr>,
    cluster: Arc<C>,
    stop: CancellationToken,
) {
    let at = SocketAddr::new(IpAddr::V4(gateway), PORT);
    let Some((udp, tcp)) = bind(at, device.as_deref(), &stop).await else {
        return;
    };
    tracing::info!(%at, device = device.as_deref().unwrap_or("any"), ?upstream, "answering names for the machines");
    let current = follow(cluster, upstream, stop.clone());
    let bounds = Bounds::of_this_host();
    tokio::join!(
        answer(
            Scope::Cluster,
            udp,
            tcp,
            current.clone(),
            bounds.clone(),
            stop.clone()
        ),
        scopes(at, current, bounds, stop),
    );
}

/// Keeps one pair of sockets for each routed network with a net here, bound
/// to its device once that is there, and none for any other: looked at
/// whenever the cluster changes and every second, since the network makes a
/// device as it applies its routes.
async fn scopes(at: SocketAddr, mut current: Current, bounds: Bounds, stop: CancellationToken) {
    // By routed network, the device the sockets are bound to and what ends
    // them: a device made anew has another index, and sockets bound to the
    // one before hear nothing, so they are bound again.
    let mut serving: BTreeMap<Vni, (u32, CancellationToken)> = BTreeMap::new();
    loop {
        let here = current.borrow_and_update().here.clone();
        let ready = virtax_network::names_devices_ready();
        serving.retain(|vni, (index, serves)| {
            let keep = here.contains(vni) && ready.get(vni) == Some(index);
            if !keep {
                serves.cancel();
                match ready.get(vni) {
                    Some(_) if here.contains(vni) => tracing::info!(%vni, "the device for names of a routed network was made anew: its names are answered on the new one"),
                    _ => tracing::info!(%vni, "names of a routed network with no net here any more are no longer answered"),
                }
            }
            keep
        });
        let missing: Vec<Vni> = here
            .iter()
            .filter(|vni| !serving.contains_key(vni))
            .copied()
            .collect();
        for vni in &missing {
            let Some(index) = ready.get(vni).copied() else {
                continue;
            };
            let device = virtax_network::names_device(*vni);
            match bound(at, Some(&device)) {
                Ok((udp, tcp)) => {
                    let serves = stop.child_token();
                    tokio::spawn(answer(
                        Scope::Evpn(*vni),
                        udp,
                        tcp,
                        current.clone(),
                        bounds.clone(),
                        serves.clone(),
                    ));
                    tracing::info!(%vni, %device, "answering names of a routed network with a net here");
                    serving.insert(*vni, (index, serves));
                }
                Err(error) => {
                    tracing::warn!(%vni, %device, error = %error, "cannot listen for names of a routed network yet");
                }
            }
        }
        tokio::select! {
            () = stop.cancelled() => return,
            _ = current.changed() => {}
            () = tokio::time::sleep(BIND_AGAIN) => {}
        }
    }
}

async fn answer(
    scope: Scope,
    udp: UdpSocket,
    tcp: TcpListener,
    current: Current,
    bounds: Bounds,
    stop: CancellationToken,
) {
    tokio::join!(
        datagrams(
            scope,
            Arc::new(udp),
            current.clone(),
            Arc::clone(&bounds.forwarded),
            stop.clone()
        ),
        streams(scope, tcp, current, bounds.conversations, stop),
    );
}

/// A UDP socket and a TCP listener at `at`, each bound to `device` before it
/// is bound to the address.
fn bound(at: SocketAddr, device: Option<&str>) -> io::Result<(UdpSocket, TcpListener)> {
    let udp = to_device(libc::SOCK_DGRAM, at, device)?;
    let tcp = to_device(libc::SOCK_STREAM, at, device)?;
    // SAFETY: tcp is a socket of ours, bound and not yet listening.
    if unsafe { libc::listen(tcp.as_raw_fd(), 1024) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let udp = std::net::UdpSocket::from(udp);
    udp.set_nonblocking(true)?;
    let tcp = std::net::TcpListener::from(tcp);
    tcp.set_nonblocking(true)?;
    Ok((UdpSocket::from_std(udp)?, TcpListener::from_std(tcp)?))
}

fn to_device(kind: libc::c_int, at: SocketAddr, device: Option<&str>) -> io::Result<OwnedFd> {
    let SocketAddr::V4(at) = at else {
        return Err(io::Error::from(io::ErrorKind::Unsupported));
    };
    // SAFETY: socket has no memory preconditions.
    let raw = unsafe { libc::socket(libc::AF_INET, kind | libc::SOCK_CLOEXEC, 0) };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: raw is a socket just made and owned by nothing else.
    let socket = unsafe { OwnedFd::from_raw_fd(raw) };
    if let Some(device) = device {
        let name = device.as_bytes();
        // SAFETY: the option is the device's name, of the length given, living across the call.
        let set = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_BINDTODEVICE,
                name.as_ptr().cast(),
                libc::socklen_t::try_from(name.len()).unwrap_or(libc::socklen_t::MAX),
            )
        };
        if set < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    // The names' TCP socket binds past a connection closed on the same
    // address and port, by this worker or the one that ran before it: the
    // connection's TIME_WAIT would keep it off the port for a minute. A port
    // another socket listens on is still refused. Not for UDP, where the
    // option would let a second socket share the port.
    if kind == libc::SOCK_STREAM {
        let on: libc::c_int = 1;
        // SAFETY: the option is a c_int of the size given, living across the call.
        let set = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_REUSEADDR,
                (&raw const on).cast(),
                size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        if set < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    let address = libc::sockaddr_in {
        sin_family: libc::AF_INET as libc::sa_family_t,
        sin_port: at.port().to_be(),
        sin_addr: libc::in_addr {
            s_addr: u32::from(*at.ip()).to_be(),
        },
        sin_zero: [0; 8],
    };
    // SAFETY: the address is a sockaddr_in of the size given, living across the call.
    let tied = unsafe {
        libc::bind(
            socket.as_raw_fd(),
            (&raw const address).cast(),
            size_of::<libc::sockaddr_in>() as libc::socklen_t,
        )
    };
    if tied < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(socket)
}

async fn bind(
    at: SocketAddr,
    device: Option<&str>,
    stop: &CancellationToken,
) -> Option<(UdpSocket, TcpListener)> {
    let mut told = false;
    loop {
        match bound(at, device) {
            Ok(both) => return Some(both),
            Err(error) if !told => {
                tracing::warn!(%at, device = device.unwrap_or("any"), error = %error, "cannot listen for names yet; trying again every second");
                told = true;
            }
            Err(error) => {
                tracing::debug!(%at, device = device.unwrap_or("any"), error = %error, "cannot listen for names yet")
            }
        }
        tokio::select! {
            () = stop.cancelled() => return None,
            () = tokio::time::sleep(BIND_AGAIN) => {}
        }
    }
}

/// The directory as the cluster changes, each net judged against the name
/// servers `upstream`.
fn follow<C: Cluster>(
    cluster: Arc<C>,
    upstream: Vec<SocketAddr>,
    stop: CancellationToken,
) -> Current {
    let mut changes = cluster.changes();
    changes.borrow_and_update();
    let made = move |previous: &Directory| {
        Arc::new(cluster.directory(previous).with_name_servers(&upstream))
    };
    let (send, current) = watch::channel(made(&Directory::default()));
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = stop.cancelled() => return,
                changed = changes.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
            }
            changes.borrow_and_update();
            let next = made(&send.borrow());
            send.send_replace(next);
        }
    });
    current
}

async fn datagrams(
    scope: Scope,
    socket: Arc<UdpSocket>,
    current: Current,
    forwarded: Arc<Held>,
    stop: CancellationToken,
) {
    let mut buffer = vec![0; LARGEST];
    loop {
        let received = tokio::select! {
            () = stop.cancelled() => return,
            received = socket.recv_from(&mut buffer) => received,
        };
        let (length, from) = match received {
            Ok(received) => received,
            Err(error) => {
                tracing::debug!(error = %error, "cannot receive a question for a name");
                continue;
            }
        };
        let SocketAddr::V4(asker) = from else {
            continue;
        };
        let question = buffer.get(..length).unwrap_or_default();
        let reply = respond(
            &current.borrow(),
            scope,
            *asker.ip(),
            question,
            Transport::Udp,
        );
        match reply {
            Reply::Answer(reply) => send(&socket, &reply, from).await,
            Reply::Silence => {}
            Reply::Forward(upstream) => {
                let asker = current.borrow().asker(scope, *asker.ip());
                // Judged here, before anything is copied or spawned: a place,
                // or, for a question no longer than an answer by UDP, a wait
                // for one of the machine's own; else a failure at once, never
                // left for the machine's resolver to give up on. So a flood
                // holds at most its places and its WAITING, each a task and
                // at most MOST_UDP bytes.
                let may_wait = match question.len() <= usize::from(MOST_UDP) {
                    true => WAITING,
                    false => 0,
                };
                let admitted = forwarded.admit(&asker, may_wait);
                if matches!(admitted, Admitted::Refused) {
                    tracing::debug!(%from, "a machine's question for a name finds no place and may not wait: answered as failed");
                    if let Some(reply) = unanswered(question) {
                        send(&socket, &reply, from).await;
                    }
                    continue;
                }
                let (socket, question) = (socket.clone(), question.to_vec());
                tokio::spawn(async move {
                    let place = match admitted {
                        Admitted::Place(place) => place,
                        Admitted::Wait(waiting) => match waiting.place(WAIT_FOR_PLACE).await {
                            Some(place) => place,
                            None => {
                                tracing::debug!(%from, "a machine's question for a name waited in vain for a place: answered as failed");
                                if let Some(reply) = unanswered(&question) {
                                    send(&socket, &reply, from).await;
                                }
                                return;
                            }
                        },
                        Admitted::Refused => return,
                    };
                    if let Some(reply) = forward(&question, &upstream, Transport::Udp).await {
                        send(&socket, &reply, from).await;
                    }
                    drop(place);
                });
            }
        }
    }
}

async fn send(socket: &UdpSocket, reply: &[u8], to: SocketAddr) {
    if let Err(error) = socket.send_to(reply, to).await {
        tracing::debug!(%to, error = %error, "cannot send an answer for a name");
    }
}

async fn streams(
    scope: Scope,
    listener: TcpListener,
    current: Current,
    conversations: Arc<Held>,
    stop: CancellationToken,
) {
    loop {
        let accepted = tokio::select! {
            () = stop.cancelled() => return,
            accepted = listener.accept() => accepted,
        };
        let (stream, from) = match accepted {
            Ok(accepted) => accepted,
            Err(error) => {
                tracing::debug!(error = %error, "cannot accept a connection for names");
                continue;
            }
        };
        let SocketAddr::V4(asker) = from else {
            continue;
        };
        let Some(place) = conversations.take(current.borrow().asker(scope, *asker.ip())) else {
            tracing::debug!(%from, "a machine has its most connections for names open; closing a new one");
            continue;
        };
        let (current, stop) = (current.clone(), stop.clone());
        tokio::spawn(async move {
            tokio::select! {
                () = stop.cancelled() => {}
                () = conversation(stream, scope, *asker.ip(), current) => {}
            }
            drop(place);
        });
    }
}

async fn conversation(mut stream: TcpStream, scope: Scope, asker: Ipv4Addr, current: Current) {
    loop {
        let Ok(Ok(length)) = tokio::time::timeout(TCP_IDLE, stream.read_u16()).await else {
            return;
        };
        let mut question = vec![0; usize::from(length)];
        let Ok(Ok(_)) = tokio::time::timeout(TCP_IDLE, stream.read_exact(&mut question)).await
        else {
            return;
        };
        let reply = respond(&current.borrow(), scope, asker, &question, Transport::Tcp);
        let reply = match reply {
            Reply::Answer(reply) => reply,
            Reply::Silence => continue,
            Reply::Forward(upstream) => match forward(&question, &upstream, Transport::Tcp).await {
                Some(reply) => reply,
                None => continue,
            },
        };
        let Ok(length) = u16::try_from(reply.len()) else {
            return;
        };
        let mut framed = Vec::with_capacity(reply.len() + 2);
        framed.extend_from_slice(&length.to_be_bytes());
        framed.extend_from_slice(&reply);
        let Ok(Ok(())) = tokio::time::timeout(TCP_IDLE, stream.write_all(&framed)).await else {
            return;
        };
    }
}

#[cfg(test)]
mod tests {
    use hickory_proto::op::Query;

    use super::*;

    const ASKER: Ipv4Addr = Ipv4Addr::new(10, 64, 0, 6);

    /// The cluster's name servers in these tests.
    fn name_servers() -> Vec<SocketAddr> {
        vec![
            SocketAddr::from((Ipv4Addr::new(1, 1, 1, 1), PORT)),
            SocketAddr::from((Ipv4Addr::new(8, 8, 8, 8), PORT)),
        ]
    }

    /// Asked of `servers`, in turn.
    fn forwarded(servers: &[SocketAddr]) -> Reply {
        Reply::Forward(servers.into())
    }

    fn machine(
        id: &str,
        phase: model::Phase,
        network: &str,
        address: &str,
        names: &[&str],
    ) -> cluster::Placed {
        cluster::Placed {
            id: id.into(),
            phase: phase.into(),
            shape: Some(model::Shape {
                devices: vec![model::Device {
                    kind: Some(model::device::Kind::Net(model::NetDevice {
                        scope: None,
                        name: "eth0".into(),
                        network: network.into(),
                        address: Some(address.into()),
                        egress: Some(model::Egress {
                            egress: Some(model::egress::Egress::Everything(true)),
                        }),
                        names: names.iter().map(|name| (*name).to_owned()).collect(),
                    })),
                }],
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn directory() -> Directory {
        use model::Phase::{Paused, Running, Stopped};
        Directory::new(
            &crate::machines_held::with(
                cluster::State {
                    ..Default::default()
                },
                vec![
                    machine(
                        "mch_a",
                        Running,
                        "net_a",
                        "10.64.0.2",
                        &["db", "Api.Internal"],
                    ),
                    machine("mch_b", Paused, "net_a", "10.64.0.3", &["db"]),
                    machine("mch_c", Stopped, "net_a", "10.64.0.4", &["db"]),
                    machine("mch_d", Running, "net_b", "10.64.0.5", &["db", "only.b."]),
                    machine("mch_e", Running, "net_a", "10.64.0.6", &[]),
                ],
            ),
            "worker-0",
        )
        .with_name_servers(&name_servers())
    }

    #[test]
    fn a_machine_of_the_clusters_own_reads_no_names_of_a_connected_network_at_its_address() {
        use model::Phase::Running;
        let shared = Ipv4Addr::new(10, 9, 0, 7);
        let mut connected = machine("mch_con", Running, "net_c", "10.9.0.7", &["secret"]);
        let mut shut = machine("mch_shut", Running, "net_c", "10.9.0.8", &["secret"]);
        for placed in [&mut connected, &mut shut] {
            if let Some(model::device::Kind::Net(net)) = placed
                .shape
                .as_mut()
                .and_then(|shape| shape.devices.first_mut())
                .and_then(|device| device.kind.as_mut())
            {
                net.scope = Some(10042);
                net.egress = Some(model::Egress {
                    egress: Some(model::egress::Egress::Everything(false)),
                });
            }
        }
        let directory = Directory::new(
            &crate::machines_held::with(
                cluster::State::default(),
                vec![
                    machine("mch_own", Running, "net_a", "10.9.0.7", &[]),
                    machine("mch_db", Running, "net_a", "10.9.0.2", &["db"]),
                    connected,
                    shut,
                ],
            ),
            "worker-0",
        )
        .with_name_servers(&name_servers());
        assert_eq!(directory.network(Scope::Cluster, shared), Some("net_a"));
        assert_eq!(
            directory.addresses_of(shared, "db"),
            Some(vec![Ipv4Addr::new(10, 9, 0, 2)]),
            "its own network's name"
        );
        assert_eq!(
            directory.addresses_of(shared, "secret"),
            None,
            "never the connected network's"
        );
        assert_eq!(
            directory
                .asks(Scope::Cluster, shared, Transport::Udp)
                .map(|servers| servers.to_vec()),
            Some(name_servers()),
            "nor shut for a connected net that lets nothing out"
        );
        let scope = Scope::Evpn(Vni::new(10042).expect("a number"));
        assert_eq!(directory.network(scope, shared), Some("net_c"));
        assert_eq!(
            directory.addresses_in(scope, shared, "secret"),
            Some(vec![shared, Ipv4Addr::new(10, 9, 0, 8)]),
            "the connected net reads its own network's names"
        );
        assert_eq!(directory.addresses_in(scope, shared, "db"), None);
        assert_eq!(directory.asks(scope, shared, Transport::Udp), None);
        assert_eq!(
            directory.network(Scope::Cluster, Ipv4Addr::new(10, 9, 0, 8)),
            None
        );
    }

    fn looked_up(from: Ipv4Addr, asked: &str) -> Option<Vec<Ipv4Addr>> {
        let directory = directory();
        let network = directory.network(Scope::Cluster, from)?;
        directory
            .named(network, &name(asked)?)
            .map(<[Ipv4Addr]>::to_vec)
    }

    fn question(asked: &str, kind: RecordType) -> Vec<u8> {
        let mut message = Message::query();
        message.metadata.id = 4242;
        message.metadata.recursion_desired = true;
        message.add_query(Query::query(Name::from_ascii(asked).unwrap(), kind));
        message.to_vec().unwrap()
    }

    fn answered(reply: Reply) -> Message {
        match reply {
            Reply::Answer(bytes) => Message::from_vec(&bytes).unwrap(),
            other => panic!("not an answer: {other:?}"),
        }
    }

    fn addresses(message: &Message) -> Vec<String> {
        message
            .answers
            .iter()
            .map(|record| record.data.to_string())
            .collect()
    }

    #[test]
    fn a_name_is_found_on_the_askers_network_alone_with_every_net_that_runs_or_is_paused() {
        let a = |last| Ipv4Addr::new(10, 64, 0, last);
        assert_eq!(looked_up(ASKER, "db"), Some(vec![a(2), a(3)]));
        assert_eq!(looked_up(a(5), "db"), Some(vec![a(5)]));
        assert_eq!(looked_up(ASKER, "only.b"), None);
        assert_eq!(looked_up(a(5), "api.internal"), None);
        assert_eq!(looked_up(Ipv4Addr::new(10, 64, 0, 99), "db"), None);
    }

    #[test]
    fn a_name_held_by_several_answers_their_addresses_in_the_order_the_machines_were_made() {
        use model::Phase::Running;
        let directory = Directory::new(
            &crate::machines_held::with(
                cluster::State::default(),
                vec![
                    machine("mch_z", Running, "net_a", "10.64.0.9", &["web"]),
                    machine("mch_a", Running, "net_a", "10.64.0.5", &["web"]),
                ],
            ),
            "worker-0",
        );
        let network = directory
            .network(Scope::Cluster, Ipv4Addr::new(10, 64, 0, 9))
            .expect("the asker's network");
        assert_eq!(
            directory.named(network, &name("web").expect("a name")),
            Some(&[Ipv4Addr::new(10, 64, 0, 9), Ipv4Addr::new(10, 64, 0, 5)][..]),
            "made first first, not by id nor by address"
        );
    }

    #[test]
    fn a_name_matches_whatever_its_case_and_with_or_without_the_last_dot() {
        let a = |last| Ipv4Addr::new(10, 64, 0, last);
        for asked in [
            "api.internal",
            "API.INTERNAL.",
            "Api.Internal",
            "api.internal.",
        ] {
            assert_eq!(looked_up(ASKER, asked), Some(vec![a(2)]), "{asked}");
        }
        assert_eq!(looked_up(a(5), "ONLY.b"), Some(vec![a(5)]));
        assert_eq!(looked_up(ASKER, "api"), None);
        assert_eq!(looked_up(ASKER, "internal"), None);
    }

    #[test]
    fn our_name_is_answered_with_its_addresses_for_a_few_seconds() {
        let reply = answered(respond(
            &directory(),
            Scope::Cluster,
            ASKER,
            &question("DB.", RecordType::A),
            Transport::Udp,
        ));
        assert_eq!(reply.metadata.id, 4242);
        assert_eq!(reply.metadata.message_type, MessageType::Response);
        assert_eq!(reply.metadata.response_code, ResponseCode::NoError);
        assert!(reply.metadata.recursion_desired);
        assert_eq!(addresses(&reply), vec!["10.64.0.2", "10.64.0.3"]);
        assert!(reply.answers.iter().all(|record| record.ttl == TTL));
        assert_eq!(reply.queries.len(), 1);
    }

    #[test]
    fn another_kind_for_our_name_has_no_records_and_the_name_still_exists() {
        for kind in [RecordType::AAAA, RecordType::MX, RecordType::TXT] {
            let reply = answered(respond(
                &directory(),
                Scope::Cluster,
                ASKER,
                &question("db.", kind),
                Transport::Udp,
            ));
            assert_eq!(
                reply.metadata.response_code,
                ResponseCode::NoError,
                "{kind}"
            );
            assert!(reply.answers.is_empty(), "{kind}");
        }
    }

    #[test]
    fn another_name_or_a_name_of_another_network_is_forwarded() {
        for asked in ["example.com.", "only.b.", "db.example.com."] {
            assert_eq!(
                respond(
                    &directory(),
                    Scope::Cluster,
                    ASKER,
                    &question(asked, RecordType::A),
                    Transport::Udp
                ),
                forwarded(&name_servers()),
                "{asked}"
            );
        }
    }

    #[test]
    fn whoever_is_no_machine_is_refused_and_a_broken_question_is_a_format_error() {
        let stranger = answered(respond(
            &directory(),
            Scope::Cluster,
            Ipv4Addr::new(192, 0, 2, 1),
            &question("db.", RecordType::A),
            Transport::Udp,
        ));
        assert_eq!(stranger.metadata.response_code, ResponseCode::Refused);
        let mut broken = question("db.", RecordType::A);
        broken.truncate(broken.len() - 3);
        let broken = answered(respond(
            &directory(),
            Scope::Cluster,
            ASKER,
            &broken,
            Transport::Udp,
        ));
        assert_eq!(broken.metadata.response_code, ResponseCode::FormErr);
        assert_eq!(broken.metadata.id, 4242);
        assert_eq!(
            respond(
                &directory(),
                Scope::Cluster,
                ASKER,
                &[1, 2, 3],
                Transport::Udp
            ),
            Reply::Silence
        );
        assert_eq!(
            respond(&directory(), Scope::Cluster, ASKER, &[], Transport::Udp),
            Reply::Silence
        );
        let mut answer = Message::response(7, OpCode::Query);
        answer.add_query(Query::query(
            Name::from_ascii("db.").unwrap(),
            RecordType::A,
        ));
        assert_eq!(
            respond(
                &directory(),
                Scope::Cluster,
                ASKER,
                &answer.to_vec().unwrap(),
                Transport::Udp
            ),
            Reply::Silence
        );
    }

    #[test]
    fn many_addresses_over_plain_udp_are_cut_and_whole_over_tcp() {
        let machines = (2..=60)
            .map(|last| {
                machine(
                    &format!("mch_{last}"),
                    model::Phase::Running,
                    "net_a",
                    &format!("10.64.1.{last}"),
                    &["many"],
                )
            })
            .collect::<Vec<_>>();
        let directory = Directory::new(
            &crate::machines_held::with(
                cluster::State {
                    ..Default::default()
                },
                machines,
            ),
            "worker-0",
        );
        let asker = Ipv4Addr::new(10, 64, 1, 2);
        let cut = answered(respond(
            &directory,
            Scope::Cluster,
            asker,
            &question("many.", RecordType::A),
            Transport::Udp,
        ));
        assert!(cut.metadata.truncation);
        let whole = answered(respond(
            &directory,
            Scope::Cluster,
            asker,
            &question("many.", RecordType::A),
            Transport::Tcp,
        ));
        assert!(!whole.metadata.truncation);
        assert_eq!(whole.answers.len(), 59);
    }

    fn upstream_answer(question: &[u8]) -> Vec<u8> {
        let asked = Message::from_vec(question).unwrap();
        let mut answer = Message::response(asked.metadata.id, OpCode::Query);
        answer.metadata.recursion_desired = asked.metadata.recursion_desired;
        answer.metadata.recursion_available = true;
        answer.metadata.truncation = true;
        answer.metadata.response_code = ResponseCode::NXDomain;
        answer.add_queries(asked.queries.iter().cloned());
        answer.to_vec().unwrap()
    }

    /// An answer to `asked` that says `code`.
    fn said(asked: &[u8], code: ResponseCode) -> Vec<u8> {
        let asked = Message::from_vec(asked).unwrap();
        let mut answer = Message::new(
            asked.metadata.id,
            MessageType::Response,
            asked.metadata.op_code,
        );
        answer.metadata.response_code = code;
        answer.add_queries(asked.queries.iter().cloned());
        answer.to_vec().unwrap()
    }

    /// A name server on loopback that says `code` to every question, over
    /// `transport`.
    async fn saying(
        code: ResponseCode,
        transport: Transport,
    ) -> (SocketAddr, tokio::task::JoinHandle<()>) {
        match transport {
            Transport::Udp => {
                let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
                let at = socket.local_addr().unwrap();
                let serving = tokio::spawn(async move {
                    let mut buffer = vec![0; LARGEST];
                    loop {
                        let (length, from) = socket.recv_from(&mut buffer).await.unwrap();
                        socket
                            .send_to(&said(&buffer[..length], code), from)
                            .await
                            .unwrap();
                    }
                });
                (at, serving)
            }
            Transport::Tcp => {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let at = listener.local_addr().unwrap();
                let serving = tokio::spawn(async move {
                    loop {
                        let (mut stream, _) = listener.accept().await.unwrap();
                        let length = stream.read_u16().await.unwrap();
                        let mut asked = vec![0; usize::from(length)];
                        stream.read_exact(&mut asked).await.unwrap();
                        let answer = said(&asked, code);
                        stream
                            .write_all(&u16::try_from(answer.len()).unwrap().to_be_bytes())
                            .await
                            .unwrap();
                        stream.write_all(&answer).await.unwrap();
                    }
                });
                (at, serving)
            }
        }
    }

    /// A name server on loopback that says SERVFAIL to every question over
    /// UDP, `after` it was asked.
    async fn failing_late(after: Duration) -> (SocketAddr, tokio::task::JoinHandle<()>) {
        let socket = std::sync::Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let at = socket.local_addr().unwrap();
        let serving = tokio::spawn(async move {
            let mut buffer = vec![0; LARGEST];
            loop {
                let (length, from) = socket.recv_from(&mut buffer).await.unwrap();
                let answer = said(&buffer[..length], ResponseCode::ServFail);
                let socket = std::sync::Arc::clone(&socket);
                tokio::spawn(async move {
                    tokio::time::sleep(after).await;
                    let _ = socket.send_to(&answer, from).await;
                });
            }
        });
        (at, serving)
    }

    /// The whole search ends within its time, however slowly each name
    /// server says it cannot answer: the machine hears the first's word
    /// before its own client gives up, and its place is freed.
    #[tokio::test]
    async fn the_whole_search_ends_within_its_time_however_slow_each_server_is() {
        let mut servers = Vec::new();
        let mut serving = Vec::new();
        for _ in 0..3 {
            let (at, serves) = failing_late(Duration::from_millis(1500)).await;
            servers.push(at);
            serving.push(serves);
        }
        let began = std::time::Instant::now();
        let reply = forward(
            &question("example.com.", RecordType::A),
            &servers,
            Transport::Udp,
        )
        .await
        .unwrap();
        let took = began.elapsed();
        for serves in serving {
            serves.abort();
        }
        assert!(
            took < SEARCH + Duration::from_millis(300),
            "three answers of 1.5 s each, cut at the search's {SEARCH:?}: {took:?}"
        );
        assert_eq!(
            Message::from_vec(&reply).unwrap().metadata.response_code,
            ResponseCode::ServFail,
            "the first's word, kept"
        );
    }

    /// What `forward` passes back from name servers saying `codes` in turn.
    async fn passed_back(codes: &[ResponseCode], transport: Transport) -> ResponseCode {
        let mut servers = Vec::new();
        let mut serving = Vec::new();
        for code in codes {
            let (at, serves) = saying(*code, transport).await;
            servers.push(at);
            serving.push(serves);
        }
        let reply = forward(
            &question("example.com.", RecordType::A),
            &servers,
            transport,
        )
        .await
        .unwrap();
        for serves in serving {
            serves.abort();
        }
        Message::from_vec(&reply).unwrap().metadata.response_code
    }

    /// A name server that says it cannot answer the question (a server
    /// failure, a refusal, not implemented) is passed over for the next;
    /// that there is no such name is an answer and ends the search; when
    /// none answers it, the machine hears what the first of them said. Over
    /// UDP and over TCP alike.
    #[tokio::test]
    async fn a_name_server_that_cannot_answer_is_passed_over_for_the_next() {
        use ResponseCode::{NXDomain, NoError, NotImp, Refused, ServFail};
        for transport in [Transport::Udp, Transport::Tcp] {
            for cannot in [ServFail, Refused, NotImp] {
                assert_eq!(
                    passed_back(&[cannot, NoError], transport).await,
                    NoError,
                    "{cannot:?} first, over {transport:?}"
                );
            }
            assert_eq!(
                passed_back(&[ServFail, NXDomain], transport).await,
                NXDomain,
                "no such name is an answer, over {transport:?}"
            );
            assert_eq!(
                passed_back(&[NXDomain, NoError], transport).await,
                NXDomain,
                "no such name first ends it, over {transport:?}"
            );
            assert_eq!(
                passed_back(&[Refused, ServFail, NotImp], transport).await,
                Refused,
                "none answers: the first's word, as it was said, over {transport:?}"
            );
        }
    }

    async fn fake_upstream() -> (SocketAddr, tokio::task::JoinHandle<()>) {
        fake_upstream_at("127.0.0.1:0").await
    }

    async fn fake_upstream_at(at: &str) -> (SocketAddr, tokio::task::JoinHandle<()>) {
        let socket = UdpSocket::bind(at).await.unwrap();
        let at = socket.local_addr().unwrap();
        let serving = tokio::spawn(async move {
            let mut buffer = vec![0; LARGEST];
            loop {
                let (length, from) = socket.recv_from(&mut buffer).await.unwrap();
                let mut stranger = upstream_answer(&buffer[..length]);
                stranger[0] ^= 0xff;
                socket.send_to(&stranger, from).await.unwrap();
                socket
                    .send_to(&upstream_answer(&buffer[..length]), from)
                    .await
                    .unwrap();
            }
        });
        (at, serving)
    }

    async fn closed_port() -> SocketAddr {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        socket.local_addr().unwrap()
    }

    #[tokio::test]
    async fn another_name_is_asked_upstream_and_its_answer_passed_back_as_it_is() {
        let (upstream, serving) = fake_upstream().await;
        let closed = closed_port().await;
        let question = question("example.com.", RecordType::A);
        let reply = forward(&question, &[closed, upstream], Transport::Udp)
            .await
            .unwrap();
        assert_eq!(reply, upstream_answer(&question));
        let reply = Message::from_vec(&reply).unwrap();
        assert_eq!(reply.metadata.id, 4242);
        assert!(reply.metadata.truncation);
        assert_eq!(reply.metadata.response_code, ResponseCode::NXDomain);
        serving.abort();
    }

    #[tokio::test]
    async fn a_name_server_at_an_ipv6_address_is_asked_over_udp() {
        let (upstream, serving) = fake_upstream_at("[::1]:0").await;
        let question = question("example.com.", RecordType::A);
        let reply = forward(&question, &[upstream], Transport::Udp)
            .await
            .unwrap();
        assert_eq!(
            reply,
            upstream_answer(&question),
            "its answer is passed back, not a failure"
        );
        serving.abort();
    }

    #[tokio::test]
    async fn when_no_name_server_answers_the_machine_hears_of_a_failure() {
        let closed = closed_port().await;
        let reply = forward(
            &question("example.com.", RecordType::A),
            &[closed],
            Transport::Udp,
        )
        .await
        .unwrap();
        let reply = Message::from_vec(&reply).unwrap();
        assert_eq!(reply.metadata.id, 4242);
        assert_eq!(reply.metadata.response_code, ResponseCode::ServFail);
    }

    /// The names listen again at once where a worker before this one closed
    /// a connection over TCP: the closed connection's TIME_WAIT on the port
    /// does not keep the listener off it for its minute.
    #[tokio::test]
    async fn the_names_listen_again_at_once_where_a_connection_was_closed_before() {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = free.local_addr().unwrap();
        drop(free);
        let (udp, tcp) = bound(at, None).expect("bound the first time");
        let mut asker = tokio::net::TcpStream::connect(at).await.unwrap();
        let (served, _) = tcp.accept().await.unwrap();
        // The names close first, as a server does: the TIME_WAIT is theirs.
        drop(served);
        let mut rest = Vec::new();
        let _ = asker.read_to_end(&mut rest).await;
        drop(asker);
        drop((udp, tcp));
        bound(at, None).expect("bound again at once");
    }

    /// The names still cannot take a port another socket listens on.
    #[tokio::test]
    async fn the_names_do_not_take_a_port_another_listens_on() {
        let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = other.local_addr().unwrap();
        let refused = bound(at, None).err().map(|error| error.kind());
        assert_eq!(refused, Some(io::ErrorKind::AddrInUse));
    }

    #[tokio::test]
    async fn over_tcp_another_name_is_asked_upstream_over_tcp() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let serving = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let length = stream.read_u16().await.unwrap();
            let mut asked = vec![0; usize::from(length)];
            stream.read_exact(&mut asked).await.unwrap();
            let answer = upstream_answer(&asked);
            stream
                .write_all(&u16::try_from(answer.len()).unwrap().to_be_bytes())
                .await
                .unwrap();
            stream.write_all(&answer).await.unwrap();
        });
        let question = question("example.com.", RecordType::A);
        let reply = forward(&question, &[at], Transport::Tcp).await.unwrap();
        assert_eq!(reply, upstream_answer(&question));
        serving.await.unwrap();
    }

    #[tokio::test]
    async fn a_machine_asking_over_udp_hears_our_names_and_the_world_s() {
        let (upstream, serving) = fake_upstream().await;
        let directory = Directory::new(
            &crate::machines_held::with(
                cluster::State {
                    ..Default::default()
                },
                vec![
                    machine(
                        "mch_a",
                        model::Phase::Running,
                        "net_a",
                        "10.64.0.2",
                        &["db"],
                    ),
                    machine("mch_e", model::Phase::Running, "net_a", "127.0.0.1", &[]),
                ],
            ),
            "worker-0",
        )
        .with_name_servers(&[upstream]);
        let (_keep, current) = watch::channel(Arc::new(directory));
        let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let at = socket.local_addr().unwrap();
        let stop = CancellationToken::new();
        let answering = tokio::spawn(datagrams(
            Scope::Cluster,
            socket,
            current,
            Held::new("questions", FORWARDED, usize::MAX),
            stop.clone(),
        ));
        let machine = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let mut buffer = vec![0; LARGEST];
        machine
            .send_to(&question("db.", RecordType::A), at)
            .await
            .unwrap();
        let length = machine.recv(&mut buffer).await.unwrap();
        let ours = Message::from_vec(&buffer[..length]).unwrap();
        assert_eq!(addresses(&ours), vec!["10.64.0.2"]);
        let elsewhere = question("example.com.", RecordType::A);
        machine.send_to(&elsewhere, at).await.unwrap();
        let length = machine.recv(&mut buffer).await.unwrap();
        assert_eq!(buffer[..length], upstream_answer(&elsewhere));
        stop.cancel();
        answering.await.unwrap();
        serving.abort();
    }

    fn egress_of(mut placed: cluster::Placed, egress: model::egress::Egress) -> cluster::Placed {
        for device in placed
            .shape
            .iter_mut()
            .flat_map(|shape| shape.devices.iter_mut())
        {
            if let Some(model::device::Kind::Net(net)) = &mut device.kind {
                net.egress = Some(model::Egress {
                    egress: Some(egress.clone()),
                });
            }
        }
        placed
    }

    fn nothing_out() -> model::egress::Egress {
        model::egress::Egress::Everything(false)
    }

    fn some_rules() -> model::egress::Egress {
        model::egress::Egress::Rules(model::Rules {
            rules: vec![model::Rule {
                action: model::rule::Action::Deny.into(),
                to: "10.0.0.0/8".into(),
                protocol: None,
                ports: Vec::new(),
            }],
        })
    }

    /// The directory of a worker where the asker's net has `egress`, beside
    /// a net of its network named db.
    fn asking_with(egress: Option<model::egress::Egress>) -> Directory {
        let asker = machine("mch_e", model::Phase::Running, "net_a", "10.64.0.6", &[]);
        Directory::new(
            &crate::machines_held::with(
                cluster::State {
                    ..Default::default()
                },
                vec![
                    machine(
                        "mch_a",
                        model::Phase::Running,
                        "net_a",
                        "10.64.0.2",
                        &["db"],
                    ),
                    match egress {
                        Some(egress) => egress_of(asker, egress),
                        None => asker,
                    },
                ],
            ),
            "worker-0",
        )
        .with_name_servers(&name_servers())
    }

    #[test]
    fn a_net_that_lets_nothing_out_hears_of_no_outside_name_over_udp_and_tcp_and_still_of_its_own()
    {
        let directory = asking_with(Some(nothing_out()));
        for transport in [Transport::Udp, Transport::Tcp] {
            for (asked, kind) in [
                ("example.com.", RecordType::A),
                ("example.com.", RecordType::TXT),
                ("only.b.", RecordType::A),
                ("db.example.com.", RecordType::AAAA),
            ] {
                let reply = answered(respond(
                    &directory,
                    Scope::Cluster,
                    ASKER,
                    &question(asked, kind),
                    transport,
                ));
                assert_eq!(
                    reply.metadata.response_code,
                    ResponseCode::NXDomain,
                    "{asked} {kind:?} over {transport:?}"
                );
                assert_eq!(reply.metadata.id, 4242);
                assert!(reply.answers.is_empty(), "{asked}");
                assert_eq!(reply.queries.len(), 1);
            }
            let ours = answered(respond(
                &directory,
                Scope::Cluster,
                ASKER,
                &question("db.", RecordType::A),
                transport,
            ));
            assert_eq!(ours.metadata.response_code, ResponseCode::NoError);
            assert_eq!(addresses(&ours), vec!["10.64.0.2"]);
        }
    }

    type Said<'a> = (
        model::rule::Action,
        &'a str,
        Option<model::rule::Protocol>,
        &'a [u32],
    );

    fn rules(rules: &[Said<'_>]) -> model::egress::Egress {
        model::egress::Egress::Rules(model::Rules {
            rules: rules
                .iter()
                .map(|(action, to, protocol, ports)| model::Rule {
                    action: (*action).into(),
                    to: (*to).into(),
                    protocol: protocol.map(Into::into),
                    ports: ports
                        .iter()
                        .map(|port| model::PortOrRange {
                            port_or_range: Some(model::port_or_range::PortOrRange::Port(*port)),
                        })
                        .collect(),
                })
                .collect(),
        })
    }

    /// Rules that let the machine reach no name server on the DNS port, alone
    /// or at the end of an allowlist, are as nothing out for the names: no
    /// outside name is asked for it, over UDP or TCP, and its own network's
    /// names are still answered.
    #[test]
    fn rules_that_reach_no_name_server_hear_of_no_outside_name_and_still_of_their_own() {
        use model::rule::Action::{Allow, Deny};
        use model::rule::Protocol::Tcp;
        for egress in [
            rules(&[(Deny, "0.0.0.0/0", None, &[])]),
            rules(&[
                (Allow, "203.0.113.0/24", Some(Tcp), &[443]),
                (Deny, "0.0.0.0/0", None, &[]),
            ]),
        ] {
            let directory = asking_with(Some(egress.clone()));
            for transport in [Transport::Udp, Transport::Tcp] {
                let outside = answered(respond(
                    &directory,
                    Scope::Cluster,
                    ASKER,
                    &question("example.com.", RecordType::A),
                    transport,
                ));
                assert_eq!(
                    outside.metadata.response_code,
                    ResponseCode::NXDomain,
                    "{egress:?} over {transport:?}"
                );
                let ours = answered(respond(
                    &directory,
                    Scope::Cluster,
                    ASKER,
                    &question("db.", RecordType::A),
                    transport,
                ));
                assert_eq!(addresses(&ours), vec!["10.64.0.2"]);
            }
        }
    }

    /// An allowlist naming a name server: its outside names are asked of the
    /// servers it may reach, over the transport it may reach them by, and of
    /// no other; by a transport it reaches none by, it hears of none.
    #[test]
    fn an_allowlist_naming_a_name_server_is_asked_of_that_one_and_by_its_transport_alone() {
        use model::rule::Action::{Allow, Deny};
        use model::rule::Protocol::Udp;
        let directory = asking_with(Some(rules(&[
            (Allow, "1.1.1.1/32", Some(Udp), &[53]),
            (Deny, "0.0.0.0/0", None, &[]),
        ])));
        let asked = || question("example.com.", RecordType::A);
        assert_eq!(
            respond(&directory, Scope::Cluster, ASKER, &asked(), Transport::Udp),
            forwarded(&[SocketAddr::from((Ipv4Addr::new(1, 1, 1, 1), PORT))])
        );
        let over_tcp = answered(respond(
            &directory,
            Scope::Cluster,
            ASKER,
            &asked(),
            Transport::Tcp,
        ));
        assert_eq!(
            over_tcp.metadata.response_code,
            ResponseCode::Refused,
            "by TCP it reaches none, by UDP it does: the name may be there"
        );
        assert_eq!(
            over_tcp.queries,
            Message::from_vec(&asked()).unwrap().queries
        );
    }

    /// A net that reaches name servers by TCP alone: a question over UDP is
    /// refused, and the same over TCP is asked of them. A net that reaches
    /// none by either transport still hears there is no such name.
    #[test]
    fn a_question_by_a_transport_the_rules_do_not_let_out_is_refused_where_the_other_reaches() {
        use model::rule::Action::{Allow, Deny};
        use model::rule::Protocol::Tcp;
        let directory = asking_with(Some(rules(&[
            (Allow, "0.0.0.0/0", Some(Tcp), &[53]),
            (Deny, "0.0.0.0/0", None, &[]),
        ])));
        let asked = || question("example.com.", RecordType::A);
        let over_udp = answered(respond(
            &directory,
            Scope::Cluster,
            ASKER,
            &asked(),
            Transport::Udp,
        ));
        assert_eq!(over_udp.metadata.response_code, ResponseCode::Refused);
        assert!(over_udp.metadata.recursion_available);
        assert_eq!(
            respond(&directory, Scope::Cluster, ASKER, &asked(), Transport::Tcp),
            forwarded(&name_servers())
        );
        let names_by_tcp_elsewhere = asking_with(Some(rules(&[
            (Allow, "192.0.2.53/32", Some(Tcp), &[53]),
            (Deny, "0.0.0.0/0", None, &[]),
        ])));
        for transport in [Transport::Udp, Transport::Tcp] {
            let reply = answered(respond(
                &names_by_tcp_elsewhere,
                Scope::Cluster,
                ASKER,
                &asked(),
                transport,
            ));
            assert_eq!(
                reply.metadata.response_code,
                ResponseCode::NXDomain,
                "{transport:?}: no name server reached by either"
            );
        }
    }

    /// A net whose egress says nothing (as an older build stored one) lets
    /// nothing out at its tap, and so hears of no outside name either.
    #[test]
    fn a_net_whose_egress_says_nothing_hears_of_no_outside_name() {
        let mut asker = machine("mch_e", model::Phase::Running, "net_a", "10.64.0.6", &[]);
        if let Some(model::device::Kind::Net(net)) = asker
            .shape
            .as_mut()
            .and_then(|shape| shape.devices.first_mut())
            .and_then(|device| device.kind.as_mut())
        {
            net.egress = None;
        }
        let directory = Directory::new(
            &crate::machines_held::with(cluster::State::default(), vec![asker]),
            "worker-0",
        )
        .with_name_servers(&name_servers());
        let reply = answered(respond(
            &directory,
            Scope::Cluster,
            ASKER,
            &question("example.com.", RecordType::A),
            Transport::Udp,
        ));
        assert_eq!(reply.metadata.response_code, ResponseCode::NXDomain);
    }

    /// Rules can name no IPv6 address: a name server at one is asked only for
    /// a net that lets everything out.
    #[test]
    fn a_name_server_at_an_ipv6_address_is_asked_only_for_a_net_that_lets_everything_out() {
        use model::rule::Action::Deny;
        let v4 = SocketAddr::from((Ipv4Addr::new(1, 1, 1, 1), PORT));
        let v6 = SocketAddr::from((
            std::net::Ipv6Addr::new(0x2606, 0x4700, 0, 0, 0, 0, 0, 0x1111),
            PORT,
        ));
        for (egress, asked) in [
            (model::egress::Egress::Everything(true), vec![v4, v6]),
            (rules(&[(Deny, "10.0.0.0/8", None, &[])]), vec![v4]),
        ] {
            let asker = egress_of(
                machine("mch_e", model::Phase::Running, "net_a", "10.64.0.6", &[]),
                egress,
            );
            let directory = Directory::new(
                &crate::machines_held::with(cluster::State::default(), vec![asker]),
                "worker-0",
            )
            .with_name_servers(&[v4, v6]);
            assert_eq!(
                respond(
                    &directory,
                    Scope::Cluster,
                    ASKER,
                    &question("example.com.", RecordType::AAAA),
                    Transport::Udp,
                ),
                forwarded(&asked)
            );
        }
    }

    /// A net of a connected network is judged by its own rules at its own
    /// device: rules that reach no name server hear of no outside name, and
    /// still of their own network's names.
    #[test]
    fn a_connected_net_whose_rules_reach_no_name_server_hears_of_its_own_names_alone() {
        use model::rule::Action::Deny;
        let mut connected = machine("mch_con", model::Phase::Running, "net_c", "10.9.0.7", &[]);
        let mut neighbour = machine(
            "mch_nb",
            model::Phase::Running,
            "net_c",
            "10.9.0.8",
            &["peer"],
        );
        for placed in [&mut connected, &mut neighbour] {
            if let Some(model::device::Kind::Net(net)) = placed
                .shape
                .as_mut()
                .and_then(|shape| shape.devices.first_mut())
                .and_then(|device| device.kind.as_mut())
            {
                net.scope = Some(10042);
            }
        }
        let connected = egress_of(connected, rules(&[(Deny, "0.0.0.0/0", None, &[])]));
        let directory = Directory::new(
            &crate::machines_held::with(cluster::State::default(), vec![connected, neighbour]),
            "worker-0",
        )
        .with_name_servers(&name_servers());
        let scope = Scope::Evpn(Vni::new(10042).expect("a number"));
        let shared = Ipv4Addr::new(10, 9, 0, 7);
        for transport in [Transport::Udp, Transport::Tcp] {
            let outside = answered(respond(
                &directory,
                scope,
                shared,
                &question("example.com.", RecordType::A),
                transport,
            ));
            assert_eq!(outside.metadata.response_code, ResponseCode::NXDomain);
            let own = answered(respond(
                &directory,
                scope,
                shared,
                &question("peer.", RecordType::A),
                transport,
            ));
            assert_eq!(addresses(&own), vec!["10.9.0.8"]);
        }
    }

    #[test]
    fn a_net_that_lets_everything_or_some_rules_out_is_answered_as_before() {
        for egress in [
            Some(model::egress::Egress::Everything(true)),
            Some(some_rules()),
        ] {
            let directory = asking_with(egress.clone());
            for transport in [Transport::Udp, Transport::Tcp] {
                assert_eq!(
                    respond(
                        &directory,
                        Scope::Cluster,
                        ASKER,
                        &question("example.com.", RecordType::A),
                        transport
                    ),
                    forwarded(&name_servers()),
                    "{egress:?} over {transport:?}"
                );
                assert_eq!(
                    addresses(&answered(respond(
                        &directory,
                        Scope::Cluster,
                        ASKER,
                        &question("db.", RecordType::A),
                        transport,
                    ))),
                    vec!["10.64.0.2"]
                );
            }
        }
    }

    #[tokio::test]
    async fn a_change_of_egress_is_followed_by_the_next_question() {
        let (upstream, serving) = fake_upstream().await;
        let served = |egress: Option<model::egress::Egress>| {
            let asker = machine("mch_e", model::Phase::Running, "net_a", "127.0.0.1", &[]);
            Arc::new(
                Directory::new(
                    &crate::machines_held::with(
                        cluster::State {
                            ..Default::default()
                        },
                        vec![match egress {
                            Some(egress) => egress_of(asker, egress),
                            None => asker,
                        }],
                    ),
                    "worker-0",
                )
                .with_name_servers(&[upstream]),
            )
        };
        let (change, current) = watch::channel(served(None));
        let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let at = socket.local_addr().unwrap();
        let stop = CancellationToken::new();
        let answering = tokio::spawn(datagrams(
            Scope::Cluster,
            socket,
            current,
            Held::new("questions", FORWARDED, usize::MAX),
            stop.clone(),
        ));
        let machine = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let mut buffer = vec![0; LARGEST];
        let elsewhere = question("example.com.", RecordType::A);
        machine.send_to(&elsewhere, at).await.unwrap();
        let length = machine.recv(&mut buffer).await.unwrap();
        assert_eq!(buffer[..length], upstream_answer(&elsewhere));
        change.send_replace(served(Some(nothing_out())));
        machine.send_to(&elsewhere, at).await.unwrap();
        let length = machine.recv(&mut buffer).await.unwrap();
        assert_ne!(
            buffer[..length],
            upstream_answer(&elsewhere),
            "answered by the worker itself, never asked upstream"
        );
        let refused = Message::from_vec(&buffer[..length]).unwrap();
        assert_eq!(refused.metadata.response_code, ResponseCode::NXDomain);
        assert!(!refused.metadata.truncation);
        change.send_replace(served(Some(some_rules())));
        machine.send_to(&elsewhere, at).await.unwrap();
        let length = machine.recv(&mut buffer).await.unwrap();
        assert_eq!(buffer[..length], upstream_answer(&elsewhere));
        stop.cancel();
        answering.await.unwrap();
        serving.abort();
    }

    /// The resolver at two loopback ports, as a worker serves it, for these
    /// tests: its UDP and TCP addresses, what stops it, and what keeps its
    /// directory.
    async fn served(
        directory: Directory,
        upstream: Vec<SocketAddr>,
    ) -> (
        SocketAddr,
        SocketAddr,
        CancellationToken,
        watch::Sender<Arc<Directory>>,
    ) {
        let (udp, tcp, stop, keep, _) = served_with_bounds(directory, upstream).await;
        (udp, tcp, stop, keep)
    }

    /// The same, and the bounds it keeps.
    async fn served_with_bounds(
        directory: Directory,
        upstream: Vec<SocketAddr>,
    ) -> (
        SocketAddr,
        SocketAddr,
        CancellationToken,
        watch::Sender<Arc<Directory>>,
        Bounds,
    ) {
        served_within(directory, upstream, Bounds::within(usize::MAX, usize::MAX)).await
    }

    /// The same within `bounds`.
    async fn served_within(
        directory: Directory,
        upstream: Vec<SocketAddr>,
        bounds: Bounds,
    ) -> (
        SocketAddr,
        SocketAddr,
        CancellationToken,
        watch::Sender<Arc<Directory>>,
        Bounds,
    ) {
        let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = (udp.local_addr().unwrap(), tcp.local_addr().unwrap());
        let (keep, current) = watch::channel(Arc::new(directory.with_name_servers(&upstream)));
        let stop = CancellationToken::new();
        tokio::spawn(answer(
            Scope::Cluster,
            udp,
            tcp,
            current,
            bounds.clone(),
            stop.clone(),
        ));
        (at.0, at.1, stop, keep, bounds)
    }

    /// A holder and a bystander of another network: X at 127.0.0.2 on net_a,
    /// Y at 127.0.0.3 on net_b, known as db.tenantb.
    const HOLDER: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 2);
    const BYSTANDER: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 3);

    fn holder_and_bystander() -> Directory {
        Directory::new(
            &crate::machines_held::with(
                cluster::State::default(),
                vec![
                    machine("mch_x", model::Phase::Running, "net_a", "127.0.0.2", &[]),
                    machine(
                        "mch_y",
                        model::Phase::Running,
                        "net_b",
                        "127.0.0.3",
                        &["db.tenantb"],
                    ),
                ],
            ),
            "worker-0",
        )
    }

    /// A TCP connection to `at` from `from`.
    async fn connected(from: Ipv4Addr, at: SocketAddr) -> TcpStream {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind(SocketAddr::from((from, 0))).unwrap();
        socket.connect(at).await.unwrap()
    }

    /// The answer to `asked` over `stream`, or nothing within two seconds:
    /// the connection closed, cut or silent.
    async fn asked_over(stream: &mut TcpStream, asked: &str) -> Option<Message> {
        let question = question(asked, RecordType::A);
        let mut framed = u16::try_from(question.len())
            .unwrap()
            .to_be_bytes()
            .to_vec();
        framed.extend_from_slice(&question);
        let answer = async {
            stream.write_all(&framed).await.ok()?;
            let length = stream.read_u16().await.ok()?;
            let mut answer = vec![0; usize::from(length)];
            stream.read_exact(&mut answer).await.ok()?;
            Message::from_vec(&answer).ok()
        };
        tokio::time::timeout(Duration::from_secs(2), answer)
            .await
            .ok()
            .flatten()
    }

    /// The most TCP connections the resolver held open for all its askers
    /// together before each machine had a bound of its own.
    const SHARED_BEFORE: usize = 256;

    #[tokio::test]
    async fn one_machine_s_idle_connections_take_nothing_from_another_machine_s_questions_by_tcp() {
        let (_, tcp, stop, _keep) = served(holder_and_bystander(), Vec::new()).await;
        let mut held = Vec::new();
        for _ in 0..SHARED_BEFORE {
            held.push(connected(HOLDER, tcp).await);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        for round in 0..3 {
            let mut stream = connected(BYSTANDER, tcp).await;
            let reply = asked_over(&mut stream, "db.tenantb.").await;
            let reply = reply.unwrap_or_else(|| {
                panic!("round {round}: the bystander's question by TCP is unanswered")
            });
            assert_eq!(addresses(&reply), vec!["127.0.0.3"], "round {round}");
        }
        drop(held);
        stop.cancel();
    }

    /// A name server that answers only questions for fast.example. and
    /// keeps every other waiting for good.
    async fn slow_upstream() -> (SocketAddr, tokio::task::JoinHandle<()>) {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let at = socket.local_addr().unwrap();
        let serving = tokio::spawn(async move {
            let mut buffer = vec![0; LARGEST];
            loop {
                let (length, from) = socket.recv_from(&mut buffer).await.unwrap();
                let asked = Message::from_vec(&buffer[..length]).unwrap();
                if asked.queries.first().map(|query| query.name().to_ascii())
                    == Some(String::from("fast.example."))
                {
                    socket
                        .send_to(&upstream_answer(&buffer[..length]), from)
                        .await
                        .unwrap();
                }
            }
        });
        (at, serving)
    }

    #[tokio::test]
    async fn one_machine_s_questions_waiting_upstream_take_nothing_from_another_machine_s_by_udp() {
        let (upstream, serving) = slow_upstream().await;
        let (udp, _, stop, _keep) = served(holder_and_bystander(), vec![upstream]).await;
        let holder = UdpSocket::bind(SocketAddr::from((HOLDER, 0)))
            .await
            .unwrap();
        for n in 0..SHARED_BEFORE {
            let mut asked = question(&format!("slow{n}.example."), RecordType::A);
            asked[..2].copy_from_slice(&u16::try_from(n).unwrap().to_be_bytes());
            holder.send_to(&asked, udp).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        let bystander = UdpSocket::bind(SocketAddr::from((BYSTANDER, 0)))
            .await
            .unwrap();
        let asked = question("fast.example.", RecordType::A);
        bystander.send_to(&asked, udp).await.unwrap();
        let mut buffer = vec![0; LARGEST];
        let answer =
            tokio::time::timeout(Duration::from_secs(1), bystander.recv(&mut buffer)).await;
        let length = answer
            .expect("the bystander's question by UDP is answered while the holder's wait upstream")
            .unwrap();
        assert_eq!(buffer[..length], upstream_answer(&asked));
        stop.cancel();
        serving.abort();
    }

    /// Whether the resolver closed `stream` within two seconds, asking nothing.
    async fn closed(stream: &mut TcpStream) -> bool {
        let mut byte = [0];
        matches!(
            tokio::time::timeout(Duration::from_secs(2), stream.read(&mut byte)).await,
            Ok(Ok(0) | Err(_))
        )
    }

    /// A machine of two nets in the cluster's scope, at 127.0.0.2 and
    /// 127.0.0.4, and the bystander.
    fn holder_of_two_nets_and_bystander() -> Directory {
        let mut holder = machine("mch_x", model::Phase::Running, "net_a", "127.0.0.2", &[]);
        let mut second = machine("mch_x", model::Phase::Running, "net_c", "127.0.0.4", &[]);
        if let (Some(shape), Some(other)) = (holder.shape.as_mut(), second.shape.take()) {
            shape.devices.extend(other.devices);
        }
        Directory::new(
            &crate::machines_held::with(
                cluster::State::default(),
                vec![
                    holder,
                    machine(
                        "mch_y",
                        model::Phase::Running,
                        "net_b",
                        "127.0.0.3",
                        &["db.tenantb"],
                    ),
                ],
            ),
            "worker-0",
        )
    }

    #[tokio::test]
    async fn a_machine_holds_its_most_connections_by_all_its_nets_and_gets_them_back_as_they_close()
    {
        const SECOND_NET: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 4);
        let (_, tcp, stop, _keep, bounds) =
            served_with_bounds(holder_of_two_nets_and_bystander(), Vec::new()).await;
        let mut held = Vec::new();
        for n in 0..CONVERSATIONS {
            let from = if n % 2 == 0 { HOLDER } else { SECOND_NET };
            held.push(connected(from, tcp).await);
        }
        let holder = Asker::Machine(Arc::from("mch_x"));
        for _ in 0..50 {
            if bounds.conversations.of(&holder) == CONVERSATIONS {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(bounds.conversations.of(&holder), CONVERSATIONS);
        for from in [HOLDER, SECOND_NET] {
            let mut more = connected(from, tcp).await;
            assert!(closed(&mut more).await, "one more from {from} is closed");
        }
        let reply = asked_over(&mut held[0], "db.tenantb.").await;
        assert!(
            reply.is_some_and(|reply| addresses(&reply).is_empty()),
            "its own are answered"
        );
        let mut bystander = connected(BYSTANDER, tcp).await;
        let reply = asked_over(&mut bystander, "db.tenantb.")
            .await
            .expect("answered");
        assert_eq!(addresses(&reply), vec!["127.0.0.3"]);
        drop(held);
        for _ in 0..100 {
            if bounds.conversations.of(&holder) == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            bounds.conversations.of(&holder),
            0,
            "given back as they close"
        );
        let mut again = connected(HOLDER, tcp).await;
        assert!(
            asked_over(&mut again, "db.tenantb.").await.is_some(),
            "and taken again"
        );
        stop.cancel();
    }

    #[tokio::test]
    async fn a_connection_that_asks_nothing_is_closed_after_a_short_while() {
        let (_, tcp, stop, _keep) = served(holder_and_bystander(), Vec::new()).await;
        let mut idle = connected(HOLDER, tcp).await;
        tokio::time::sleep(TCP_IDLE - Duration::from_millis(500)).await;
        let mut kept = connected(HOLDER, tcp).await;
        assert!(asked_over(&mut kept, "db.tenantb.").await.is_some());
        assert!(
            closed(&mut idle).await,
            "closed once TCP_IDLE has passed with no question"
        );
        let began = tokio::time::Instant::now();
        while began.elapsed() < TCP_IDLE * 2 {
            assert!(
                asked_over(&mut kept, "db.tenantb.").await.is_some(),
                "a connection that asks is kept: the while begins again at each answer"
            );
            tokio::time::sleep(TCP_IDLE / 2).await;
        }
        stop.cancel();
    }

    #[tokio::test]
    async fn a_machine_has_at_most_its_own_questions_waiting_upstream() {
        let (upstream, serving) = slow_upstream().await;
        let (udp, _, stop, _keep, bounds) =
            served_with_bounds(holder_and_bystander(), vec![upstream]).await;
        let holder = UdpSocket::bind(SocketAddr::from((HOLDER, 0)))
            .await
            .unwrap();
        for n in 0..FORWARDED + 5 {
            let mut asked = question(&format!("slow{n}.example."), RecordType::A);
            asked[..2].copy_from_slice(&u16::try_from(n).unwrap().to_be_bytes());
            holder.send_to(&asked, udp).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            bounds.forwarded.of(&Asker::Machine(Arc::from("mch_x"))),
            FORWARDED
        );
        assert_eq!(bounds.forwarded.of(&Asker::Machine(Arc::from("mch_y"))), 0);
        stop.cancel();
        serving.abort();
    }

    /// A name server that answers each question after `after`, every one at
    /// once: as a busy one does.
    async fn lagging_upstream(after: Duration) -> (SocketAddr, tokio::task::JoinHandle<()>) {
        let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let at = socket.local_addr().unwrap();
        let serving = tokio::spawn(async move {
            let mut buffer = vec![0; LARGEST];
            loop {
                let (length, from) = socket.recv_from(&mut buffer).await.unwrap();
                let answer = upstream_answer(&buffer[..length]);
                let socket = Arc::clone(&socket);
                tokio::spawn(async move {
                    tokio::time::sleep(after).await;
                    let _ = socket.send_to(&answer, from).await;
                });
            }
        });
        (at, serving)
    }

    /// Sends `count` questions from `asker`, each for a name of its own, and
    /// collects the answers that arrive within `within`, by their ids.
    async fn asked_at_once(
        asker: Ipv4Addr,
        resolver: SocketAddr,
        count: usize,
        within: Duration,
    ) -> BTreeMap<u16, ResponseCode> {
        let socket = UdpSocket::bind(SocketAddr::from((asker, 0))).await.unwrap();
        for n in 0..count {
            let kind = if n % 2 == 0 {
                RecordType::A
            } else {
                RecordType::AAAA
            };
            let mut asked = question(&format!("name{}.example.", n / 2), kind);
            asked[..2].copy_from_slice(&u16::try_from(n).unwrap().to_be_bytes());
            socket.send_to(&asked, resolver).await.unwrap();
        }
        let mut answered = BTreeMap::new();
        let mut buffer = vec![0; LARGEST];
        let until = tokio::time::Instant::now() + within;
        while answered.len() < count {
            let Ok(Ok((length, _))) =
                tokio::time::timeout_at(until, socket.recv_from(&mut buffer)).await
            else {
                break;
            };
            let reply = Message::from_vec(&buffer[..length]).unwrap();
            answered.insert(reply.metadata.id, reply.metadata.response_code);
        }
        answered
    }

    /// Forty names at once from one machine, each asked for both its kinds,
    /// are all answered from a name server that takes 20 ms for each: a
    /// question over the machine's most waits for one of its places.
    #[tokio::test]
    async fn forty_names_at_once_from_one_machine_are_all_answered() {
        let (upstream, serving) = lagging_upstream(Duration::from_millis(20)).await;
        let (udp, _, stop, _keep) = served(holder_and_bystander(), vec![upstream]).await;
        let answered = asked_at_once(HOLDER, udp, 80, Duration::from_secs(3)).await;
        assert_eq!(answered.len(), 80, "answered: {}", answered.len());
        assert!(
            answered
                .values()
                .all(|code| *code == ResponseCode::NXDomain),
            "each the name server's own answer, passed back: {answered:?}"
        );
        stop.cancel();
        serving.abort();
    }

    /// Past what one machine may have waiting, a question is answered at
    /// once as failed, never left unanswered; one that waited in vain for a
    /// place is answered so too; and another machine is answered as ever.
    #[tokio::test]
    async fn past_what_a_machine_may_have_waiting_a_question_is_answered_as_failed() {
        let (upstream, serving) = slow_upstream().await;
        let (udp, _, stop, _keep) = served(holder_and_bystander(), vec![upstream]).await;
        let over = 5;
        let began = tokio::time::Instant::now();
        let answered =
            asked_at_once(HOLDER, udp, FORWARDED + WAITING + over, WAIT_FOR_PLACE / 2).await;
        assert_eq!(
            answered.len(),
            over,
            "at once, those past what may wait: {answered:?}"
        );
        assert!(
            answered
                .values()
                .all(|code| *code == ResponseCode::ServFail)
        );
        assert!(began.elapsed() < WAIT_FOR_PLACE);
        let bystander = UdpSocket::bind(SocketAddr::from((BYSTANDER, 0)))
            .await
            .unwrap();
        bystander
            .send_to(&question("fast.example.", RecordType::A), udp)
            .await
            .unwrap();
        let mut buffer = vec![0; LARGEST];
        let (length, _) =
            tokio::time::timeout(Duration::from_secs(2), bystander.recv_from(&mut buffer))
                .await
                .expect("another machine is answered")
                .unwrap();
        assert_eq!(
            Message::from_vec(&buffer[..length])
                .unwrap()
                .metadata
                .response_code,
            ResponseCode::NXDomain
        );
        stop.cancel();
        serving.abort();
    }

    /// A question that waited for one of its machine's places is asked once
    /// one is free, and answered with the name server's own answer: from a
    /// name server that takes 100 ms, the 17th of 17 at once comes after the
    /// first of the 16 before it, as asked and answered, never as failed.
    #[tokio::test]
    async fn a_question_that_waited_is_asked_once_a_place_frees_and_answered_as_the_server_answers()
    {
        let (upstream, serving) = lagging_upstream(Duration::from_millis(100)).await;
        let (udp, _, stop, _keep) = served(holder_and_bystander(), vec![upstream]).await;
        let socket = UdpSocket::bind(SocketAddr::from((HOLDER, 0)))
            .await
            .unwrap();
        let began = tokio::time::Instant::now();
        for n in 0..=FORWARDED {
            let mut asked = question(&format!("name{n}.example."), RecordType::A);
            asked[..2].copy_from_slice(&u16::try_from(n).unwrap().to_be_bytes());
            socket.send_to(&asked, udp).await.unwrap();
        }
        let last = u16::try_from(FORWARDED).unwrap();
        let mut buffer = vec![0; LARGEST];
        let mut seen = 0;
        let waited = loop {
            let (length, _) =
                tokio::time::timeout(Duration::from_secs(3), socket.recv_from(&mut buffer))
                    .await
                    .expect("every question is answered")
                    .unwrap();
            let reply = Message::from_vec(&buffer[..length]).unwrap();
            assert_eq!(
                reply.metadata.response_code,
                ResponseCode::NXDomain,
                "the server's own answer"
            );
            seen += 1;
            if reply.metadata.id == last {
                break began.elapsed();
            }
        };
        assert_eq!(seen, FORWARDED + 1, "the one that waited comes last");
        assert!(
            waited >= Duration::from_millis(190),
            "asked only once a place was free: {waited:?}"
        );
        stop.cancel();
        serving.abort();
    }

    /// While one machine has its 256 in hand, every place and every wait of
    /// its own taken, another machine is answered at once.
    #[tokio::test]
    async fn another_machine_is_answered_at_once_while_one_has_its_256_in_hand() {
        let (upstream, serving) = slow_upstream().await;
        let (udp, _, stop, _keep) = served(holder_and_bystander(), vec![upstream]).await;
        let holder = UdpSocket::bind(SocketAddr::from((HOLDER, 0)))
            .await
            .unwrap();
        for n in 0..FORWARDED + WAITING {
            let mut asked = question(&format!("slow{n}.example."), RecordType::A);
            asked[..2].copy_from_slice(&u16::try_from(n).unwrap().to_be_bytes());
            holder.send_to(&asked, udp).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        let bystander = UdpSocket::bind(SocketAddr::from((BYSTANDER, 0)))
            .await
            .unwrap();
        let began = tokio::time::Instant::now();
        bystander
            .send_to(&question("fast.example.", RecordType::A), udp)
            .await
            .unwrap();
        let mut buffer = vec![0; LARGEST];
        let (length, _) =
            tokio::time::timeout(Duration::from_millis(500), bystander.recv_from(&mut buffer))
                .await
                .expect("another machine is answered at once")
                .unwrap();
        assert_eq!(
            Message::from_vec(&buffer[..length])
                .unwrap()
                .metadata
                .response_code,
            ResponseCode::NXDomain,
            "the name server's answer"
        );
        assert!(
            began.elapsed() < WAIT_FOR_PLACE / 4,
            "{:?}",
            began.elapsed()
        );
        stop.cancel();
        serving.abort();
    }

    /// A flood of 2,000 questions at once from one machine is let in to no
    /// more than its places and what it may have waiting: the rest are
    /// answered as failed at once, before anything of them is spawned.
    #[tokio::test]
    async fn a_flood_from_one_machine_is_let_in_to_its_256_and_the_rest_fail_at_once() {
        let (upstream, serving) = slow_upstream().await;
        let (udp, _, stop, _keep, bounds) =
            served_with_bounds(holder_and_bystander(), vec![upstream]).await;
        let flood: u16 = 2_000;
        let socket = Arc::new(
            UdpSocket::bind(SocketAddr::from((HOLDER, 0)))
                .await
                .unwrap(),
        );
        let hearing = {
            let socket = Arc::clone(&socket);
            tokio::spawn(async move {
                let mut answered = BTreeMap::new();
                let mut buffer = vec![0; LARGEST];
                let until = tokio::time::Instant::now() + WAIT_FOR_PLACE / 2;
                while let Ok(Ok((length, _))) =
                    tokio::time::timeout_at(until, socket.recv_from(&mut buffer)).await
                {
                    let reply = Message::from_vec(&buffer[..length]).unwrap();
                    answered.insert(reply.metadata.id, reply.metadata.response_code);
                }
                answered
            })
        };
        // In fifties, so that no socket's buffer drops what the test counts.
        for n in 0..flood {
            let mut asked = question(&format!("flood{n}.example."), RecordType::A);
            asked[..2].copy_from_slice(&n.to_be_bytes());
            socket.send_to(&asked, udp).await.unwrap();
            if n % 50 == 49 {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        }
        let answered = hearing.await.unwrap();
        assert_eq!(
            answered.len(),
            usize::from(flood) - FORWARDED - WAITING,
            "at once"
        );
        assert!(
            answered
                .values()
                .all(|code| *code == ResponseCode::ServFail)
        );
        assert_eq!(
            bounds
                .forwarded
                .admitted
                .load(std::sync::atomic::Ordering::SeqCst),
            FORWARDED + WAITING,
            "let in, each to a place or a wait"
        );
        stop.cancel();
        serving.abort();
    }

    /// One machine's places freed wake its own waiting questions only:
    /// while one machine with its places all held turns them over hundreds
    /// of times, another's waiting question is never woken, and is given a
    /// place as soon as one of its own is free.
    #[tokio::test]
    async fn a_machines_freed_places_wake_only_its_own_waiting_questions() {
        let held = Held::new("questions", FORWARDED, usize::MAX);
        let machine = |n: usize| Asker::Machine(Arc::from(format!("mch_{n}").as_str()));
        let (flooder, other) = (machine(0), machine(1));
        let mut others: Vec<Place> = (0..FORWARDED)
            .filter_map(|_| held.take(other.clone()))
            .collect();
        let Admitted::Wait(waiting) = held.admit(&other, WAITING) else {
            panic!("at its most, the other machine waits");
        };
        let given = tokio::spawn(waiting.place(Duration::from_secs(10)));
        let mut flooders: std::collections::VecDeque<Place> = (0..FORWARDED)
            .filter_map(|_| held.take(flooder.clone()))
            .collect();
        for _ in 0..800 {
            let Admitted::Wait(waiting) = held.admit(&flooder, WAITING) else {
                panic!("at its most, the flooder waits");
            };
            let next = tokio::spawn(waiting.place(Duration::from_secs(10)));
            tokio::task::yield_now().await;
            drop(flooders.pop_front());
            flooders.push_back(next.await.unwrap().expect("its own place, freed"));
        }
        let (_, woken) = held.waiting();
        assert!(
            woken.get(&flooder).copied().unwrap_or_default() > 0,
            "the flooder's own woken as its places turned over: {woken:?}"
        );
        assert_eq!(
            woken.get(&other).copied().unwrap_or_default(),
            0,
            "the other machine's waiting question never woken: {woken:?}"
        );
        assert!(!given.is_finished());
        let began = tokio::time::Instant::now();
        drop(others.pop());
        let place = tokio::time::timeout(Duration::from_millis(500), given)
            .await
            .expect("given a place as soon as one of its own is free")
            .unwrap();
        assert!(place.is_some(), "{:?}", began.elapsed());
        assert_eq!(held.of(&other), FORWARDED);
        assert_eq!(held.waiting().0, 0);
    }

    /// While one machine keeps its places and waits full, its questions
    /// turning over at a name server that takes 10 ms, another machine's
    /// questions, one after another, are each answered as with nobody
    /// flooding: within 250 ms.
    #[tokio::test]
    async fn another_machine_is_answered_at_once_while_one_turns_over_its_256() {
        let (upstream, serving) = lagging_upstream(Duration::from_millis(10)).await;
        let (udp, _, stop, _keep) = served(holder_and_bystander(), vec![upstream]).await;
        let flooding = tokio::spawn(async move {
            loop {
                asked_at_once(HOLDER, udp, FORWARDED + WAITING, Duration::from_millis(400)).await;
            }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        let bystander = UdpSocket::bind(SocketAddr::from((BYSTANDER, 0)))
            .await
            .unwrap();
        let mut buffer = vec![0; LARGEST];
        for n in 0..20_u16 {
            let mut asked = question(&format!("fast{n}.example."), RecordType::A);
            asked[..2].copy_from_slice(&n.to_be_bytes());
            let began = tokio::time::Instant::now();
            bystander.send_to(&asked, udp).await.unwrap();
            let (length, _) =
                tokio::time::timeout(Duration::from_millis(250), bystander.recv_from(&mut buffer))
                    .await
                    .unwrap_or_else(|_| panic!("question {n} answered at once"))
                    .unwrap();
            let reply = Message::from_vec(&buffer[..length]).unwrap();
            assert_eq!(
                (reply.metadata.id, reply.metadata.response_code),
                (n, ResponseCode::NXDomain),
                "the name server's answer, after {:?}",
                began.elapsed()
            );
        }
        flooding.abort();
        stop.cancel();
        serving.abort();
    }

    /// The questions waiting of all machines together are at most the
    /// ceiling of places: past it, a machine below what it may have waiting
    /// is refused at once, and may wait again as soon as a wait ends.
    #[test]
    fn all_machines_together_have_at_most_the_ceiling_waiting() {
        const CEILING: usize = 40;
        let held = Held::new("questions", FORWARDED, CEILING);
        let machine = |n: usize| Asker::Machine(Arc::from(format!("mch_{n}").as_str()));
        let places: Vec<Place> = (0..2)
            .flat_map(|n| {
                (0..FORWARDED)
                    .filter_map(|_| held.take(machine(n)))
                    .collect::<Vec<_>>()
            })
            .collect();
        assert_eq!(held.all(), 2 * FORWARDED);
        let mut waits = Vec::new();
        for _ in 0..CEILING {
            match held.admit(&machine(0), WAITING) {
                Admitted::Wait(waiting) => waits.push(waiting),
                Admitted::Place(_) | Admitted::Refused => panic!("below the ceiling, it waits"),
            }
        }
        assert_eq!(held.waiting().0, CEILING);
        assert!(matches!(
            held.admit(&machine(0), WAITING),
            Admitted::Refused
        ));
        assert!(
            matches!(held.admit(&machine(1), WAITING), Admitted::Refused),
            "another machine, none of its own waiting, refused at the ceiling"
        );
        drop(waits.pop());
        assert!(matches!(
            held.admit(&machine(1), WAITING),
            Admitted::Wait(_)
        ));
        assert!(
            matches!(held.admit(&machine(2), WAITING), Admitted::Place(_)),
            "a machine below its most is given a place"
        );
        assert!(
            matches!(held.admit(&machine(0), 0), Admitted::Refused),
            "a question that may not wait is refused at its most"
        );
        drop(waits);
        drop(places);
        assert_eq!((held.all(), held.waiting().0), (0, 0));
    }

    #[test]
    fn the_host_s_ephemeral_ports_are_read_as_its_kernel_writes_them() {
        assert_eq!(ports_in("32768\t60999\n"), Some(28_232));
        assert_eq!(ports_in("1024 65535"), Some(64_512));
        assert_eq!(ports_in("5000 5000"), Some(1));
        for unread in ["", "32768", "60999 32768", "a b", "1 2 3", "1 70000"] {
            assert_eq!(ports_in(unread), None, "{unread:?}");
        }
        assert!(ephemeral_ports().is_ok_and(|ports| ports > 0));
        assert!(descriptors().is_ok_and(|descriptors| descriptors > 0));
    }

    /// More machines at their bounds than the ceiling allows: all together
    /// hold the ceiling and no more; a machine below its own bound is
    /// refused while it is reached, and given a place as soon as one is free.
    #[test]
    fn all_machines_together_hold_at_most_the_ceiling() {
        const CEILING: usize = 40;
        let held = Held::new("questions", FORWARDED, CEILING);
        let machine = |n: usize| Asker::Machine(Arc::from(format!("mch_{n}").as_str()));
        let mut places = Vec::new();
        for n in 0..4 {
            places.extend((0..FORWARDED).filter_map(|_| held.take(machine(n))));
        }
        assert_eq!(held.all(), CEILING);
        assert_eq!(places.len(), CEILING);
        assert_eq!(
            (0..4).map(|n| held.of(&machine(n))).collect::<Vec<_>>(),
            vec![FORWARDED, FORWARDED, CEILING - 2 * FORWARDED, 0]
        );
        assert!(
            held.take(machine(3)).is_none(),
            "at the ceiling, below its own bound"
        );
        drop(places.swap_remove(0));
        let place = held.take(machine(3));
        assert!(place.is_some(), "a place is free");
        assert_eq!(held.of(&machine(3)), 1);
        assert_eq!(held.all(), CEILING);
        assert!(held.take(machine(3)).is_none());
        drop(places);
        drop(place);
        assert_eq!(held.all(), 0);
        assert_eq!(held.of(&machine(0)), 0);
    }

    #[tokio::test]
    async fn at_the_ceiling_a_new_connection_is_closed_and_answered_once_a_place_is_free() {
        const CEILING: usize = 40;
        let at: Vec<Ipv4Addr> = (5..9).map(|n| Ipv4Addr::new(127, 0, 0, n)).collect();
        let machines: Vec<cluster::Placed> = at
            .iter()
            .enumerate()
            .map(|(n, address)| {
                let names: &[&str] = if n == 0 { &["db"] } else { &[] };
                machine(
                    &format!("mch_{n}"),
                    model::Phase::Running,
                    "net_a",
                    &address.to_string(),
                    names,
                )
            })
            .collect();
        let directory = Directory::new(
            &crate::machines_held::with(cluster::State::default(), machines),
            "worker-0",
        );
        let (_, tcp, stop, _keep, bounds) =
            served_within(directory, Vec::new(), Bounds::within(CEILING, usize::MAX)).await;
        let mut held = Vec::new();
        for from in &at[..3] {
            for _ in 0..CONVERSATIONS {
                held.push(connected(*from, tcp).await);
            }
        }
        for _ in 0..100 {
            if bounds.conversations.all() == CEILING {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(bounds.conversations.all(), CEILING);
        let mut refused = connected(at[3], tcp).await;
        assert!(
            closed(&mut refused).await,
            "at the ceiling, a machine below its own bound is closed"
        );
        drop(held.swap_remove(0));
        for _ in 0..100 {
            if bounds.conversations.all() < CEILING {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let mut answered = connected(at[3], tcp).await;
        let reply = asked_over(&mut answered, "db.")
            .await
            .expect("answered once a place is free");
        assert_eq!(addresses(&reply), vec!["127.0.0.5"]);
        drop(held);
        stop.cancel();
    }

    /// The resolver's resident memory, in KiB, as the kernel counts it.
    fn resident_kib() -> u64 {
        std::fs::read_to_string("/proc/self/status")
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("VmRSS:"))
            .and_then(|kib| kib.trim().trim_end_matches(" kB").trim().parse().ok())
            .unwrap()
    }

    /// `count` machines of net_a at 127.0.1.1 on, the first known as db.
    fn many(count: u16) -> (Directory, Vec<Ipv4Addr>) {
        let at: Vec<Ipv4Addr> = (1..=count)
            .map(|n| {
                Ipv4Addr::new(
                    127,
                    0,
                    1 + u8::try_from(n / 250).unwrap(),
                    u8::try_from(n % 250 + 1).unwrap(),
                )
            })
            .collect();
        let machines: Vec<cluster::Placed> = at
            .iter()
            .enumerate()
            .map(|(n, address)| {
                let names: &[&str] = if n == 0 { &["db"] } else { &[] };
                machine(
                    &format!("mch_{n}"),
                    model::Phase::Running,
                    "net_a",
                    &address.to_string(),
                    names,
                )
            })
            .collect();
        let directory = Directory::new(
            &crate::machines_held::with(cluster::State::default(), machines),
            "worker-0",
        );
        (directory, at)
    }

    const MEASURE: Duration = Duration::from_secs(3);

    /// Questions a second for a name of the asker's own network, answered by
    /// the resolver itself: by UDP, by TCP with a connection for each
    /// question (as most resolvers ask by TCP), and by TCP over one kept
    /// connection; 16 machines asking at once, one question each in flight.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "a measure, run by hand: cargo test -p virtax-worker --bin virtax-worker dns::tests::what_ -- --ignored --nocapture"]
    async fn what_the_resolver_answers_a_second() {
        let (directory, at) = many(16);
        let (udp, tcp, stop, _keep) = served(directory, Vec::new()).await;
        let asked = question("db.", RecordType::A);
        let ends = tokio::time::Instant::now() + MEASURE;
        let mut asking = Vec::new();
        for from in at.clone() {
            let asked = asked.clone();
            asking.push(tokio::spawn(async move {
                let socket = UdpSocket::bind(SocketAddr::from((from, 0))).await.unwrap();
                let mut buffer = vec![0; LARGEST];
                let mut answered = 0_u64;
                while tokio::time::Instant::now() < ends {
                    socket.send_to(&asked, udp).await.unwrap();
                    if tokio::time::timeout(Duration::from_secs(1), socket.recv(&mut buffer))
                        .await
                        .is_ok()
                    {
                        answered += 1;
                    }
                }
                answered
            }));
        }
        let mut answered = 0;
        for one in asking {
            answered += one.await.unwrap();
        }
        println!(
            "figure: udp_questions_a_second {}",
            answered / MEASURE.as_secs()
        );
        for kept in [false, true] {
            let ends = tokio::time::Instant::now() + MEASURE;
            let mut asking = Vec::new();
            for from in at.clone() {
                asking.push(tokio::spawn(async move {
                    let mut answered = 0_u64;
                    let mut stream = connected(from, tcp).await;
                    while tokio::time::Instant::now() < ends {
                        if !kept {
                            stream = connected(from, tcp).await;
                        }
                        if asked_over(&mut stream, "db.").await.is_some() {
                            answered += 1;
                        } else if kept {
                            stream = connected(from, tcp).await;
                        }
                    }
                    answered
                }));
            }
            let mut answered = 0;
            for one in asking {
                answered += one.await.unwrap();
            }
            let how = if kept {
                "one_kept_connection"
            } else {
                "a_connection_each"
            };
            println!(
                "figure: tcp_questions_a_second_{how} {}",
                answered / MEASURE.as_secs()
            );
        }
        stop.cancel();
    }

    /// Opens COUNT connections to 127.0.0.1:PORT from each ADDRESS, says how
    /// many and how long, and holds them until its standard input ends.
    const HOLD_CONNECTIONS: &str = r#"
import socket, sys, time
port, count, addresses = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3:]
began, held = time.monotonic(), []
for address in addresses:
    for _ in range(count):
        s = socket.socket()
        s.bind((address, 0))
        s.connect(("127.0.0.1", port))
        held.append(s)
print(f"{len(held)} opened in {int((time.monotonic() - began) * 1000)} ms", flush=True)
sys.stdin.read()
"#;

    /// The resolver's memory with `machines` machines each holding its most
    /// idle TCP connections, opened and held by another process so that
    /// what this one gains is the resolver's alone, and measured once it
    /// holds them all, inside the while a connection may stay idle. At most
    /// 1,024 connections wait to be accepted (a listener's backlog): more
    /// than that wait on the retries of their opening, and those first
    /// opened are closed as idle before the last are in. So it is measured
    /// for as many as that allows, and said for each.
    async fn connections_held_by(machines: u16) {
        let (directory, at) = many(machines);
        let before = resident_kib();
        let (_, tcp, stop, _keep, bounds) = served_with_bounds(directory, Vec::new()).await;
        // The connections are opened and held by another process, so that
        // what this one gains is the resolver's alone.
        let began = tokio::time::Instant::now();
        let mut holder = std::process::Command::new("python3")
            .arg("-I")
            .arg("-c")
            .arg(HOLD_CONNECTIONS)
            .arg(tcp.port().to_string())
            .arg(CONVERSATIONS.to_string())
            .args(at.iter().map(ToString::to_string))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut said = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(holder.stdout.take().unwrap()),
            &mut said,
        )
        .unwrap();
        while bounds.conversations.all() < usize::from(machines) * CONVERSATIONS
            && began.elapsed() < TCP_IDLE
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let after = resident_kib();
        println!(
            "figure: {machines} machines with {CONVERSATIONS} idle connections each: {} held after {} ms ({}), resident {} KiB more ({before} KiB before)",
            bounds.conversations.all(),
            began.elapsed().as_millis(),
            said.trim(),
            after.saturating_sub(before)
        );
        drop(holder.stdin.take());
        holder.wait().unwrap();
        stop.cancel();
    }

    /// The resolver's memory with `machines` machines each with its most
    /// UDP questions waiting on two name servers that never answer, all
    /// sent at once and measured once the resolver holds every one.
    async fn questions_held_by(machines: u16) {
        let (directory, at) = many(machines);
        let (first, one) = slow_upstream().await;
        let (second, other) = slow_upstream().await;
        let before = resident_kib();
        let (udp, _, stop, _keep, bounds) =
            served_with_bounds(directory, vec![first, second]).await;
        let began = tokio::time::Instant::now();
        let mut askers = Vec::new();
        for from in &at {
            let asker = UdpSocket::bind(SocketAddr::from((*from, 0))).await.unwrap();
            for n in 0..FORWARDED {
                let mut asked = question(&format!("slow{n}.example."), RecordType::A);
                asked[..2].copy_from_slice(&u16::try_from(n).unwrap().to_be_bytes());
                asker.send_to(&asked, udp).await.unwrap();
            }
            askers.push(asker);
        }
        while bounds.forwarded.all() < usize::from(machines) * FORWARDED
            && began.elapsed() < UPSTREAM
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let after = resident_kib();
        println!(
            "figure: {machines} machines with {FORWARDED} questions waiting each: {} held after {} ms, resident {} KiB more ({before} KiB before)",
            bounds.forwarded.all(),
            began.elapsed().as_millis(),
            after.saturating_sub(before)
        );
        stop.cancel();
        one.abort();
        other.abort();
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "a measure, run by hand: cargo test -p virtax-worker --bin virtax-worker dns::tests::what_ -- --ignored --nocapture"]
    async fn what_the_resolver_holds_at_its_bounds() {
        connections_held_by(60).await;
        questions_held_by(1000).await;
    }

    /// A machine that asks over TCP and never reads its answers: once they
    /// fill what the kernels hold, the resolver's answer cannot be written,
    /// and the connection is closed within TCP_IDLE, its place given back.
    #[tokio::test]
    async fn a_connection_that_asks_and_never_reads_is_closed_within_a_short_while() {
        let machines = (2..=60)
            .map(|last| {
                machine(
                    &format!("mch_{last}"),
                    model::Phase::Running,
                    "net_a",
                    &format!("127.0.2.{last}"),
                    &["many"],
                )
            })
            .collect::<Vec<_>>();
        let directory = Directory::new(
            &crate::machines_held::with(cluster::State::default(), machines),
            "worker-0",
        );
        let (_, tcp, stop, _keep, bounds) = served_with_bounds(directory, Vec::new()).await;
        let asker = Asker::Machine(Arc::from("mch_2"));
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.set_recv_buffer_size(4096).unwrap();
        socket
            .bind(SocketAddr::from((Ipv4Addr::new(127, 0, 2, 2), 0)))
            .unwrap();
        let (_unread, mut asking) = socket.connect(tcp).await.unwrap().into_split();
        let asked = question("many.", RecordType::A);
        let mut framed = u16::try_from(asked.len()).unwrap().to_be_bytes().to_vec();
        framed.extend_from_slice(&asked);
        let writer = tokio::spawn(async move { while asking.write_all(&framed).await.is_ok() {} });
        for _ in 0..100 {
            if bounds.conversations.of(&asker) == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(bounds.conversations.of(&asker), 1);
        let began = tokio::time::Instant::now();
        while bounds.conversations.of(&asker) == 1 && began.elapsed() < TCP_IDLE * 5 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(
            bounds.conversations.of(&asker),
            0,
            "the place is given back once the answer cannot be written for TCP_IDLE"
        );
        tokio::time::timeout(Duration::from_secs(5), writer)
            .await
            .expect("the asker's writes fail once the connection is closed")
            .unwrap();
        stop.cancel();
    }

    /// A worker whose state has two zones: `cluster.test`, which the zone
    /// above does not hand to the cluster (as at a cluster whose zone is not
    /// in public DNS), and `handed.test`, which it does. The asker's network
    /// has a net named `db.cluster.test` too.
    fn zoned() -> Directory {
        Directory::new(&zoned_state(), "worker-0").with_name_servers(&name_servers())
    }

    /// The state of [`zoned`].
    fn zoned_state() -> virtax_cluster::state::State {
        zoned_state_at(0)
    }

    /// The same, at the rules `rules`.
    fn zoned_state_at(rules: u32) -> virtax_cluster::state::State {
        use model::Phase::Running;
        let mut state = crate::machines_held::with(
            cluster::State {
                rules,
                ..Default::default()
            },
            vec![
                machine("mch_a", Running, "net_a", "10.64.0.2", &["db.cluster.test"]),
                machine("mch_e", Running, "net_a", "10.64.0.6", &[]),
            ],
        );
        let record = |name: &str, kind: cluster::RecordKind, value: &str| cluster::DnsRecord {
            name: name.to_owned(),
            kind: kind.into(),
            values: vec![value.to_owned()],
            ttl: 60,
            ..Default::default()
        };
        let zone = |id: &str, domain: &str, delegated: bool, records| cluster::Zone {
            id: id.to_owned(),
            domain: domain.to_owned(),
            name_servers: vec![format!("ns1.{domain}")],
            delegated,
            records,
            ..Default::default()
        };
        use cluster::RecordKind::{A, Cname, Txt};
        let zones = [
            zone(
                "z1",
                "cluster.test",
                false,
                vec![
                    record("web.cluster.test", A, "198.51.100.10"),
                    record("api.cluster.test", A, "198.51.100.11"),
                    record("notes.cluster.test", Txt, "hello"),
                    record("www.cluster.test", Cname, "web.cluster.test"),
                    record("db.cluster.test", A, "198.51.100.12"),
                ],
            ),
            zone(
                "z2",
                "handed.test",
                true,
                vec![record("web.handed.test", A, "198.51.100.20")],
            ),
        ];
        for zone in zones {
            state
                .put::<virtax_cluster::state::Zones>(zone)
                .expect("the zone is held");
        }
        state
    }

    fn asked_of_zoned(asked: &str, kind: RecordType) -> Reply {
        respond(
            &zoned(),
            Scope::Cluster,
            ASKER,
            &question(asked, kind),
            Transport::Udp,
        )
    }

    /// A transfer of one of the cluster's zones, whole or in part, is
    /// refused at the worker, as the cluster's DNS listeners refuse it, and
    /// never asked of the name servers; one of a zone not the cluster's is
    /// asked of them as before.
    #[test]
    fn a_transfer_of_one_of_the_clusters_zones_is_refused_at_the_worker() {
        for asked in ["cluster.test", "handed.test", "web.cluster.test"] {
            for kind in [RecordType::AXFR, RecordType::IXFR] {
                let Reply::Answer(reply) = asked_of_zoned(asked, kind) else {
                    panic!("{asked} {kind}: answered at the worker");
                };
                let reply = Message::from_vec(&reply).unwrap();
                assert_eq!(
                    reply.metadata.response_code,
                    ResponseCode::Refused,
                    "{asked} {kind}"
                );
                assert_eq!(reply.queries.len(), 1, "the question, as asked");
            }
        }
        assert_eq!(
            asked_of_zoned("example.com", RecordType::AXFR),
            forwarded(&name_servers()),
            "a zone not the cluster's"
        );
    }

    /// A rebuild of the directory after a change of anything but the zones
    /// keeps the zones already built, the same authority, not parsed again;
    /// a change of a zone builds them anew, and it is answered.
    #[test]
    fn a_rebuild_keeps_the_zones_built_while_they_are_as_they_were() {
        let state = zoned_state();
        let first = Directory::new(&state, "worker-0");
        let mut changed = state.clone();
        crate::machines_held::put(
            &mut changed,
            machine(
                "mch_n",
                model::Phase::Running,
                "net_a",
                "10.64.0.9",
                &["new"],
            ),
        );
        let second = Directory::after(&changed, "worker-0", &first);
        assert_ne!(
            second,
            Directory::new(&state, "worker-0"),
            "the machine is new"
        );
        assert!(
            Arc::ptr_eq(&first.zones.authority, &second.zones.authority),
            "the same authority, kept"
        );
        // The fifth rules, 5, as the worker's other tests write them: only the
        // rules module compares rules with the fifth.
        let raised = Directory::after(&zoned_state_at(5), "worker-0", &first);
        assert!(
            !Arc::ptr_eq(&first.zones.authority, &raised.zones.authority),
            "the same zones under rules raised past the fifth, built anew"
        );
        let mut zone = changed
            .table::<virtax_cluster::state::Zones>()
            .in_order()
            .next()
            .unwrap()
            .clone();
        zone.records.push(cluster::DnsRecord {
            name: "more.cluster.test".to_owned(),
            kind: cluster::RecordKind::A.into(),
            values: vec!["198.51.100.30".to_owned()],
            ttl: 60,
            ..Default::default()
        });
        changed
            .put::<virtax_cluster::state::Zones>(zone)
            .expect("the zone is held");
        let third = Directory::after(&changed, "worker-0", &second);
        assert!(!Arc::ptr_eq(
            &second.zones.authority,
            &third.zones.authority
        ));
        let Reply::Answer(reply) = respond(
            &third.with_name_servers(&name_servers()),
            Scope::Cluster,
            ASKER,
            &question("more.cluster.test", RecordType::A),
            Transport::Udp,
        ) else {
            panic!("answered from the zone");
        };
        let reply = Message::from_vec(&reply).unwrap();
        assert_eq!(
            reply
                .answers
                .iter()
                .map(|record| record.data.to_string())
                .collect::<Vec<_>>(),
            ["198.51.100.30"]
        );
    }

    /// The address of a host of one of the cluster's zones, and the API's
    /// own name in it, are answered by the worker as the cluster's DNS
    /// listeners answer them, though the zone is in no public DNS.
    #[test]
    fn a_zones_host_and_the_apis_own_name_are_answered_from_the_clusters_records() {
        for (asked, address) in [
            ("web.cluster.test", "198.51.100.10"),
            ("API.cluster.test.", "198.51.100.11"),
        ] {
            let message = answered(asked_of_zoned(asked, RecordType::A));
            assert_eq!(
                message.metadata.response_code,
                ResponseCode::NoError,
                "{asked}"
            );
            assert!(message.metadata.authoritative, "{asked}");
            assert_eq!(addresses(&message), [address], "{asked}");
        }
    }

    /// A record a caller made in a zone is answered too, of its own kind.
    #[test]
    fn a_callers_record_in_a_zone_is_answered() {
        let message = answered(asked_of_zoned("notes.cluster.test", RecordType::TXT));
        assert_eq!(message.metadata.response_code, ResponseCode::NoError);
        assert_eq!(addresses(&message), ["hello"]);
    }

    /// An alias is answered with what the zone has for its target, as the
    /// cluster's DNS listeners answer it.
    #[test]
    fn an_alias_in_a_zone_is_answered_with_its_target() {
        let message = answered(asked_of_zoned("www.cluster.test", RecordType::A));
        assert_eq!(message.metadata.response_code, ResponseCode::NoError);
        assert_eq!(addresses(&message), ["web.cluster.test.", "198.51.100.10"]);
    }

    /// A net's name on the asker's own network comes first, before a zone's
    /// record of the same name.
    #[test]
    fn a_nets_own_name_comes_before_a_zones() {
        let message = answered(asked_of_zoned("db.cluster.test", RecordType::A));
        assert_eq!(addresses(&message), ["10.64.0.2"]);
    }

    /// A name a zone handed to the cluster does not have is no such name, as
    /// the outside is told; one a zone not handed over does not have is
    /// asked of the name servers, so that the zone hides no public name.
    #[test]
    fn a_name_a_zone_lacks_is_no_such_name_only_once_the_zone_is_handed_over() {
        let message = answered(asked_of_zoned("missing.handed.test", RecordType::A));
        assert_eq!(message.metadata.response_code, ResponseCode::NXDomain);
        assert!(message.metadata.authoritative);
        assert_eq!(
            asked_of_zoned("missing.cluster.test", RecordType::A),
            forwarded(&name_servers()),
            "a zone not handed over"
        );
        assert_eq!(
            addresses(&answered(asked_of_zoned("web.handed.test", RecordType::A))),
            ["198.51.100.20"]
        );
    }

    /// A public name, under none of the cluster's zones, is asked of the name
    /// servers as before.
    #[test]
    fn a_public_name_is_asked_of_the_name_servers_as_before() {
        assert_eq!(
            asked_of_zoned("example.org", RecordType::A),
            forwarded(&name_servers())
        );
        assert_eq!(
            asked_of_zoned("cluster.test.example.org", RecordType::A),
            forwarded(&name_servers()),
            "a name ending like a zone, under none"
        );
    }
}

#[cfg(test)]
#[path = "dns_bench_tests.rs"]
mod bench;
