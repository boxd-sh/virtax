use std::io;
use std::num::NonZeroU64;
use std::pin::Pin;
use std::sync::{Arc, PoisonError};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::{Instant, Sleep, sleep};

use crate::proxy::Shared;

/// Bytes a second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rate(NonZeroU64);

impl Rate {
    #[must_use]
    pub const fn bytes_per_second(bytes: NonZeroU64) -> Self {
        Self(bytes)
    }

    #[must_use]
    pub const fn mib_per_second(mib: NonZeroU64) -> Self {
        Self(mib.saturating_mul(NonZeroU64::new(1 << 20).expect("not 0")))
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0.get()
    }
}

/// Room to send what one write may carry in a hundredth of a second, and never
/// less than one TLS record.
const LEAST_BURST: f64 = 16_384.0;

pub(crate) struct Bucket {
    rate: f64,
    burst: f64,
    tokens: f64,
    at: Instant,
}

impl Bucket {
    #[expect(clippy::cast_precision_loss, reason = "rates far below 2^53")]
    pub(crate) fn new(rate: Rate) -> Self {
        let rate = rate.get() as f64;
        let burst = (rate / 100.0).max(LEAST_BURST);
        Self {
            rate,
            burst,
            tokens: burst,
            at: Instant::now(),
        }
    }

    fn refill(&mut self, now: Instant) -> f64 {
        let gained = now.saturating_duration_since(self.at).as_secs_f64() * self.rate;
        self.tokens = (self.tokens + gained).min(self.burst);
        self.at = now;
        self.tokens
    }

    fn wait(&self) -> Duration {
        Duration::from_secs_f64((1.0 - self.tokens).max(0.0) / self.rate)
    }

    #[expect(clippy::cast_precision_loss, reason = "a write is far below 2^53")]
    fn take(&mut self, sent: usize) {
        self.tokens -= sent as f64;
    }
}

enum Room {
    Up(usize),
    Wait(Duration),
}

/// A stream whose writes keep to its own bucket and to the proxy's.
pub(crate) struct Shaped<S> {
    inner: S,
    own: Option<Bucket>,
    shared: Arc<Shared>,
    sleep: Option<Pin<Box<Sleep>>>,
}

impl<S> Shaped<S> {
    pub(crate) fn new(inner: S, own: Option<Bucket>, shared: Arc<Shared>) -> Self {
        Self {
            inner,
            own,
            shared,
            sleep: None,
        }
    }

    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "tokens are at least 1 and at most a burst here"
    )]
    fn room(&mut self, want: usize) -> Room {
        let now = Instant::now();
        let mut up = want;
        let mut wait = Duration::ZERO;
        let mut weigh = |bucket: &mut Bucket| {
            let tokens = bucket.refill(now);
            match tokens >= 1.0 {
                true => up = up.min(tokens as usize),
                false => wait = wait.max(bucket.wait()),
            }
        };
        if let Some(own) = self.own.as_mut() {
            weigh(own);
        }
        if let Some(all) = self
            .shared
            .all
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            weigh(all);
        }
        match wait.is_zero() {
            true => Room::Up(up),
            false => Room::Wait(wait),
        }
    }

    fn sent(&mut self, sent: usize) {
        if let Some(own) = self.own.as_mut() {
            own.take(sent);
        }
        if let Some(all) = self
            .shared
            .all
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            all.take(sent);
        }
        self.shared.counts.sent(sent);
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Shaped<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Shaped<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        loop {
            if let Some(sleep) = this.sleep.as_mut() {
                ready!(sleep.as_mut().poll(cx));
                this.sleep = None;
            }
            match this.room(buf.len()) {
                Room::Wait(wait) => this.sleep = Some(Box::pin(sleep(wait))),
                Room::Up(up) => {
                    let sent = ready!(Pin::new(&mut this.inner).poll_write(cx, &buf[..up]))?;
                    this.sent(sent);
                    return Poll::Ready(Ok(sent));
                }
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}
