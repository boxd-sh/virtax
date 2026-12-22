use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use bytes::Bytes;
use http::{Request, Response, StatusCode};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

/// The role the fake metadata service names.
pub const ROLE: &str = "virtax-test-role";
const TOKEN: &str = "metadata-token";

/// An EC2 metadata service of IMDSv2 as its documents say it: a token by
/// `PUT /latest/api/token` with a TTL header, then the role and its
/// credentials only with that token; each credentials document lasting
/// `lasting`, and a new key from each read when `rotating`.
pub struct Metadata {
    at: SocketAddr,
    shared: Arc<Shared>,
    task: JoinHandle<()>,
}

struct Shared {
    lasting: Duration,
    rotating: AtomicBool,
    generation: AtomicU64,
    read: AtomicU64,
    refused: AtomicU64,
}

impl Drop for Metadata {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The key of generation `n`, as the store must be told to take it.
#[must_use]
pub fn key_of(generation: u64) -> (String, String) {
    (
        format!("ASIAHOST{generation}"),
        format!("host-secret-{generation}"),
    )
}

impl Metadata {
    /// # Errors
    ///
    /// When no port can be bound.
    pub async fn start(lasting: Duration) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let at = listener.local_addr()?;
        let shared = Arc::new(Shared {
            lasting,
            rotating: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            read: AtomicU64::new(0),
            refused: AtomicU64::new(0),
        });
        let serving = Arc::clone(&shared);
        let task = tokio::spawn(async move {
            loop {
                let Ok((socket, _)) = listener.accept().await else {
                    continue;
                };
                let _ = socket.set_nodelay(true);
                let shared = Arc::clone(&serving);
                tokio::spawn(async move {
                    let service = service_fn(move |request| {
                        let shared = Arc::clone(&shared);
                        async move { Ok::<_, std::convert::Infallible>(answer(&shared, &request)) }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(socket), service)
                        .await;
                });
            }
        });
        Ok(Self { at, shared, task })
    }

    #[must_use]
    pub const fn at(&self) -> SocketAddr {
        self.at
    }

    /// A new key from each read of the credentials from now on.
    pub fn rotate(&self, rotating: bool) {
        self.shared.rotating.store(rotating, Ordering::Relaxed);
    }

    /// How many times the credentials were read, and how many requests were
    /// refused for want of a token.
    #[must_use]
    pub fn counts(&self) -> (u64, u64) {
        (
            self.shared.read.load(Ordering::Relaxed),
            self.shared.refused.load(Ordering::Relaxed),
        )
    }
}

fn plain(status: StatusCode, body: String) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::from(body)));
    *response.status_mut() = status;
    response
}

fn answer(shared: &Shared, request: &Request<Incoming>) -> Response<Full<Bytes>> {
    let path = request.uri().path();
    if request.method() == http::Method::PUT && path == "/latest/api/token" {
        return match request
            .headers()
            .get("x-aws-ec2-metadata-token-ttl-seconds")
        {
            Some(_) => plain(StatusCode::OK, TOKEN.to_owned()),
            None => plain(StatusCode::BAD_REQUEST, String::new()),
        };
    }
    let token = request
        .headers()
        .get("x-aws-ec2-metadata-token")
        .and_then(|token| token.to_str().ok());
    if token != Some(TOKEN) {
        shared.refused.fetch_add(1, Ordering::Relaxed);
        return plain(StatusCode::UNAUTHORIZED, String::new());
    }
    let role_path = format!("/latest/meta-data/iam/security-credentials/{ROLE}");
    match path {
        "/latest/meta-data/iam/security-credentials/" => plain(StatusCode::OK, ROLE.to_owned()),
        _ if path == role_path => {
            shared.read.fetch_add(1, Ordering::Relaxed);
            let generation = match shared.rotating.load(Ordering::Relaxed) {
                true => shared.generation.fetch_add(1, Ordering::Relaxed) + 1,
                false => shared.generation.load(Ordering::Relaxed),
            };
            let (access, secret) = key_of(generation);
            let expiration = jiff::Timestamp::now()
                + jiff::SignedDuration::try_from(shared.lasting)
                    .unwrap_or(jiff::SignedDuration::ZERO);
            plain(
                StatusCode::OK,
                format!(
                    r#"{{"Code":"Success","LastUpdated":"{}","Type":"AWS-HMAC","AccessKeyId":"{access}","SecretAccessKey":"{secret}","Token":"host-token-{generation}","Expiration":"{}"}}"#,
                    jiff::Timestamp::now().strftime("%Y-%m-%dT%H:%M:%SZ"),
                    expiration.strftime("%Y-%m-%dT%H:%M:%SZ"),
                ),
            )
        }
        _ => plain(StatusCode::NOT_FOUND, String::new()),
    }
}
