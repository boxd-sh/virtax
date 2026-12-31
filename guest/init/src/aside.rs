//! Work that reads the machine's own files on its caller's behalf (an exec's
//! user, its working directory and its command; a listen's place), done off
//! the runtime's threads and waited for at most a while. A mount inside the
//! machine that never answers holds that one thread alone, never one the
//! runtime or another call needs, and its caller is answered and goes: no
//! number of such calls keeps another from being served (public 3266).

use std::time::Duration;

use tonic::Status;

/// How long a caller waits for its lookup, as a tunnel waits for its place.
pub const PATIENCE: Duration = Duration::from_secs(10);

/// `work` on a thread of its own, within the runtime (so what it makes may be
/// the runtime's), answered within [`PATIENCE`]. What it gives once its caller
/// has gone is dropped there: whatever it made is let go by its own drop.
pub async fn looked_up<T: Send + 'static>(
    what: &'static str,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Status> {
    let (answer, answered) = tokio::sync::oneshot::channel();
    let runtime = tokio::runtime::Handle::current();
    std::thread::Builder::new()
        .name("virtax-lookup".to_owned())
        .spawn(move || {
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
