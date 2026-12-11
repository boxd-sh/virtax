use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use hickory_proto::op::{Edns, Header, Message, MessageType, Metadata, OpCode, ResponseCode};
use hickory_proto::rr::rdata::A;
use hickory_proto::rr::{DNSClass, LowerName, Name, RData, Record, RecordType};
use hickory_proto::serialize::binary::BinDecodable;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{Semaphore, watch};
use tokio_util::sync::CancellationToken;
use virtax_cluster::proto as cluster;
use virtax_machine::proto as model;

use crate::cluster::Cluster;

pub const PORT: u16 = 53;
const TTL: u32 = 5;
const UPSTREAM: Duration = Duration::from_secs(2);
const PLAIN_UDP: u16 = 512;
const MOST_UDP: u16 = 1232;
const LARGEST: usize = 65_535;
const TCP_IDLE: Duration = Duration::from_secs(10);
const CONVERSATIONS: usize = 256;
const FORWARDED: usize = 256;
const BIND_AGAIN: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transport {
    Udp,
    Tcp,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Directory {
    networks: HashMap<Ipv4Addr, String>,
    names: HashMap<String, HashMap<LowerName, Vec<Ipv4Addr>>>,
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
    pub fn new(state: &cluster::State) -> Self {
        let mut directory = Self::default();
        for machine in &state.machines {
            let answering = answers(machine);
            for net in nets(machine) {
                let Some(address) = net
                    .address
                    .as_deref()
                    .and_then(|address| address.parse::<Ipv4Addr>().ok())
                else {
                    continue;
                };
                directory.networks.insert(address, net.network.clone());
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

    fn network(&self, from: Ipv4Addr) -> Option<&str> {
        self.networks.get(&from).map(String::as_str)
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
    Forward,
    Silence,
}

fn respond(directory: &Directory, from: Ipv4Addr, question: &[u8], transport: Transport) -> Reply {
    let request = match Message::from_vec(question) {
        Ok(request) => request,
        Err(_) => return malformed(question),
    };
    if request.metadata.message_type == MessageType::Response {
        return Reply::Silence;
    }
    let Some(network) = directory.network(from) else {
        return error(&request.metadata, ResponseCode::Refused);
    };
    let (OpCode::Query, [query]) = (request.metadata.op_code, request.queries.as_slice()) else {
        return Reply::Forward;
    };
    if query.query_class() != DNSClass::IN {
        return Reply::Forward;
    }
    let Some(addresses) =
        whole(query.name().clone()).and_then(|asked| directory.named(network, &asked))
    else {
        return Reply::Forward;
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
    if matches!(query.query_type(), RecordType::A | RecordType::ANY) {
        response.add_answers(
            addresses.iter().map(|address| {
                Record::from_rdata(query.name().clone(), TTL, RData::A(A(*address)))
            }),
        );
    }
    encoded(&response, limit)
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
        Reply::Forward | Reply::Silence => None,
    }
}

async fn forward(
    question: &[u8],
    upstream: &[SocketAddr],
    transport: Transport,
) -> Option<Vec<u8>> {
    let id = question.get(..2)?;
    for server in upstream {
        let asked = match transport {
            Transport::Udp => tokio::time::timeout(UPSTREAM, over_udp(question, id, *server)).await,
            Transport::Tcp => tokio::time::timeout(UPSTREAM, over_tcp(question, id, *server)).await,
        };
        match asked {
            Ok(Ok(answer)) => return Some(answer),
            Ok(Err(error)) => {
                tracing::debug!(%server, error = %error, "a name server did not answer")
            }
            Err(_) => tracing::debug!(%server, "a name server did not answer in time"),
        }
    }
    unanswered(question)
}

async fn over_udp(question: &[u8], id: &[u8], server: SocketAddr) -> io::Result<Vec<u8>> {
    let socket = UdpSocket::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)).await?;
    socket.connect(server).await?;
    socket.send(question).await?;
    let mut answer = vec![0; LARGEST];
    loop {
        let length = socket.recv(&mut answer).await?;
        if answer.get(..length.min(2)) == Some(id) {
            answer.truncate(length);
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

pub async fn serve<C: Cluster>(
    gateway: Ipv4Addr,
    upstream: Vec<SocketAddr>,
    cluster: Arc<C>,
    stop: CancellationToken,
) {
    let at = SocketAddr::new(IpAddr::V4(gateway), PORT);
    let Some((udp, tcp)) = bind(at, &stop).await else {
        return;
    };
    let current = follow(cluster, stop.clone());
    tracing::info!(%at, ?upstream, "answering names for the machines");
    let upstream: Arc<[SocketAddr]> = upstream.into();
    tokio::join!(
        datagrams(
            Arc::new(udp),
            current.clone(),
            upstream.clone(),
            stop.clone()
        ),
        streams(tcp, current, upstream, stop),
    );
}

async fn bind(at: SocketAddr, stop: &CancellationToken) -> Option<(UdpSocket, TcpListener)> {
    let mut told = false;
    loop {
        let bound = match UdpSocket::bind(at).await {
            Ok(udp) => TcpListener::bind(at).await.map(|tcp| (udp, tcp)),
            Err(error) => Err(error),
        };
        match bound {
            Ok(both) => return Some(both),
            Err(error) if !told => {
                tracing::warn!(%at, error = %error, "cannot listen for names yet; trying again every second");
                told = true;
            }
            Err(error) => tracing::debug!(%at, error = %error, "cannot listen for names yet"),
        }
        tokio::select! {
            () = stop.cancelled() => return None,
            () = tokio::time::sleep(BIND_AGAIN) => {}
        }
    }
}

fn follow<C: Cluster>(cluster: Arc<C>, stop: CancellationToken) -> Current {
    let mut changes = cluster.changes();
    changes.borrow_and_update();
    let (send, current) = watch::channel(Arc::new(cluster.directory()));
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
            send.send_replace(Arc::new(cluster.directory()));
        }
    });
    current
}

async fn datagrams(
    socket: Arc<UdpSocket>,
    current: Current,
    upstream: Arc<[SocketAddr]>,
    stop: CancellationToken,
) {
    let room = Arc::new(Semaphore::new(FORWARDED));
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
        let reply = respond(&current.borrow(), *asker.ip(), question, Transport::Udp);
        match reply {
            Reply::Answer(reply) => send(&socket, &reply, from).await,
            Reply::Silence => {}
            Reply::Forward => {
                let Ok(place) = room.clone().try_acquire_owned() else {
                    tracing::debug!(%from, "too many questions for names waiting; dropping one");
                    continue;
                };
                let (socket, upstream, question) =
                    (socket.clone(), upstream.clone(), question.to_vec());
                tokio::spawn(async move {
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
    listener: TcpListener,
    current: Current,
    upstream: Arc<[SocketAddr]>,
    stop: CancellationToken,
) {
    let room = Arc::new(Semaphore::new(CONVERSATIONS));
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
        let Ok(place) = room.clone().try_acquire_owned() else {
            tracing::debug!(%from, "too many connections for names; closing a new one");
            continue;
        };
        let (current, upstream, stop) = (current.clone(), upstream.clone(), stop.clone());
        tokio::spawn(async move {
            tokio::select! {
                () = stop.cancelled() => {}
                () = conversation(stream, *asker.ip(), current, upstream) => {}
            }
            drop(place);
        });
    }
}

async fn conversation(
    mut stream: TcpStream,
    asker: Ipv4Addr,
    current: Current,
    upstream: Arc<[SocketAddr]>,
) {
    loop {
        let Ok(Ok(length)) = tokio::time::timeout(TCP_IDLE, stream.read_u16()).await else {
            return;
        };
        let mut question = vec![0; usize::from(length)];
        let Ok(Ok(_)) = tokio::time::timeout(TCP_IDLE, stream.read_exact(&mut question)).await
        else {
            return;
        };
        let reply = respond(&current.borrow(), asker, &question, Transport::Tcp);
        let reply = match reply {
            Reply::Answer(reply) => reply,
            Reply::Silence => continue,
            Reply::Forward => match forward(&question, &upstream, Transport::Tcp).await {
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
        if stream.write_all(&framed).await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use hickory_proto::op::Query;

    use super::*;

    const ASKER: Ipv4Addr = Ipv4Addr::new(10, 64, 0, 6);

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
                        name: "eth0".into(),
                        network: network.into(),
                        address: Some(address.into()),
                        egress: None,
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
        Directory::new(&cluster::State {
            machines: vec![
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
            ..Default::default()
        })
    }

    fn looked_up(from: Ipv4Addr, asked: &str) -> Option<Vec<Ipv4Addr>> {
        let directory = directory();
        let network = directory.network(from)?;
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
                    ASKER,
                    &question(asked, RecordType::A),
                    Transport::Udp
                ),
                Reply::Forward,
                "{asked}"
            );
        }
    }

    #[test]
    fn whoever_is_no_machine_is_refused_and_a_broken_question_is_a_format_error() {
        let stranger = answered(respond(
            &directory(),
            Ipv4Addr::new(192, 0, 2, 1),
            &question("db.", RecordType::A),
            Transport::Udp,
        ));
        assert_eq!(stranger.metadata.response_code, ResponseCode::Refused);
        let mut broken = question("db.", RecordType::A);
        broken.truncate(broken.len() - 3);
        let broken = answered(respond(&directory(), ASKER, &broken, Transport::Udp));
        assert_eq!(broken.metadata.response_code, ResponseCode::FormErr);
        assert_eq!(broken.metadata.id, 4242);
        assert_eq!(
            respond(&directory(), ASKER, &[1, 2, 3], Transport::Udp),
            Reply::Silence
        );
        assert_eq!(
            respond(&directory(), ASKER, &[], Transport::Udp),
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
            .collect();
        let directory = Directory::new(&cluster::State {
            machines,
            ..Default::default()
        });
        let asker = Ipv4Addr::new(10, 64, 1, 2);
        let cut = answered(respond(
            &directory,
            asker,
            &question("many.", RecordType::A),
            Transport::Udp,
        ));
        assert!(cut.metadata.truncation);
        let whole = answered(respond(
            &directory,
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

    async fn fake_upstream() -> (SocketAddr, tokio::task::JoinHandle<()>) {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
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
    crate::probe_log();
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
    async fn when_no_name_server_answers_the_machine_hears_of_a_failure() {
    crate::probe_log();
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

    #[tokio::test]
    async fn over_tcp_another_name_is_asked_upstream_over_tcp() {
    crate::probe_log();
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
    crate::probe_log();
        let (upstream, serving) = fake_upstream().await;
        let directory = Directory::new(&cluster::State {
            machines: vec![
                machine(
                    "mch_a",
                    model::Phase::Running,
                    "net_a",
                    "10.64.0.2",
                    &["db"],
                ),
                machine("mch_e", model::Phase::Running, "net_a", "127.0.0.1", &[]),
            ],
            ..Default::default()
        });
        let (_keep, current) = watch::channel(Arc::new(directory));
        let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let at = socket.local_addr().unwrap();
        let stop = CancellationToken::new();
        let answering = tokio::spawn(datagrams(
            socket,
            current,
            Arc::from([upstream]),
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
}
