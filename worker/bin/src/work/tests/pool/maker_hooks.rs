//! The image maker's hooks, as its engine calls them: from a thread of its
//! own, which is no runtime's. Each answers, none panics (a timer or a task
//! made outside the runtime would).

#![allow(deprecated, reason = "tests build and read agreed states whole")]

use virtax_images::ClusterHooks as _;

use super::*;
use crate::names::{LayerName, PoolVolumeName};

const LIVE: &str = "dsk-h-live";

#[tokio::test(flavor = "multi_thread")]
async fn each_hook_of_the_maker_answers_from_a_thread_that_is_no_runtimes() {
    let pool = Pool::up(26).await;
    pool.propose(cluster::change::Change::CreateDisk(cluster::CreateDisk {
        id: "dsk-h".into(),
        made: None,
        size: 8 << 30,
        described: None,
        live: LIVE.into(),
        base: "dsk-h-base".into(),
    }))
    .await;
    pool.until("the disk is made", |pool| {
        pool.agreed()
            .table::<virtax_cluster::state::Volumes>()
            .get(&String::from("dsk-h"))
            .is_some()
    })
    .await;
    pool.until(
        "worker-1, started with nothing, is handed a piece",
        |pool| pool.held("worker-1") == PIECE && pool.sees_its_room(1),
    )
    .await;
    let hooks = Arc::new(crate::maker::ClusterHooks {
        cluster: Arc::clone(&pool.workers[1]),
        wanted: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        runtime: tokio::runtime::Handle::current(),
        disk: VolumeName::from("dsk-h"),
        meanwhile: None,
        short: std::sync::atomic::AtomicBool::new(false),
        asked_again: std::sync::atomic::AtomicBool::new(false),
        granted: std::sync::Mutex::default(),
    });
    // These workers' own reports are not agreed, so a place waits for the
    // view to catch up as long as it may (crate::link::KNOWING) before it is
    // answered as the view has it: asked once, through the bridge, which
    // calls the hook beneath. The timer is made at every ask.
    let bridge = crate::maker::Bridge(Arc::clone(&hooks) as Arc<dyn crate::maker::Hooks>);
    let answered = std::thread::spawn(move || {
        assert!(
            tokio::runtime::Handle::try_current().is_err(),
            "a thread that is no runtime's, as the engine's are"
        );
        let layer = LayerName::from(LIVE);
        let placed = hooks.grant(&layer).expect("a grant");
        let engine_layer = virtax_storage::engine::LayerName::from(LIVE);
        let granted = bridge
            .grant(&engine_layer)
            .expect("a grant through the bridge");
        let through = bridge
            .place(&granted.on, granted.at)
            .expect("who holds it, through the bridge");
        assert_eq!(through.len(), 1, "{through:?}");
        assert!(crate::maker::Hooks::wanted(hooks.as_ref()), "still wanted");
        assert!(bridge.wanted(), "still wanted, through the bridge");
        assert_eq!(
            hooks.granted.lock().expect("not poisoned").clone(),
            vec![
                (placed.on.clone(), placed.at),
                (PoolVolumeName::from(granted.on.as_str()), granted.at),
            ],
            "each grant kept as this make's"
        );
        hooks.waiting(Some(String::from("a test's word")));
        hooks.done();
        bridge.whole(&engine_layer);
        (PoolVolumeName::from(placed.on.0.as_str()), placed.at)
    })
    .join()
    .expect("no hook panics off the runtime");
    assert!(!answered.0.0.is_empty(), "a place was granted");
    pool.down().await;
}
