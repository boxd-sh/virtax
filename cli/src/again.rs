use std::future::Future;
use std::time::Duration;

use crate::failure::Failure;

/// How often a call that waits is asked again when it breaks, and how long vx waits before each time.
const AGAIN: u32 = 20;
const PAUSE: Duration = Duration::from_millis(500);

/// A call that waits for something to be ready, asked again when it breaks before it is answered: a control node that
/// stops ends the calls it was answering at once and is back within about a second, and the wait is the same question.
pub async fn asked_again<T, Answer>(mut ask: impl FnMut() -> Answer) -> Result<T, Failure>
where
    Answer: Future<Output = Result<tonic::Response<T>, tonic::Status>>,
{
    let mut broken = 0;
    loop {
        match ask().await {
            Ok(answer) => return Ok(answer.into_inner()),
            Err(status) if broke(&status) && broken < AGAIN => {
                broken += 1;
                tokio::time::sleep(PAUSE).await;
            }
            Err(status) => return Err(status.into()),
        }
    }
}

fn broke(status: &tonic::Status) -> bool {
    matches!(
        status.code(),
        tonic::Code::Unavailable | tonic::Code::Cancelled | tonic::Code::Unknown
    )
}

/// The same for a call made through the Rust SDK: it is asked again when no answer came.
pub async fn asked_again_sdk<T, Answer>(mut ask: impl FnMut() -> Answer) -> Result<T, Failure>
where
    Answer: Future<Output = Result<T, virtax::Error>>,
{
    let mut broken = 0;
    loop {
        match ask().await {
            Ok(answer) => return Ok(answer),
            Err(virtax::Error::Transport(_)) if broken < AGAIN => {
                broken += 1;
                tokio::time::sleep(PAUSE).await;
            }
            Err(error) => return Err(error.into()),
        }
    }
}
