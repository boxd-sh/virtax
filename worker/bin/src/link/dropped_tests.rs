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

/// A storage server started again alone, which names the layer a warm
/// volume's writes go to, is believed over a freeze this worker heard of it
/// before: its last word wins, whichever kind it is.
#[tokio::test]
async fn a_warm_that_names_its_live_layer_wins_over_an_older_freeze() {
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
    let volume = VolumeName::from("dsk_a");
    hear(
        &cluster,
        &heard,
        told(wire::told::Told::Frozen(wire::TellFrozen {
            volume: "dsk_a".into(),
            live: "dsk_a.2".into(),
        })),
    )
    .await;
    hear(
        &cluster,
        &heard,
        told(wire::told::Told::Warm(wire::TellWarm {
            volume: "dsk_a".into(),
            live: "dsk_a.3".into(),
            held: false,
        })),
    )
    .await;
    assert_eq!(
        heard.read(|heard| (
            heard.frozen.get(&volume).cloned(),
            heard.lives.get(&volume).cloned()
        )),
        (None, Some(LayerName::from("dsk_a.3"))),
        "the older freeze is forgotten and the layer the warm named is the one"
    );
    hear(
        &cluster,
        &heard,
        told(wire::told::Told::Warm(wire::TellWarm {
            volume: "dsk_a".into(),
            live: String::new(),
            held: false,
        })),
    )
    .await;
    assert_eq!(
        heard.read(|heard| heard.lives.get(&volume).cloned()),
        None,
        "a warm from a storage server that does not say forgets what one said"
    );
}
