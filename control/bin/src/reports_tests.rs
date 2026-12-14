use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::time::Instant;
use virtax_cluster::configuration::UsageReports;
use virtax_control_api::usage_reports::Because;
use virtax_license::{At, ClusterId, Keys, Licensed, Rejection};

use super::{EVERY, Held, Said, Schedule, Unsent, because, post, receiver};

fn client() -> reqwest::Client {
    let _ = rustls::crypto::ring::default_provider().install_default();
    super::client()
}

fn cluster() -> Option<ClusterId> {
    Some("00112233445566778899aabbccddeeff".parse().expect("an id"))
}

fn held(cluster: Option<ClusterId>) -> Held {
    Held {
        cluster,
        text: None,
    }
}

fn vector(text: &str) -> Licensed {
    Keys::DEBUG.licensed(Some(text), None, At(4_200_000_000))
}

#[test]
fn reports_are_off_only_while_the_configuration_says_so_and_a_license_allows_it() {
    let opt_out = vector(include_str!("../../license/tests/vectors/opt-out.txt"));
    let without = vector(include_str!("../../license/tests/vectors/no-features.txt"));
    assert!(matches!(opt_out, Licensed::Expired(_)));
    let cases = [
        (
            None,
            &opt_out,
            UsageReports::TurnedOff,
            Because::NoClusterId,
        ),
        (
            cluster(),
            &opt_out,
            UsageReports::Sent,
            Because::NotTurnedOff,
        ),
        (
            cluster(),
            &opt_out,
            UsageReports::TurnedOff,
            Because::TurnedOff,
        ),
        (
            cluster(),
            &without,
            UsageReports::TurnedOff,
            Because::NoOptOut,
        ),
        (
            cluster(),
            &Licensed::None,
            UsageReports::TurnedOff,
            Because::NoOptOut,
        ),
        (
            cluster(),
            &Licensed::Rejected(Rejection::UnknownKey),
            UsageReports::TurnedOff,
            Because::NoOptOut,
        ),
    ];
    for (id, licensed, configured, expected) in cases {
        assert_eq!(because(&held(id), licensed, configured), expected);
    }
}

#[test]
fn the_first_report_goes_an_hour_and_a_part_after_leading_began_then_every_hour() {
    let began = Instant::now();
    let part = Duration::from_secs(1234);
    let mut schedule = Schedule::default();
    assert!(!schedule.due(true, began, part));
    assert!(!schedule.due(true, began + EVERY + part - Duration::from_secs(1), part));
    assert!(schedule.due(true, began + EVERY + part, part));
    assert!(!schedule.due(true, began + EVERY + part + Duration::from_secs(1), part));
    assert!(schedule.due(true, began + EVERY * 2 + part, part));
}

#[test]
fn a_node_that_leads_again_counts_from_when_it_began_again() {
    let began = Instant::now();
    let part = Duration::ZERO;
    let mut schedule = Schedule::default();
    assert!(!schedule.due(true, began, part));
    assert!(!schedule.due(false, began + EVERY, part));
    let again = began + EVERY + Duration::from_secs(5);
    assert!(!schedule.due(true, again, part));
    assert!(!schedule.due(true, again + EVERY - Duration::from_secs(1), part));
    assert!(schedule.due(true, again + EVERY, part));
}

#[test]
fn a_failure_is_said_at_most_once_a_day() {
    let start = Instant::now();
    let mut said = Said::default();
    assert!(said.again(start));
    assert!(!said.again(start + Duration::from_secs(3600)));
    assert!(!said.again(start + Duration::from_secs(24 * 3600 - 1)));
    assert!(said.again(start + Duration::from_secs(24 * 3600)));
}

#[test]
fn the_receiver_is_boxd_s_unless_the_node_names_another() {
    assert_eq!(
        receiver(None).map(String::from),
        Ok(String::from("https://telemetry.boxd.sh/virtax/v1/report"))
    );
    let other = url::Url::parse("http://127.0.0.1:9000/").expect("a url");
    assert_eq!(
        receiver(Some(&other)).map(String::from),
        Ok(String::from("http://127.0.0.1:9000/virtax/v1/report"))
    );
}

async fn listening() -> (TcpListener, url::Url) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let at = listener.local_addr().expect("an address");
    let to = url::Url::parse(&format!("http://{at}/virtax/v1/report")).expect("a url");
    (listener, to)
}

async fn answering(listener: TcpListener, status: &'static str) -> Vec<u8> {
    let (mut stream, _) = listener.accept().await.expect("a connection");
    let mut read = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        let length = stream.read(&mut buffer).await.expect("read");
        read.extend_from_slice(&buffer[..length]);
        let text = String::from_utf8_lossy(&read).to_string();
        if let Some((head, body)) = text.split_once("\r\n\r\n")
            && let Some(length) = head
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length: ")
                        .map(str::to_owned)
                })
                .and_then(|length| length.trim().parse::<usize>().ok())
            && read.len() - head.len() - 4 >= length
        {
            let _ = body;
            break;
        }
        if length == 0 {
            break;
        }
    }
    let answer = format!("HTTP/1.1 {status}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
    stream.write_all(answer.as_bytes()).await.expect("write");
    read
}

#[tokio::test]
async fn a_report_is_one_gzipped_json_post() {
    let (listener, to) = listening().await;
    let receiving = tokio::spawn(answering(listener, "204 No Content"));
    post(&client(), &to, br#"{"format":1}"#)
        .await
        .expect("sent");
    let read = receiving.await.expect("received");
    let split = read
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("a head");
    let head = String::from_utf8_lossy(&read[..split]).to_ascii_lowercase();
    assert!(
        head.starts_with("post /virtax/v1/report http/1.1"),
        "{head}"
    );
    assert!(head.contains("content-encoding: gzip"), "{head}");
    assert!(head.contains("content-type: application/json"), "{head}");
    let mut json = String::new();
    std::io::Read::read_to_string(
        &mut flate2::read::GzDecoder::new(&read[split + 4..]),
        &mut json,
    )
    .expect("gzip");
    assert_eq!(json, r#"{"format":1}"#);
}

#[tokio::test]
async fn a_receiver_that_refuses_loses_the_report() {
    let (listener, to) = listening().await;
    drop(listener);
    assert!(matches!(
        post(&client(), &to, b"{}").await,
        Err(Unsent::Http(_))
    ));
}

#[tokio::test]
async fn a_receiver_that_answers_an_error_loses_the_report() {
    let (listener, to) = listening().await;
    let receiving = tokio::spawn(answering(listener, "500 Internal Server Error"));
    assert!(matches!(
        post(&client(), &to, b"{}").await,
        Err(Unsent::Http(_))
    ));
    receiving.await.expect("received");
}

#[tokio::test]
async fn a_receiver_that_is_not_there_loses_the_report() {
    let to = url::Url::parse("http://receiver.invalid/virtax/v1/report").expect("a url");
    assert!(matches!(
        post(&client(), &to, b"{}").await,
        Err(Unsent::Http(_))
    ));
}

#[tokio::test]
async fn a_receiver_that_never_answers_is_given_up_after_10_seconds() {
    let (listener, to) = listening().await;
    let holding = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("a connection");
        tokio::time::sleep(Duration::from_secs(60)).await;
        drop(stream);
    });
    let began = std::time::Instant::now();
    assert!(matches!(
        post(&client(), &to, b"{}").await,
        Err(Unsent::Http(_))
    ));
    let took = began.elapsed();
    assert!(
        took >= Duration::from_secs(9) && took < Duration::from_secs(15),
        "{took:?}"
    );
    holding.abort();
}

#[test]
fn a_node_told_another_wait_reports_by_it() {
    let began = Instant::now();
    let every = Duration::from_secs(2);
    let mut schedule = Schedule::every(every);
    assert!(!schedule.due(true, began, Duration::ZERO));
    assert!(schedule.due(true, began + every, Duration::ZERO));
    assert!(schedule.due(true, began + every * 2, Duration::ZERO));
}
