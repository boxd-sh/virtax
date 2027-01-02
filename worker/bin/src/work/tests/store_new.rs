//! A storage server's store new to it, and not yet known: what the worker
//! names to it.

use super::*;

/// While the storage server's store is new and not yet known, letting a
/// machine's disks go names to the server the disk it served here, and not
/// the one never served here (plugged or made since): the server has nothing
/// of that one, and a new store would refuse it as a disk it lost.
#[tokio::test]
async fn a_disk_never_served_here_is_not_named_to_a_store_not_yet_known() {
    let bench = Bench::prepared(Silences::default(), |_, _, _| {}).await;
    bench.create("m", "10.64.0.3").await;
    want(&bench.local, phase_of("m", Phase::Running)).await;
    let id = MachineId::from("m");
    let served = VolumeName::from("m.root");
    let never = VolumeName::from("m.plugged");
    // The server's store emptied: new, and a KnownStore never said to have
    // made it known.
    let conversations = bench.shared.parts.link.heard.conversations();
    {
        let mut here = bench.here.lock().unwrap();
        here.store = Some((String::from("emptied"), true));
        here.answers_known_store = true;
    }
    restart_storage(&bench.here);
    overtaken::eventually("the new store is not known yet", || {
        bench.shared.parts.link.heard.conversations() > conversations
            && bench
                .shared
                .parts
                .link
                .heard
                .read(|heard| heard.warms_wait())
    })
    .await;
    // A disk plugged into the machine now: the worker keeps it as the
    // machine's before it warms it, and its warm waits for the store.
    bench
        .local
        .change(|state| {
            let mut volume = state.volumes[&served].clone();
            volume.frozen = Vec::new();
            volume.live = Some(crate::names::LayerName::from("m.plugged.live"));
            state.volumes.insert(never.clone(), volume);
            state
                .machines
                .get_mut(&id)
                .expect("the machine")
                .disks
                .push(crate::state::Disk {
                    name: "data".into(),
                    volume: never.clone(),
                });
        })
        .unwrap();
    overtaken::eventually("the plugged disk is kept as the machine's", || {
        lock(&bench.shared.held)
            .0
            .get(&id)
            .is_some_and(|held| held.volumes.contains(&never))
    })
    .await;
    let kept = bench
        .shared
        .drop_volumes(&id, &[served.clone(), never.clone()], false)
        .await
        .expect("the disks are let go");
    let dropped = bench.here.lock().unwrap().dropped.clone();
    assert!(
        dropped.contains(&served.0),
        "the disk served here is let go: {dropped:?}"
    );
    assert!(
        !dropped.contains(&never.0),
        "the disk never served here is not named to the store: {dropped:?}"
    );
    assert!(!kept.contains(&never), "nor kept held for the machine");
    bench.end().await;
}
