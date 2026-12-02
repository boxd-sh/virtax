use std::sync::Arc;

use super::*;
use crate::cluster::Local;
use crate::state::State;

#[tokio::test]
async fn a_volume_told_dropped_is_no_longer_frozen_as_this_worker_heard_it() {
    let directory = tempfile::tempdir().unwrap();
    let heard = Arc::new(Hearing::default());
    let cluster = Local::open(
        "worker-0".into(),
        directory.path().join("record.json"),
        || State::new(64 << 20, Vec::new()),
    )
    .unwrap();
    let told =
        |told: wire::told::Told| wire::talk_answer::Said::Told(wire::Told { told: Some(told) });
    hear(
        &cluster,
        &heard,
        told(wire::told::Told::Frozen(wire::TellFrozen {
            volume: "dsk_a".into(),
            live: "dsk_a.2".into(),
        })),
    )
    .await;
    assert_eq!(
        heard.read(|heard| heard.frozen.get(&VolumeName::from("dsk_a")).cloned()),
        Some(LayerName::from("dsk_a.2"))
    );
    hear(
        &cluster,
        &heard,
        told(wire::told::Told::Dropped(wire::TellDropped {
            volume: "dsk_a".into(),
        })),
    )
    .await;
    assert_eq!(
        heard.read(|heard| heard.frozen.get(&VolumeName::from("dsk_a")).cloned()),
        None,
        "once the volume is let go, what this worker last froze of it is no longer its live layer: it is warmed again over the chain the state names"
    );
}
