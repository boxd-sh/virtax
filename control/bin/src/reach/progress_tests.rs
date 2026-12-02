use tokio_stream::StreamExt;
use virtax_control_api::machine::move_progress::Step;

use super::{not_moving, proto, relayed};
use crate::failure;

fn told(step: proto::move_progress::Step) -> proto::MoveProgress {
    proto::MoveProgress {
        machine: String::from("mch_1"),
        from: String::from("worker-0"),
        to: String::from("worker-1"),
        step: step as i32,
        ..Default::default()
    }
}

async fn all(
    said: Vec<Result<proto::MoveProgress, tonic::Status>>,
) -> Vec<Result<(Step, Option<u32>, Option<u64>, Option<u64>), String>> {
    relayed(tokio_stream::iter(said), "mch_1")
        .map(|item| {
            item.map(|progress| {
                (
                    progress.step(),
                    progress.round,
                    progress.remaining,
                    progress.held_still,
                )
            })
            .map_err(|status| failure::detail_name(&status).unwrap_or_default())
        })
        .collect()
        .await
}

#[tokio::test]
async fn a_move_is_told_step_by_step_until_it_is_done_and_nothing_after() {
    use proto::move_progress::Step as Told;
    let round = proto::MoveProgress {
        round: Some(0),
        remaining: Some(512 << 20),
        ..told(Told::CopyingMemory)
    };
    let done = proto::MoveProgress {
        held_still: Some(41),
        ..told(Told::Done)
    };
    let said = vec![
        Ok(told(Told::Preparing)),
        Ok(round),
        Ok(told(Told::SwitchingOver)),
        Ok(done),
        Ok(told(Told::Preparing)),
    ];
    assert_eq!(
        all(said).await,
        [
            Ok((Step::Preparing, None, None, None)),
            Ok((Step::CopyingMemory, Some(0), Some(512 << 20), None)),
            Ok((Step::SwitchingOver, None, None, None)),
            Ok((Step::Done, None, None, Some(41))),
        ]
    );
}

#[tokio::test]
async fn a_worker_that_stops_telling_before_the_end_is_unreachable() {
    use proto::move_progress::Step as Told;
    assert_eq!(
        all(vec![Ok(told(Told::Preparing))]).await,
        [
            Ok((Step::Preparing, None, None, None)),
            Err(String::from("virtax.control.inside.Unreachable")),
        ]
    );
}

#[tokio::test]
async fn a_machine_the_worker_is_not_moving_is_not_moving() {
    assert_eq!(
        all(vec![Err(not_moving("mch_1"))]).await,
        [Err(String::from("virtax.worker.NotMoving"))]
    );
}
