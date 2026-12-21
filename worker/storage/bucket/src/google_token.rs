//! A Google Cloud VM's own token, from its metadata server, for the zonal
//! client's calls: asked at start, kept fresh off the calls' way (at half
//! its life, or five minutes before its end, whichever comes first), and
//! asked again at once when the store refuses the one it was given.
//!
//! The VM's access scopes must let it write to storage: a VM whose scopes do
//! not is refused at start, in words, before any call is made.

use std::net::SocketAddr;
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;
use tokio::sync::Notify;

use crate::zonal::Bearer;

/// Where a Google Cloud VM's metadata server answers
/// (`metadata.google.internal`).
pub const GOOGLE_METADATA: SocketAddr = SocketAddr::new(
    std::net::IpAddr::V4(std::net::Ipv4Addr::new(169, 254, 169, 254)),
    80,
);
const TOKEN_PATH: &str = "/computeMetadata/v1/instance/service-accounts/default/token";
const SCOPES_PATH: &str = "/computeMetadata/v1/instance/service-accounts/default/scopes";
/// Scopes any of which lets the VM read and write objects.
const WRITING_SCOPES: [&str; 3] = [
    "https://www.googleapis.com/auth/devstorage.read_write",
    "https://www.googleapis.com/auth/devstorage.full_control",
    "https://www.googleapis.com/auth/cloud-platform",
];
/// The longest a question to the metadata server may take.
const ASKED: Duration = Duration::from_secs(2);
/// A token is asked for again no later than this before its end.
const EARLY: Duration = Duration::from_secs(5 * 60);
/// After a failed ask, the next one.
const AGAIN: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum NoGoogleToken {
    #[error("the metadata server is out of reach: {0}")]
    Reach(String),
    #[error("the metadata server answered {status} to {asked}")]
    Status { asked: &'static str, status: u16 },
    #[error("the metadata server's answer cannot be read: {0}")]
    Unreadable(String),
    #[error(
        "the VM's access scopes do not let it write to storage: it has {has}; it needs one of devstorage.read_write, devstorage.full_control or cloud-platform"
    )]
    Scopes { has: String },
}

/// A token and when it ends.
#[derive(Clone)]
struct Held {
    token: String,
    ends: Instant,
    asked: Instant,
}

impl Held {
    /// When to ask for the next: at half its life, or `EARLY` before its
    /// end, whichever comes first; a token lasting less than `EARLY` at half
    /// its life; and never within a second of the last ask, so that a token
    /// that lasts nothing is not asked for over and over.
    fn renew_at(&self) -> Instant {
        let life = self.ends.saturating_duration_since(self.asked);
        let half = self.asked + life / 2;
        let early = self
            .ends
            .checked_sub(EARLY)
            .filter(|early| *early > self.asked)
            .unwrap_or(half);
        half.min(early).max(self.asked + Duration::from_secs(1))
    }
}

struct Shared {
    metadata: SocketAddr,
    held: Mutex<Held>,
    /// Woken when a token is renewed.
    renewed: Condvar,
    /// Wakes the renewer at once.
    now: Notify,
}

/// The VM's token, kept fresh while a client holds it.
pub struct MetadataToken {
    shared: Arc<Shared>,
}

#[derive(serde::Deserialize)]
struct Answer {
    access_token: String,
    expires_in: u64,
}

impl MetadataToken {
    /// Asks the metadata server at `metadata` for the VM's scopes and its
    /// first token, then keeps it fresh on a thread of its own until the
    /// token is dropped.
    ///
    /// # Errors
    ///
    /// When the metadata server cannot be reached or read, or the VM's
    /// scopes do not let it write to storage.
    pub fn start(metadata: SocketAddr) -> Result<Arc<Self>, NoGoogleToken> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| NoGoogleToken::Reach(error.to_string()))?;
        let held = runtime.block_on(async {
            scopes(metadata).await?;
            ask_token(metadata).await
        })?;
        let shared = Arc::new(Shared {
            metadata,
            held: Mutex::new(held),
            renewed: Condvar::new(),
            now: Notify::new(),
        });
        let renewing = Arc::downgrade(&shared);
        std::thread::Builder::new()
            .name(String::from("google-token"))
            .spawn(move || runtime.block_on(renew(renewing)))
            .map_err(|error| NoGoogleToken::Reach(error.to_string()))?;
        Ok(Arc::new(Self { shared }))
    }

    fn held(&self) -> std::sync::MutexGuard<'_, Held> {
        self.shared
            .held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for MetadataToken {
    fn drop(&mut self) {
        self.shared.now.notify_one();
    }
}

impl Bearer for MetadataToken {
    fn token(&self) -> Option<String> {
        Some(self.held().token.clone())
    }

    /// The store refused `token`: a new one is asked for at once, and this
    /// waits for it a short while, so that the call asked again carries it.
    fn refused(&self, token: &str) {
        let held = self.held();
        if held.token != token {
            return;
        }
        self.shared.now.notify_one();
        let _ = self
            .shared
            .renewed
            .wait_timeout_while(held, ASKED, |held| held.token == token);
    }
}

/// Keeps the token fresh until no one holds it: the token's drop wakes it to
/// end.
async fn renew(shared: Weak<Shared>) {
    loop {
        let Some(strong) = shared.upgrade() else {
            return;
        };
        let at = strong
            .held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .renew_at();
        tokio::select! {
            () = tokio::time::sleep_until(tokio::time::Instant::from_std(at)) => {}
            () = strong.now.notified() => {}
        }
        // Only this renewer holds it: the token is gone.
        if Arc::strong_count(&strong) == 1 {
            return;
        }
        match ask_token(strong.metadata).await {
            Ok(held) => {
                *strong.held.lock().unwrap_or_else(PoisonError::into_inner) = held;
                strong.renewed.notify_all();
            }
            Err(error) => {
                tracing::warn!(%error, "the VM's token was not renewed; the last is used while it lasts");
                drop(strong);
                tokio::time::sleep(AGAIN).await;
            }
        }
    }
}

async fn ask_token(metadata: SocketAddr) -> Result<Held, NoGoogleToken> {
    let asked = Instant::now();
    let body = ask(metadata, TOKEN_PATH, "the token").await?;
    let answer: Answer = serde_json::from_slice(&body)
        .map_err(|error| NoGoogleToken::Unreadable(error.to_string()))?;
    Ok(Held {
        token: answer.access_token,
        ends: asked + Duration::from_secs(answer.expires_in),
        asked,
    })
}

/// The VM's scopes, refused where none lets it write to storage.
async fn scopes(metadata: SocketAddr) -> Result<(), NoGoogleToken> {
    let body = ask(metadata, SCOPES_PATH, "the scopes").await?;
    let has = String::from_utf8_lossy(&body);
    match has
        .lines()
        .map(str::trim)
        .any(|scope| WRITING_SCOPES.contains(&scope))
    {
        true => Ok(()),
        false => Err(NoGoogleToken::Scopes {
            has: has.lines().map(str::trim).collect::<Vec<_>>().join(", "),
        }),
    }
}

/// A GET of the metadata server, with the header it asks of every request,
/// answered only by one that says it is Google's.
async fn ask(at: SocketAddr, path: &str, asked: &'static str) -> Result<Bytes, NoGoogleToken> {
    tokio::time::timeout(ASKED, async {
        let stream = TcpStream::connect(at)
            .await
            .map_err(|error| NoGoogleToken::Reach(error.to_string()))?;
        let (mut send, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|error| NoGoogleToken::Reach(error.to_string()))?;
        tokio::spawn(async move {
            let _ = connection.await;
        });
        let request = http::Request::builder()
            .method(http::Method::GET)
            .uri(path)
            .header(http::header::HOST, "metadata.google.internal")
            .header("Metadata-Flavor", "Google")
            .body(Full::new(Bytes::new()))
            .map_err(|error| NoGoogleToken::Unreadable(error.to_string()))?;
        let response = send
            .send_request(request)
            .await
            .map_err(|error| NoGoogleToken::Reach(error.to_string()))?;
        let status = response.status();
        if !status.is_success() {
            return Err(NoGoogleToken::Status {
                asked,
                status: status.as_u16(),
            });
        }
        if response
            .headers()
            .get("Metadata-Flavor")
            .is_none_or(|flavor| flavor != "Google")
        {
            return Err(NoGoogleToken::Unreadable(String::from(
                "the answer does not say it is Google's metadata server",
            )));
        }
        Ok(response
            .into_body()
            .collect()
            .await
            .map_err(|error| NoGoogleToken::Reach(error.to_string()))?
            .to_bytes())
    })
    .await
    .map_err(|_| NoGoogleToken::Reach(String::from("no answer in time")))?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(life: Duration) -> Held {
        let asked = Instant::now();
        Held {
            token: String::new(),
            ends: asked + life,
            asked,
        }
    }

    /// An hour's or a quarter hour's token at half its life; eight minutes'
    /// five minutes before its end, which comes first; one shorter than five
    /// minutes at half its life; one that lasts nothing a second after it
    /// was asked.
    #[test]
    fn a_token_is_renewed_at_half_its_life_or_five_minutes_before_its_end() {
        for (life, after) in [
            (3600, 1800),
            (900, 450),
            (480, 180),
            (240, 120),
            (4, 2),
            (0, 1),
        ] {
            let held = held(Duration::from_secs(life));
            assert_eq!(
                held.renew_at() - held.asked,
                Duration::from_secs(after),
                "{life}"
            );
        }
    }
}
