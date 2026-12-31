mod answer;
mod zones;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use hickory_proto::op::{Edns, Header, Message, MessageType, Metadata, OpCode, ResponseCode};
use hickory_proto::rr::{DNSClass, LowerName, RecordType};
use hickory_proto::serialize::binary::BinDecodable;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{Semaphore, watch};
use tokio_util::sync::CancellationToken;

use crate::configuration::DnsListener;
use crate::state::{DnsName, Learned};

use self::answer::{Answer, answer};
use self::zones::Authority;

/// The authority this node answers from: the zones of `view`, a zone that
/// names no name server standing for this node's `listener`.
pub(crate) fn authority(view: &crate::state::View, listener: &crate::state::DnsName) -> Authority {
    Authority::new(&view.zones, Some(listener), view.keyed)
}

pub const PORT: u16 = 53;
const PLAIN_UDP: u16 = 512;
const MOST_UDP: u16 = 1232;
const RECEIVED: usize = 4096;
const TCP_IDLE: Duration = Duration::from_secs(10);
const TCP_CONVERSATIONS: usize = 256;
const BIND_AGAIN: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transport {
    Udp,
    Tcp,
}

type Current = watch::Receiver<Arc<Authority>>;

pub async fn serve(listener: DnsListener, learned: Learned, stop: CancellationToken) {
    let at = SocketAddr::new(listener.address, PORT);
    let Some((udp, tcp)) = bind(at, &stop).await else {
        return;
    };
    let current = follow(listener.name, learned, stop.clone());
    tracing::info!(%at, "answering DNS");
    tokio::join!(
        datagrams(udp, current.clone(), stop.clone()),
        streams(tcp, current, stop),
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
                tracing::warn!(%at, error = %error, "cannot listen for DNS yet; trying again every second");
                told = true;
            }
            Err(error) => tracing::debug!(%at, error = %error, "cannot listen for DNS yet"),
        }
        tokio::select! {
            () = stop.cancelled() => return None,
            () = tokio::time::sleep(BIND_AGAIN) => {}
        }
    }
}

fn follow(name: DnsName, mut learned: Learned, stop: CancellationToken) -> Current {
    let first = authority(&learned.borrow_and_update(), &name);
    let (send, current) = watch::channel(Arc::new(first));
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = stop.cancelled() => return,
                changed = learned.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
            }
            let view = learned.borrow_and_update().clone();
            send.send_replace(Arc::new(authority(&view, &name)));
        }
    });
    current
}

async fn datagrams(socket: UdpSocket, current: Current, stop: CancellationToken) {
    let mut buffer = vec![0; RECEIVED];
    loop {
        let received = tokio::select! {
            () = stop.cancelled() => return,
            received = socket.recv_from(&mut buffer) => received,
        };
        let (length, from) = match received {
            Ok(received) => received,
            Err(error) => {
                tracing::warn!(error = %error, "cannot receive a DNS question");
                continue;
            }
        };
        let reply = respond(&current.borrow().clone(), &buffer[..length], Transport::Udp);
        if let Some(reply) = reply
            && let Err(error) = socket.send_to(&reply, from).await
        {
            tracing::debug!(%from, error = %error, "cannot send a DNS answer");
        }
    }
}

async fn streams(listener: TcpListener, current: Current, stop: CancellationToken) {
    streams_of(listener, current, stop, TCP_CONVERSATIONS).await;
}

/// The conversations over TCP, `most` of them at once: a new connection
/// past them is closed.
async fn streams_of(listener: TcpListener, current: Current, stop: CancellationToken, most: usize) {
    let room = Arc::new(Semaphore::new(most));
    loop {
        let accepted = tokio::select! {
            () = stop.cancelled() => return,
            accepted = listener.accept() => accepted,
        };
        let (stream, from) = match accepted {
            Ok(accepted) => accepted,
            Err(error) => {
                tracing::warn!(error = %error, "cannot accept a DNS connection");
                continue;
            }
        };
        let Ok(place) = room.clone().try_acquire_owned() else {
            tracing::debug!(%from, "too many DNS connections; closing a new one");
            continue;
        };
        let current = current.clone();
        let stop = stop.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = stop.cancelled() => {}
                () = conversation(stream, current) => {}
            }
            drop(place);
        });
    }
}

async fn conversation(mut stream: TcpStream, current: Current) {
    loop {
        let Ok(Ok(length)) = tokio::time::timeout(TCP_IDLE, stream.read_u16()).await else {
            return;
        };
        let mut question = vec![0; usize::from(length)];
        let Ok(Ok(_)) = tokio::time::timeout(TCP_IDLE, stream.read_exact(&mut question)).await
        else {
            return;
        };
        let Some(reply) = respond(&current.borrow().clone(), &question, Transport::Tcp) else {
            continue;
        };
        let Ok(length) = u16::try_from(reply.len()) else {
            return;
        };
        let mut framed = Vec::with_capacity(reply.len() + 2);
        framed.extend_from_slice(&length.to_be_bytes());
        framed.extend_from_slice(&reply);
        // A peer that does not read its answers keeps its place no longer
        // than one that does not ask: each wait of a conversation is bounded.
        let Ok(Ok(())) = tokio::time::timeout(TCP_IDLE, stream.write_all(&framed)).await else {
            return;
        };
    }
}

fn respond(authority: &Authority, question: &[u8], transport: Transport) -> Option<Vec<u8>> {
    let started = std::time::Instant::now();
    let Replied { bytes, asked, code } = reply(authority, question, transport)?;
    crate::metered::answered(asked, code, started);
    bytes
}

struct Replied {
    bytes: Option<Vec<u8>>,
    asked: crate::metered::Asked,
    code: ResponseCode,
}

fn reply(authority: &Authority, question: &[u8], transport: Transport) -> Option<Replied> {
    let request = match Message::from_vec(question) {
        Ok(request) => request,
        Err(_) => {
            return malformed(question).map(|bytes| Replied {
                bytes: Some(bytes),
                asked: crate::metered::Asked::Nothing,
                code: ResponseCode::FormErr,
            });
        }
    };
    if request.metadata.message_type == MessageType::Response {
        return None;
    }
    let asked = request
        .queries
        .first()
        .map_or(crate::metered::Asked::Nothing, |query| {
            crate::metered::Asked::Type(query.query_type())
        });
    let mut response = Message::response(request.metadata.id, request.metadata.op_code);
    response.metadata = Metadata::response_from_request(&request.metadata);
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
            return Some(Replied {
                bytes: encoded(&response, limit),
                asked,
                code: ResponseCode::BADVERS,
            });
        }
    }
    match (request.metadata.op_code, request.queries.as_slice()) {
        (OpCode::Query, [query]) => match (query.query_class(), query.query_type()) {
            (DNSClass::IN, RecordType::AXFR | RecordType::IXFR) => {
                response.metadata.response_code = ResponseCode::Refused;
            }
            (DNSClass::IN, kind) => fill(
                &mut response,
                answer(authority, &LowerName::new(query.name()), kind),
            ),
            _ => response.metadata.response_code = ResponseCode::Refused,
        },
        (OpCode::Query, _) => response.metadata.response_code = ResponseCode::FormErr,
        _ => response.metadata.response_code = ResponseCode::NotImp,
    }
    Some(Replied {
        bytes: encoded(&response, limit),
        asked,
        code: response.metadata.response_code,
    })
}

fn fill(response: &mut Message, answer: Answer) {
    match answer {
        Answer::Refused => response.metadata.response_code = ResponseCode::Refused,
        Answer::Authoritative(found) => {
            response.metadata.authoritative = true;
            response.metadata.response_code = found.code;
            response.add_answers(found.answers);
            response.add_authorities(found.authorities);
            response.add_additionals(found.additionals);
        }
    }
}

fn encoded(response: &Message, limit: u16) -> Option<Vec<u8>> {
    let whole = match response.to_vec() {
        Ok(whole) => whole,
        Err(error) => {
            tracing::warn!(error = %error, "cannot write a DNS answer");
            return Message::error_msg(
                response.metadata.id,
                response.metadata.op_code,
                ResponseCode::ServFail,
            )
            .to_vec()
            .ok();
        }
    };
    if whole.len() <= usize::from(limit) {
        return Some(whole);
    }
    response.truncate().to_vec().ok()
}

fn malformed(question: &[u8]) -> Option<Vec<u8>> {
    let header = Header::from_bytes(question).ok()?;
    match header.metadata.message_type {
        MessageType::Response => None,
        MessageType::Query => Message::error_msg(
            header.metadata.id,
            header.metadata.op_code,
            ResponseCode::FormErr,
        )
        .to_vec()
        .ok(),
    }
}

#[cfg(test)]
mod tests {
    use hickory_proto::op::Query;
    use hickory_proto::rr::{Name, RData};

    use super::*;
    use crate::state::View;

    fn authority() -> Authority {
        let many: Vec<String> = (1..=60).map(|n| format!("\"198.51.100.{n}\"")).collect();
        let view: View = toml::from_str(&format!(
            r#"
            [[zones]]
            id = "z1"
            domain = "example.test"
            name-servers = ["ns1.example.test"]
            records = [
                {{ name = "many.example.test", kind = "a", values = [{}], ttl = 60 }},
                {{ name = "long.example.test", kind = "txt", values = ["{}"], ttl = 60 }},
            ]
            "#,
            many.join(", "),
            "x".repeat(300)
        ))
        .unwrap();
        super::authority(&view, &"ns.cluster.test".parse().unwrap())
    }

    fn question(name: &str, kind: RecordType, edns: Option<Edns>) -> Vec<u8> {
        let mut message = Message::query();
        message.add_query(Query::query(Name::from_ascii(name).unwrap(), kind));
        if let Some(edns) = edns {
            message.set_edns(edns);
        }
        message.to_vec().unwrap()
    }

    fn reply(question: &[u8], transport: Transport) -> Message {
        Message::from_vec(&respond(&authority(), question, transport).unwrap()).unwrap()
    }

    fn edns(size: u16, version: u8) -> Edns {
        let mut edns = Edns::new();
        edns.set_max_payload(size).set_version(version);
        edns
    }

    /// What a peer gets back over TCP for `asked`, on a connection of its
    /// own to `at`; None if it is closed first.
    async fn asked_over_tcp(at: SocketAddr, asked: &[u8]) -> Option<Message> {
        let mut stream = TcpStream::connect(at).await.ok()?;
        let mut framed = u16::try_from(asked.len()).unwrap().to_be_bytes().to_vec();
        framed.extend_from_slice(asked);
        stream.write_all(&framed).await.ok()?;
        let length = stream.read_u16().await.ok()?;
        let mut answer = vec![0; usize::from(length)];
        stream.read_exact(&mut answer).await.ok()?;
        Message::from_vec(&answer).ok()
    }

    /// A conversation whose peer asks and never reads its answers gives its
    /// place back once an answer cannot be written for TCP_IDLE: with one
    /// place, a second peer is answered within that bound.
    #[tokio::test]
    async fn a_peer_that_never_reads_gives_its_place_back_within_the_idle_bound() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let (_keep, current) = watch::channel(Arc::new(authority()));
        let stop = CancellationToken::new();
        tokio::spawn(streams_of(listener, current, stop.clone(), 1));
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.set_recv_buffer_size(4096).unwrap();
        let (_unread, mut asking) = socket.connect(at).await.unwrap().into_split();
        let asked = question("many.example.test.", RecordType::A, None);
        let mut framed = u16::try_from(asked.len()).unwrap().to_be_bytes().to_vec();
        framed.extend_from_slice(&asked);
        let writer = tokio::spawn(async move { while asking.write_all(&framed).await.is_ok() {} });
        // The peer holds the one place, its answers unread.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let began = tokio::time::Instant::now();
        let answered = loop {
            if let Ok(Some(answer)) =
                tokio::time::timeout(Duration::from_secs(1), asked_over_tcp(at, &asked)).await
            {
                break Some(answer);
            }
            if began.elapsed() > TCP_IDLE * 3 {
                break None;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        let answered =
            answered.expect("a second peer is answered once the first gives its place back");
        assert_eq!(answered.answers.len(), 60);
        assert!(
            began.elapsed() < TCP_IDLE * 2,
            "within the bound: {:?}",
            began.elapsed()
        );
        tokio::time::timeout(Duration::from_secs(5), writer)
            .await
            .expect("the first peer's writes fail once its connection is closed")
            .unwrap();
        stop.cancel();
    }

    #[test]
    fn a_long_answer_over_udp_is_cut_unless_edns_makes_room() {
        let plain = reply(
            &question("many.example.test.", RecordType::A, None),
            Transport::Udp,
        );
        assert!(plain.metadata.truncation);
        assert!(plain.answers.is_empty());
        assert_eq!(plain.queries.len(), 1);
        let roomy = reply(
            &question("many.example.test.", RecordType::A, Some(edns(4096, 0))),
            Transport::Udp,
        );
        assert!(!roomy.metadata.truncation);
        assert_eq!(roomy.answers.len(), 60);
        assert_eq!(roomy.edns.unwrap().max_payload(), MOST_UDP);
        let streamed = reply(
            &question("many.example.test.", RecordType::A, None),
            Transport::Tcp,
        );
        assert!(!streamed.metadata.truncation);
        assert!(streamed.metadata.authoritative);
        assert_eq!(streamed.answers.len(), 60);
    }

    #[test]
    fn a_long_text_is_split_into_strings() {
        let answered = reply(
            &question("long.example.test.", RecordType::TXT, None),
            Transport::Tcp,
        );
        let RData::TXT(text) = &answered.answers[0].data else {
            panic!("not a text");
        };
        let lengths: Vec<usize> = text.txt_data.iter().map(|string| string.len()).collect();
        assert_eq!(lengths, vec![255, 45]);
    }

    #[test]
    fn what_it_does_not_serve_is_refused_or_not_implemented() {
        let transfer = reply(
            &question("example.test.", RecordType::AXFR, None),
            Transport::Tcp,
        );
        assert_eq!(transfer.metadata.response_code, ResponseCode::Refused);
        let mut chaos = Message::query();
        let mut query = Query::query(Name::from_ascii("example.test.").unwrap(), RecordType::A);
        query.set_query_class(DNSClass::CH);
        chaos.add_query(query);
        let chaos = reply(&chaos.to_vec().unwrap(), Transport::Udp);
        assert_eq!(chaos.metadata.response_code, ResponseCode::Refused);
        let mut update = Message::query();
        update.metadata.op_code = OpCode::Update;
        let update = reply(&update.to_vec().unwrap(), Transport::Udp);
        assert_eq!(update.metadata.response_code, ResponseCode::NotImp);
        let newer = reply(
            &question("example.test.", RecordType::A, Some(edns(1232, 1))),
            Transport::Udp,
        );
        assert_eq!(
            u16::from(newer.metadata.response_code),
            u16::from(ResponseCode::BADVERS)
        );
    }

    #[test]
    fn a_broken_question_is_a_format_error_and_an_answer_is_ignored() {
        let mut broken = question("example.test.", RecordType::A, None);
        broken.truncate(broken.len() - 3);
        let refused = reply(&broken, Transport::Udp);
        assert_eq!(refused.metadata.response_code, ResponseCode::FormErr);
        assert!(respond(&authority(), &broken[..4], Transport::Udp).is_none());
        let mut answer = Message::response(7, OpCode::Query);
        answer.add_query(Query::query(
            Name::from_ascii("example.test.").unwrap(),
            RecordType::A,
        ));
        assert!(respond(&authority(), &answer.to_vec().unwrap(), Transport::Udp).is_none());
    }
}
