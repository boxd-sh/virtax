use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use http::{Request, Response, StatusCode};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

/// What a VM may write to storage with.
pub const WRITING: &str = "https://www.googleapis.com/auth/devstorage.read_write";

/// A Google Cloud VM's metadata server as its documents say it: every
/// request must carry `Metadata-Flavor: Google`, and every answer does; the
/// service account's scopes, and a token for it, a new one at each read,
/// each lasting `lasting`.
pub struct GoogleMetadata {
    at: SocketAddr,
    shared: Arc<Shared>,
    task: JoinHandle<()>,
}

struct Shared {
    lasting: Duration,
    scopes: Mutex<String>,
    issued: AtomicU64,
    refused: AtomicU64,
    /// Every request answered 503.
    down: std::sync::atomic::AtomicBool,
    /// Each read gives the token of the last one.
    same: std::sync::atomic::AtomicBool,
    asked: AtomicU64,
}

impl Drop for GoogleMetadata {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The token of the `n`th read.
#[must_use]
pub fn google_token(n: u64) -> String {
    format!("google-token-{n}")
}

impl GoogleMetadata {
    /// # Errors
    ///
    /// When no port can be bound.
    pub async fn start(lasting: Duration) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let at = listener.local_addr()?;
        let shared = Arc::new(Shared {
            lasting,
            scopes: Mutex::new(format!(
                "{WRITING}\nhttps://www.googleapis.com/auth/logging.write\n"
            )),
            issued: AtomicU64::new(0),
            refused: AtomicU64::new(0),
            down: std::sync::atomic::AtomicBool::new(false),
            same: std::sync::atomic::AtomicBool::new(false),
            asked: AtomicU64::new(0),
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

    /// The service account's scopes from now on, one a line.
    pub fn scopes(&self, scopes: &str) {
        *self
            .shared
            .scopes
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = scopes.to_owned();
    }

    /// Every request answered 503 from now on, or no longer.
    pub fn down(&self, down: bool) {
        self.shared.down.store(down, Ordering::Relaxed);
    }

    /// Each read gives the token of the read before from now on, or no
    /// longer.
    pub fn same(&self, same: bool) {
        self.shared.same.store(same, Ordering::Relaxed);
    }

    /// How many times the token was asked for, answered or not.
    #[must_use]
    pub fn asked(&self) -> u64 {
        self.shared.asked.load(Ordering::Relaxed)
    }

    /// How many tokens it gave, and how many requests it refused for want
    /// of the header.
    #[must_use]
    pub fn counts(&self) -> (u64, u64) {
        (
            self.shared.issued.load(Ordering::Relaxed),
            self.shared.refused.load(Ordering::Relaxed),
        )
    }
}

fn flavoured(status: StatusCode, body: String) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::from(body)));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert("Metadata-Flavor", http::HeaderValue::from_static("Google"));
    response
}

fn answer(shared: &Shared, request: &Request<Incoming>) -> Response<Full<Bytes>> {
    if request
        .headers()
        .get("Metadata-Flavor")
        .is_none_or(|flavor| flavor != "Google")
    {
        shared.refused.fetch_add(1, Ordering::Relaxed);
        return flavoured(StatusCode::FORBIDDEN, String::new());
    }
    let token =
        request.uri().path() == "/computeMetadata/v1/instance/service-accounts/default/token";
    if token {
        shared.asked.fetch_add(1, Ordering::Relaxed);
    }
    if shared.down.load(Ordering::Relaxed) {
        return flavoured(StatusCode::SERVICE_UNAVAILABLE, String::new());
    }
    match request.uri().path() {
        "/computeMetadata/v1/instance/service-accounts/default/token" => {
            let n = match shared.same.load(Ordering::Relaxed) {
                true => shared.issued.load(Ordering::Relaxed).max(1),
                false => shared.issued.fetch_add(1, Ordering::Relaxed) + 1,
            };
            flavoured(
                StatusCode::OK,
                format!(
                    r#"{{"access_token":"{}","expires_in":{},"token_type":"Bearer"}}"#,
                    google_token(n),
                    shared.lasting.as_secs()
                ),
            )
        }
        "/computeMetadata/v1/instance/service-accounts/default/scopes" => flavoured(
            StatusCode::OK,
            shared
                .scopes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        ),
        _ => flavoured(StatusCode::NOT_FOUND, String::new()),
    }
}
