//! Two zonal clients on one prefix, as two workers of one pool: one's start
//! sweeps the scratch objects whole writes leave, while the other is between
//! its scratch's create and its move.

use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use virtax_bucket::Wire;
use virtax_bucket::zonal::{Config, NoToken, Settings, Zonal};
use virtax_bucket::{Condition, ETag, Objects, Shape, Tried};
use virtax_bucket_store::zonal::Zonal as StandIn;

fn wait<T: Send + 'static>(ask: impl FnOnce(Box<dyn FnOnce(T) + Send>)) -> T {
    let (sent, came) = mpsc::channel();
    ask(Box::new(move |answer| {
        let _ = sent.send(answer);
    }));
    came.recv_timeout(Duration::from_secs(60))
        .expect("answered")
}

fn write(
    zonal: &Zonal,
    key: &str,
    data: &[u8],
    condition: Condition,
) -> Result<ETag, virtax_bucket::Failure> {
    let data = bytes::Bytes::copy_from_slice(data);
    wait(|done| {
        zonal.write(
            key,
            data,
            condition,
            Tried::First,
            Shape::Whole,
            Instant::now() + Duration::from_secs(20),
            done,
        )
    })
}

fn served() -> (tokio::runtime::Runtime, StandIn, SocketAddr) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime");
    let stand_in = StandIn::new();
    let at = runtime.block_on(async {
        let (at, task) = stand_in.serve().await.expect("served");
        std::mem::forget(task);
        at
    });
    (runtime, stand_in, at)
}

fn client(at: SocketAddr) -> Arc<Zonal> {
    Arc::new(
        Zonal::start(
            Config {
                bucket: String::from("bucket"),
                host: String::from("127.0.0.1"),
                port: at.port(),
                address: Some(at),
                wire: Wire::Plain,
                bearer: Arc::new(NoToken),
                settings: Settings::default(),
            },
            NonZeroUsize::MIN,
        )
        .expect("started"),
    )
}

/// A start's sweep deletes only the scratch objects left long since: one
/// another worker made a moment ago is left to it.
#[test]
fn a_sweep_leaves_a_scratch_another_worker_just_made() {
    let (_runtime, stand_in, at) = served();
    let (one, other) = (client(at), client(at));
    write(&one, "p/a.scratch", &[1; 4096], Condition::IfAbsent).expect("a fresh scratch");
    write(&one, "p/b.scratch", &[2; 4096], Condition::IfAbsent).expect("an old scratch");
    stand_in.age("p/b.scratch", Duration::from_secs(60 * 60));
    let swept = other
        .sweep_scratches(
            "p",
            Duration::from_secs(15 * 60),
            Instant::now() + Duration::from_secs(20),
        )
        .expect("swept");
    assert_eq!(swept, 1);
    assert!(
        stand_in.object("p/a.scratch").is_some(),
        "the fresh one left"
    );
    assert!(
        stand_in.object("p/b.scratch").is_none(),
        "the old one deleted"
    );
}

/// A whole write whose scratch another worker's sweep deleted before its
/// move: the move's NOT_FOUND is a cut, the scratch is made again and moved,
/// and the key's writing is never taken as lost.
#[test]
fn a_move_whose_scratch_was_swept_makes_it_again() {
    let (_runtime, stand_in, at) = served();
    let (one, other) = (client(at), client(at));
    let tag = write(&one, "p/k", &[1; 8192], Condition::IfAbsent).expect("written");
    // The settling read of the key, between the scratch's create and the
    // move, answers late: the other worker sweeps in that while.
    stand_in.switch(|switches| switches.slow_reads = Some((1, Duration::from_secs(1))));
    let writing = {
        let one = Arc::clone(&one);
        std::thread::spawn(move || write(&one, "p/k", &[2; 8192], Condition::IfMatch(tag)))
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while stand_in.object("p/k.scratch").is_none() {
        assert!(Instant::now() < deadline, "no scratch made");
        std::thread::sleep(Duration::from_millis(10));
    }
    let swept = other
        .sweep_scratches(
            "p",
            Duration::ZERO,
            Instant::now() + Duration::from_secs(20),
        )
        .expect("swept");
    assert_eq!(swept, 1);
    let written = writing.join().expect("the write");
    assert!(written.is_ok(), "{written:?}");
    assert_eq!(stand_in.object("p/k").expect("there").data, vec![2; 8192]);
    let creates = stand_in
        .landings()
        .iter()
        .filter(|landing| landing.key == "p/k.scratch" && landing.what == "create")
        .count();
    assert_eq!(creates, 2, "the scratch made again once");
    assert!(stand_in.object("p/k.scratch").is_none(), "moved, none left");
}
