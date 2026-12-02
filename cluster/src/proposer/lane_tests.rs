use super::*;

fn ordinary() -> Change {
    Change {
        change: Some(crate::proto::change::Change::LeaderElected(
            crate::proto::LeaderElected {
                node: String::from("ctl-0"),
            },
        )),
    }
}

fn switch() -> Change {
    Change {
        change: Some(crate::proto::change::Change::Switch(crate::proto::Switch {
            machine: String::from("m1"),
            ..Default::default()
        })),
    }
}

#[tokio::test]
async fn a_switch_goes_in_while_every_other_change_waits_its_turn() {
    let lane = Lane::default();
    let ordinary = ordinary();
    let switch = switch();
    let mut turns = Vec::new();
    for _ in 0..AT_ONCE {
        turns.push(lane.enter(&ordinary).await);
    }
    let waits = tokio::time::timeout(std::time::Duration::from_millis(50), lane.enter(&ordinary));
    assert!(
        waits.await.is_err(),
        "one more waits while {AT_ONCE} are on their way"
    );
    let switched = tokio::time::timeout(std::time::Duration::from_millis(50), lane.enter(&switch));
    assert!(
        matches!(switched.await, Ok(None)),
        "a switch goes straight in"
    );
    turns.pop();
    let next = tokio::time::timeout(std::time::Duration::from_millis(50), lane.enter(&ordinary));
    assert!(
        matches!(next.await, Ok(Some(_))),
        "the next goes in once one is through"
    );
}
