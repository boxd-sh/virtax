use std::net::SocketAddr;
use std::time::Duration;

use bytes::Bytes;
use virtax_bucket::{
    Addressing, Client, Condition, Config, Credentials, Deadlines, Endpoint, Error, Key, Provider,
    Range, Secret, Service, Wire,
};
use virtax_bucket_store::{ACCESS_KEY, MOST_PARTS, SECRET_KEY, Store};

const BUCKET: &str = "pool--euc1-az1--x-s3";
const REGION: &str = "eu-central-1";

fn zonal() -> Endpoint {
    Endpoint::zonal(BUCKET, REGION).expect("a directory bucket's name")
}

/// A client of a directory bucket by its own names, reaching the store on the
/// loopback: the zonal host signed for and sent, only the address changed.
async fn express(store: &Store, service: Service, addressing: Addressing) -> Result<Client, Error> {
    let domain = zonal().host;
    let (at, task) = store.serve_named(Some(&domain)).await.expect("served");
    std::mem::forget(task);
    connect(at, service, addressing).await
}

async fn connect(
    at: SocketAddr,
    service: Service,
    addressing: Addressing,
) -> Result<Client, Error> {
    Client::connect(Config {
        endpoint: Endpoint {
            port: 80,
            address: Some(at),
            ..zonal()
        },
        bucket: BUCKET.to_owned(),
        region: REGION.to_owned(),
        addressing,
        service,
        credentials: Provider::fixed(Credentials {
            access_key: ACCESS_KEY.to_owned(),
            secret: Secret::new(SECRET_KEY.to_owned()),
            token: None,
        }),
        wire: Wire::Plain,
        deadlines: Deadlines {
            connect: Duration::from_secs(2),
            first_byte: Duration::from_secs(2),
            stall: Duration::from_secs(2),
            ..Deadlines::default()
        },
    })
    .await
}

fn key(text: &str) -> Key {
    Key::new(text).expect("a key")
}

#[test]
fn a_directory_bucket_s_zonal_endpoint_comes_from_its_name() {
    assert_eq!(
        zonal().host,
        "s3express-euc1-az1.eu-central-1.amazonaws.com"
    );
    assert_eq!(zonal().port, 443);
    assert!(Endpoint::zonal("plain-bucket", REGION).is_err());
    assert!(Endpoint::zonal("pool----x-s3", REGION).is_err());
}

#[tokio::test]
async fn a_directory_bucket_is_reached_by_its_name_in_the_host_only() {
    let store = Store::directory(Duration::from_secs(300));
    assert!(matches!(
        express(&store, Service::S3Express, Addressing::Path).await,
        Err(Error::Request(_))
    ));
}

#[tokio::test]
async fn every_request_goes_in_a_session_and_none_without_one() {
    let store = Store::directory(Duration::from_secs(300));
    let client = express(&store, Service::S3Express, Addressing::VirtualHosted)
        .await
        .expect("a session");
    client
        .put(
            &key("x"),
            Bytes::from_static(b"in a session"),
            &Condition::IfAbsent,
        )
        .await
        .expect("written under the session's key and token");
    let mut into = [0u8; 12];
    client
        .get(
            &key("x"),
            Range::new(0, 12.try_into().expect("not 0")),
            &mut into,
        )
        .await
        .expect("read");
    assert_eq!(&into, b"in a session");
    assert_eq!(store.sessions_made(), 1);
    let unsessioned = express(&store, Service::S3, Addressing::VirtualHosted)
        .await
        .expect("a client signing for s3");
    let refused = unsessioned.head(&key("x")).await;
    assert!(
        matches!(refused, Err(Error::Status { status: 403, .. })),
        "{refused:?}"
    );
}

#[tokio::test]
async fn a_session_is_renewed_before_it_ends() {
    let store = Store::directory(Duration::from_secs(2));
    let client = express(&store, Service::S3Express, Addressing::VirtualHosted)
        .await
        .expect("a session");
    let started = std::time::Instant::now();
    let mut n = 0;
    while started.elapsed() < Duration::from_secs(5) {
        client
            .put(
                &key(&format!("k/{n}")),
                Bytes::from_static(b"x"),
                &Condition::Always,
            )
            .await
            .expect("every write in a session that has not ended");
        n += 1;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        store.sessions_made() >= 3,
        "{} sessions",
        store.sessions_made()
    );
}

#[tokio::test]
async fn an_append_goes_at_the_object_s_size_and_keeps_its_rules() {
    let store = Store::directory(Duration::from_secs(300));
    let client = express(&store, Service::S3Express, Addressing::VirtualHosted)
        .await
        .expect("a session");
    client
        .append(&key("log"), 0, Bytes::from_static(b"abc"))
        .await
        .expect("began");
    let tag = client
        .append(&key("log"), 3, Bytes::from_static(b"def"))
        .await
        .expect("added");
    assert!(matches!(
        client
            .append(&key("log"), 3, Bytes::from_static(b"x"))
            .await,
        Err(Error::WrongOffset)
    ));
    assert!(matches!(
        client.append(&key("log"), 6, Bytes::new()).await,
        Err(Error::Status { status: 400, .. })
    ));
    assert_eq!(store.object("log").as_deref(), Some(&b"abcdef"[..]));
    let head = client
        .head(&key("log"))
        .await
        .expect("a head")
        .expect("there");
    assert_eq!((head.size, head.etag), (6, Some(tag)));
}

#[tokio::test]
async fn an_object_takes_at_most_its_parts_in_appends() {
    let store = Store::directory(Duration::from_secs(300));
    let client = express(&store, Service::S3Express, Addressing::VirtualHosted)
        .await
        .expect("a session");
    client
        .put(&key("log"), Bytes::from_static(b"0"), &Condition::Always)
        .await
        .expect("written");
    for offset in 1..u64::from(MOST_PARTS) {
        client
            .append(&key("log"), offset, Bytes::from_static(b"1"))
            .await
            .expect("appended");
    }
    assert!(matches!(
        client
            .append(&key("log"), u64::from(MOST_PARTS), Bytes::from_static(b"1"))
            .await,
        Err(Error::TooManyParts)
    ));
}

#[tokio::test]
async fn a_general_purpose_bucket_does_not_append() {
    let store = Store::new();
    let (at, task) = store.serve().await.expect("served");
    std::mem::forget(task);
    let client = Client::connect(Config {
        endpoint: Endpoint {
            host: at.ip().to_string(),
            port: at.port(),
            address: None,
        },
        bucket: "bucket".to_owned(),
        region: REGION.to_owned(),
        addressing: Addressing::Path,
        service: Service::S3,
        credentials: Provider::fixed(Credentials {
            access_key: ACCESS_KEY.to_owned(),
            secret: Secret::new(SECRET_KEY.to_owned()),
            token: None,
        }),
        wire: Wire::Plain,
        deadlines: Deadlines::default(),
    })
    .await
    .expect("connected");
    assert!(matches!(
        client
            .append(&key("log"), 0, Bytes::from_static(b"a"))
            .await,
        Err(Error::Unsupported(_))
    ));
}
