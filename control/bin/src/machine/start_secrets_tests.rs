use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use virtax_cluster::proto;
use virtax_cluster::state::{Machines, State};
use virtax_machine::proto::{Environment, Inside, NoSuchStore, Phase};

use super::started;
use crate::api::lagging::Lagging;

/// A stopped machine mch_1 at `rules`, whose environment takes from the
/// store sto_1, which is gone.
fn a_machine_whose_store_is_gone(rules: u32) -> State {
    let mut state = State::from(proto::State {
        rules,
        ..Default::default()
    });
    let Ok(_) = state.put::<Machines>(proto::Placed {
        id: String::from("mch_1"),
        phase: Phase::Stopped as i32,
        wanted: Phase::Stopped as i32,
        inside: Some(Inside {
            environment: Some(Environment {
                env_from: vec![String::from("sto_1")],
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    });
    state
}

#[tokio::test]
async fn a_start_of_a_machine_whose_store_is_gone_is_refused_and_nothing_is_proposed() {
    for rules in [10, 11] {
        let agrees = Lagging::level(a_machine_whose_store_is_gone(rules));
        let proposed = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&proposed);
        *agrees.crossing.lock().expect("crossing") = Box::new(move |_| {
            counted.fetch_add(1, Ordering::Relaxed);
        });
        let refused = started(&agrees, String::from("mch_1"))
            .await
            .expect_err("refused");
        assert!(
            crate::failure::detail_of::<NoSuchStore>(&refused).is_some(),
            "{refused:?}"
        );
        assert_eq!(
            proposed.load(Ordering::Relaxed),
            0,
            "nothing is proposed at {rules}"
        );
    }
}
