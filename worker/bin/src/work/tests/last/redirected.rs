use super::*;
use crate::work::redirect::flips;

/// A machine on its way here has its packets come here the moment it is held
/// still where it runs, by a task of its own; when the move is called off
/// they go back, and what was carried for it is forgotten.
#[tokio::test]
async fn a_coming_machines_packets_come_here_when_it_is_held_still_and_go_back_when_it_is_forgotten()
 {
    crate::probe_log();
    let mut coming = coming().await;
    let before = flips::of("m").len();
    let answer = coming
        .client
        .redirect(crate::proto::RedirectRequest {
            machine: "m".into(),
            from: "worker-0".into(),
            connections: None,
            left_behind_ms: 1000,
        })
        .await
        .expect("the machine's packets are taken here")
        .into_inner();
    assert_eq!(answer.machine, "m");
    let told: Vec<String> = flips::of("m").into_iter().skip(before).collect();
    let here = told
        .iter()
        .position(|said| said == "worker-1: m 10.64.0.3 here")
        .unwrap_or_else(|| panic!("its net comes here: {told:?}"));
    coming
        .client
        .forget(crate::proto::ForgetRequest {
            attempt: String::new(),
            machine: "m".into(),
            from: "worker-0".into(),
        })
        .await
        .expect("the machine is forgotten");
    let told = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let told: Vec<String> = flips::of("m").into_iter().skip(before).collect();
            if told
                .iter()
                .skip(here)
                .any(|said| said == "worker-1: m connections forgotten")
                || told
                    .iter()
                    .skip(here)
                    .any(|said| said == "worker-1: m 10.64.0.3 connections forgotten")
            {
                return told;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("what was carried for it is forgotten");
    let back = told
        .iter()
        .skip(here)
        .position(|said| said == "worker-1: m 10.64.0.3 to worker-0")
        .unwrap_or_else(|| panic!("its net goes back to worker-0: {told:?}"));
    let _ = back;
    coming.end().await;
}
