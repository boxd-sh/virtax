use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::time::Duration;

use hickory_proto::op::{Message, Query, ResponseCode};
use hickory_proto::rr::{Name, RData, RecordType};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use virtax_program::testing::{Running, loopback};

const PATIENCE: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(100);

fn state(address: &str) -> String {
    format!(
        r#"
        [[zones]]
        id = "z1"
        domain = "example.test"
        name-servers = ["ns1.example.test"]
        records = [
            {{ name = "app.example.test", kind = "a", values = ["{address}"], ttl = 60 }},
            {{ name = "www.example.test", kind = "cname", values = ["app.example.test"], ttl = 60 }},
            {{ name = "*.preview.example.test", kind = "a", values = ["198.51.100.20"], ttl = 60 }},
        ]
        "#
    )
}

fn question(name: &str, kind: RecordType) -> Vec<u8> {
    let mut message = Message::query();
    message.add_query(Query::query(Name::from_ascii(name).expect("a name"), kind));
    message.to_vec().expect("a question can be written")
}

async fn over_udp(at: SocketAddr, name: &str, kind: RecordType) -> Option<Message> {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("a socket");
    socket.send_to(&question(name, kind), at).await.ok()?;
    let mut buffer = vec![0; 4096];
    let length = tokio::time::timeout(PAUSE, socket.recv(&mut buffer))
        .await
        .ok()?
        .ok()?;
    Some(Message::from_vec(&buffer[..length]).expect("an answer in DNS"))
}

async fn over_tcp(at: SocketAddr, name: &str, kind: RecordType) -> Message {
    let mut stream = TcpStream::connect(at).await.expect("a connection");
    for _ in 0..2 {
        let asked = question(name, kind);
        let length = u16::try_from(asked.len()).expect("a short question");
        stream
            .write_all(&length.to_be_bytes())
            .await
            .expect("the question is sent");
        stream
            .write_all(&asked)
            .await
            .expect("the question is sent");
    }
    let mut last = None;
    for _ in 0..2 {
        let length = stream.read_u16().await.expect("an answer");
        let mut answer = vec![0; usize::from(length)];
        stream.read_exact(&mut answer).await.expect("an answer");
        last = Some(Message::from_vec(&answer).expect("an answer in DNS"));
    }
    last.expect("an answer")
}

async fn address_of(running: &mut Running, at: SocketAddr, name: &str) -> String {
    let started = tokio::time::Instant::now();
    loop {
        assert!(running.exited().is_none(), "the ingress node stopped");
        assert!(started.elapsed() < PATIENCE, "no answer from {at}");
        if let Some(answer) = over_udp(at, name, RecordType::A).await
            && let Some(RData::A(address)) = answer.answers.last().map(|record| &record.data)
        {
            return address.to_string();
        }
        tokio::time::sleep(PAUSE).await;
    }
}

fn write(path: &Path, text: &str) {
    let written = path.with_extension("new");
    std::fs::write(&written, text).expect("the state is written");
    std::fs::rename(&written, path).expect("the state is replaced");
}

#[tokio::test]
async fn answers_for_its_zones_over_udp_and_tcp_and_follows_the_state() {
    let directory = tempfile::tempdir().unwrap();
    let address = loopback();
    let listener = loopback();
    let config = directory.path().join("ingress.toml");
    std::fs::write(
        &config,
        format!(
            r#"
            [common]
            controls = [{{ name = "ctl-0", at = "127.0.0.1" }}]
            kek = "kek"
            node_key = "node key"

            [own]
            name = "ingress-0"
            at = "{address}"
            listen = "{address}"
            addresses = []
            dns = {{ address = "{listener}", name = "ns1.example.test" }}
            "#
        ),
    )
    .unwrap();
    let state_file = directory.path().join("state.toml");
    write(&state_file, &state("198.51.100.7"));
    let mut running = Running::start(
        env!("CARGO_BIN_EXE_virtax-ingress"),
        &[
            "--config",
            config.to_str().unwrap(),
            "--state",
            state_file.to_str().unwrap(),
        ],
    );
    let at = SocketAddr::new(listener.into(), 53);

    assert_eq!(
        address_of(&mut running, at, "app.example.test.").await,
        "198.51.100.7"
    );
    let aliased = over_udp(at, "WWW.example.test.", RecordType::A)
        .await
        .unwrap();
    assert!(aliased.metadata.authoritative);
    let kinds: Vec<RecordType> = aliased
        .answers
        .iter()
        .map(|record| record.record_type())
        .collect();
    assert_eq!(kinds, vec![RecordType::CNAME, RecordType::A]);

    let wild = over_udp(at, "branch.preview.example.test.", RecordType::A)
        .await
        .unwrap();
    assert_eq!(wild.answers.len(), 1);
    assert_eq!(
        wild.answers[0].name.to_string(),
        "branch.preview.example.test."
    );
    assert_eq!(wild.answers[0].data.to_string(), "198.51.100.20");

    let missing = over_tcp(at, "nothing.example.test.", RecordType::A).await;
    assert_eq!(missing.metadata.response_code, ResponseCode::NXDomain);
    assert_eq!(missing.authorities[0].record_type(), RecordType::SOA);
    let servers = over_tcp(at, "example.test.", RecordType::NS).await;
    assert_eq!(servers.answers[0].data.to_string(), "ns1.example.test.");
    let elsewhere = over_udp(at, "example.com.", RecordType::A).await.unwrap();
    assert_eq!(elsewhere.metadata.response_code, ResponseCode::Refused);

    write(&state_file, &state("198.51.100.9"));
    let started = tokio::time::Instant::now();
    while address_of(&mut running, at, "app.example.test.").await != "198.51.100.9" {
        assert!(started.elapsed() < PATIENCE, "the answer did not change");
        tokio::time::sleep(PAUSE).await;
    }

    assert!(running.stop().await.success());
}
