//! The order a hibernation's reports are agreed in, and what a hibernation
//! called off after its save leaves.

#![allow(deprecated, reason = "tests build and read agreed states whole")]

use super::*;

/// What the cluster agrees during one hibernation of `machine`, in the order
/// it agrees it, until the machine is reported hibernated or the hibernation
/// is called off.
async fn agreed_until_settled(
    agreed: &mut virtax_cluster::agreed::Receiver,
    machine: &str,
) -> Vec<cluster::reported::Reported> {
    use cluster::reported::Reported as R;
    let mut seen = Vec::new();
    tokio::time::timeout(PATIENCE, async {
        loop {
            let change = match agreed.recv().await {
                Ok(agreed) => agreed.change,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    panic!("the test fell behind what the cluster agrees")
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    panic!("the control node stopped")
                }
            };
            let reports = match change.change {
                Some(cluster::change::Change::Reported(reported)) => vec![reported],
                Some(cluster::change::Change::ReportedMany(many)) => many.reports,
                _ => Vec::new(),
            };
            for reported in reports.into_iter().filter_map(|reported| reported.reported) {
                let settled = match &reported {
                    R::Transition(transition) => {
                        transition.machine == machine
                            && transition.to == model::Phase::Hibernated as i32
                    }
                    R::Stayed(stayed) => stayed.machine == machine,
                    _ => false,
                };
                seen.push(reported);
                if settled {
                    return seen;
                }
            }
        }
    })
    .await
    .expect("the hibernation settles")
}

fn memory_whole(reported: &cluster::reported::Reported) -> Option<&str> {
    match reported {
        cluster::reported::Reported::Whole(cluster::StoredLayerName {
            name: Some(cluster::stored_layer_name::Name::Memory(layer)),
        }) => Some(layer),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hibernation_s_memory_is_named_before_it_is_whole_and_whole_and_kept_before_it_is_hibernated()
 {
    crate::probe_log();
    use cluster::reported::Reported as R;
    let staged = Staged::up(27).await;
    staged.machine("mch-order", SMALL).await;
    for round in 1..=3 {
        let mut agreed = staged
            .control
            .repository()
            .subscribe()
            .expect("a control node tells what it agrees");
        staged.hibernate("mch-order").await;
        let seen = agreed_until_settled(&mut agreed, "mch-order").await;
        let taken_at = seen
            .iter()
            .position(
                |reported| matches!(reported, R::Taken(taken) if taken.machine == "mch-order"),
            )
            .unwrap_or_else(|| panic!("round {round}: the taking is agreed"));
        let R::Taken(taken) = &seen[taken_at] else {
            unreachable!()
        };
        let named: Vec<&str> = taken
            .of
            .iter()
            .flat_map(|of| &of.memory)
            .flat_map(|region| &region.layers)
            .map(String::as_str)
            .collect();
        let hibernated_at = seen.len() - 1;
        assert!(
            matches!(&seen[hibernated_at], R::Transition(_)),
            "round {round}: the machine is hibernated, not called off"
        );
        let wholes: Vec<(usize, &str)> = seen
            .iter()
            .enumerate()
            .filter_map(|(at, reported)| Some((at, memory_whole(reported)?)))
            .filter(|(_, layer)| named.contains(layer))
            .collect();
        assert!(
            !wholes.is_empty(),
            "round {round}: a layer of the hibernation is saved"
        );
        for (at, layer) in &wholes {
            assert!(
                taken_at < *at,
                "round {round}: {layer} is agreed whole before the taking that names it"
            );
        }
        let kept_at = seen
            .iter()
            .position(|reported| matches!(reported, R::Kept(point) if *point == taken.point))
            .unwrap_or_else(|| panic!("round {round}: the state is agreed kept"));
        assert!(
            kept_at < hibernated_at && wholes.iter().all(|(at, _)| *at < hibernated_at),
            "round {round}: the machine is reported hibernated only after its memory is agreed whole and its state kept"
        );
        staged.wake_and_compare("mch-order").await;
    }
    staged.down().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_layer_saved_for_a_hibernation_called_off_stays_named_by_the_machine_and_is_never_given_back_under_it()
 {
    crate::probe_log();
    use cluster::reported::Reported as R;
    let staged = Staged::up(28).await;
    staged.machine("mch-saved-off", SMALL).await;
    let mut agreed = staged
        .control
        .repository()
        .subscribe()
        .expect("a control node tells what it agrees");
    staged.between.tampering.store(1, Ordering::SeqCst);
    staged.hibernate("mch-saved-off").await;
    let seen = agreed_until_settled(&mut agreed, "mch-saved-off").await;
    assert!(
        matches!(seen.last(), Some(R::Stayed(_))),
        "the hibernation is called off: what the pool keeps is not what the vmm gave"
    );
    let saved: Vec<String> = seen
        .iter()
        .filter_map(memory_whole)
        .map(String::from)
        .collect();
    assert!(
        !saved.is_empty(),
        "the memory was saved before the call-off"
    );
    tokio::time::timeout(PATIENCE, async {
        while staged
            .control
            .repository()
            .agreed()
            .1
            .taken
            .iter()
            .any(|taken| taken.machine == "mch-saved-off")
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the cluster drops the called-off hibernation's taking");
    let state = staged.control.repository().agreed().1;
    for layer in &saved {
        assert!(
            state
                .regions
                .iter()
                .filter(|region| region.machine == "mch-saved-off")
                .any(|region| region.layers.contains(layer)),
            "{layer} lies under the machine that runs on"
        );
        let name = cluster::StoredLayerName {
            name: Some(cluster::stored_layer_name::Name::Memory(layer.clone())),
        };
        assert!(
            state
                .layers
                .iter()
                .any(|known| known.layer.as_ref() == Some(&name) && known.whole),
            "{layer} is still whole in the pool"
        );
        assert!(
            state.segments.iter().any(|segment| matches!(
                &segment.r#use,
                Some(cluster::segment::Use::Sealed(sealed)) if sealed.layer.as_ref() == Some(&name)
            )),
            "{layer}'s segments are not given back while the machine has it under it"
        );
    }
    staged.hibernate("mch-saved-off").await;
    staged
        .until_phase("mch-saved-off", model::Phase::Hibernated)
        .await;
    staged.wake_and_compare("mch-saved-off").await;
    staged.down().await;
}
