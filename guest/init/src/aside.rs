//! Work that reads the machine's own files on its caller's behalf (an exec's
//! user, its working directory and its command; a listen's place), done off
//! the runtime's threads and waited for at most a while. A mount inside the
//! machine that never answers holds that one thread alone, never one the
//! runtime or another call needs, and its caller is answered and goes: no
//! number of such calls keeps another from being served (public 3266). At
//! most [`MOST`] are under way at once: a thread held by a mount that never
//! answers is pid 1's, and with no bound they would take every thread the
//! machine may have.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tonic::Status;

/// How long a caller waits for its lookup, as a tunnel waits for its place.
pub const PATIENCE: Duration = Duration::from_secs(10);

/// The most lookups under way in the machine at once, counted from when one
/// is asked for until its thread ends, whether its caller was answered or not.
/// A listen's is one, though it may hold two threads: the second, its user's,
/// ends inside the first.
pub const MOST: usize = 256;

static UNDER_WAY: AtomicUsize = AtomicUsize::new(0);

/// One lookup under way, until it is dropped where its thread ends.
struct UnderWay;

impl UnderWay {
    fn taken() -> Option<Self> {
        UNDER_WAY
            .try_update(Ordering::AcqRel, Ordering::Acquire, |now| {
                (now < MOST).then_some(now + 1)
            })
            .ok()
            .map(|_| Self)
    }
}

impl Drop for UnderWay {
    fn drop(&mut self) {
        UNDER_WAY.fetch_sub(1, Ordering::AcqRel);
    }
}

/// `work` on a thread of its own, within the runtime (so what it makes may be
/// the runtime's), answered within [`PATIENCE`]. What it gives once its caller
/// has gone is dropped there: whatever it made is let go by its own drop.
/// With [`MOST`] under way it is answered unavailable at once, and no thread
/// is made for it.
pub async fn looked_up<T: Send + 'static>(
    what: &'static str,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Status> {
    let under_way = UnderWay::taken().ok_or_else(|| {
        Status::unavailable(format!(
            "too many lookups of the machine's files have not ended: {MOST} are under way, so {what} is not looked up"
        ))
    })?;
    let (answer, answered) = tokio::sync::oneshot::channel();
    let runtime = tokio::runtime::Handle::current();
    std::thread::Builder::new()
        .name("virtax-lookup".to_owned())
        .spawn(move || {
            let _under_way = under_way;
            let _inside = runtime.enter();
            if answer.send(work()).is_err() {
                tracing::info!(what, "a lookup ended after its caller had gone");
            }
        })
        .map_err(|error| Status::unavailable(format!("cannot look up {what}: {error}")))?;
    match tokio::time::timeout(PATIENCE, answered).await {
        Ok(Ok(done)) => Ok(done),
        Ok(Err(_)) => Err(Status::internal(format!("the lookup of {what} failed"))),
        Err(_) => Err(Status::unavailable(format!(
            "no answer from the machine's files for {what} within {} seconds",
            PATIENCE.as_secs()
        ))),
    }
}
