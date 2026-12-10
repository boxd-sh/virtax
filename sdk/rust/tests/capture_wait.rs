#![allow(clippy::unwrap_used, clippy::expect_used)]

mod fake;

use fake::{Fake, lock};
use virtax::PointState;
use virtax_machine::proto as model;

fn kept(ready: bool, failed: Option<&str>) -> model::Point {
    model::Point {
        id: "pnt_1".to_owned(),
        of: "mch_1".to_owned(),
        ready,
        failed: failed.map(str::to_owned),
        ..Default::default()
    }
}

#[tokio::test]
async fn a_capture_answers_at_once_and_with_a_wait_once_the_point_is_ready() {
    let (fake, client) = Fake::start().await;
    lock(&fake.state.points).insert("pnt_1".to_owned(), kept(true, None));
    fake.forget_calls();
    client.machine("mch_1").capture().await.unwrap();
    let point = client.machine("mch_1").capture().wait().await.unwrap();
    assert_eq!(point.state, PointState::Ready);
    assert_eq!(
        fake.methods(),
        ["Machine.Capture", "Machine.Capture", "Point.Ready"]
    );
}

#[tokio::test]
async fn a_point_that_could_not_be_kept_comes_back_failed_with_why() {
    let (fake, client) = Fake::start().await;
    lock(&fake.state.points).insert(
        "pnt_1".to_owned(),
        kept(
            false,
            Some("its machine stopped before the point's state was kept"),
        ),
    );
    let point = client.machine("mch_1").capture().wait().await.unwrap();
    assert_eq!(
        point.state,
        PointState::Failed {
            why: "its machine stopped before the point's state was kept".to_owned()
        }
    );
}
