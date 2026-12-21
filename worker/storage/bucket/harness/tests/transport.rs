//! A connection the server ends (GOAWAY ENHANCE_YOUR_CALM, as the store
//! inside a zone was seen to do once a run), with a move landed and a read in
//! flight on it: the zonal client takes it as a cut of both, never the
//! store's slow-down of a key.

use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use virtax_bucket::zonal::{Config, NoToken, Settings, Zonal};
use virtax_bucket::{Condition, ETag, Objects, Read, Shape, Tried, Wire};
use virtax_bucket_harness::GoAwayFront;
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
    shape: Shape,
) -> Result<ETag, virtax_bucket::Failure> {
    let data = bytes::Bytes::copy_from_slice(data);
    wait(|done| {
        zonal.write(
            key,
            data,
            condition,
            Tried::First,
            shape,
            Instant::now() + Duration::from_secs(20),
            done,
        )
    })
}

/// A move the store did (it landed) and a read in flight, both on a
/// connection the server ends with GOAWAY ENHANCE_YOUR_CALM: the write is
/// asked again on a new connection, finds its bytes moved there and is
/// answered as done, once; the read is asked again and reads. No key is held
/// back and no slow-down is counted: the store refused nothing.
#[test]
fn a_connection_ended_by_the_server_is_a_cut_of_what_was_on_it() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime");
    let stand_in = StandIn::new();
    let front: GoAwayFront = runtime.block_on(async {
        let (at, task) = stand_in.serve().await.expect("served");
        std::mem::forget(task);
        GoAwayFront::start(at).await.expect("a front")
    });
    let at: SocketAddr = front.at();
    let zonal = Arc::new(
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
    );
    let tag = write(&zonal, "p/m", &[1; 8192], Condition::IfAbsent, Shape::Whole).expect("written");
    write(&zonal, "p/r", &[7; 4096], Condition::IfAbsent, Shape::Whole).expect("written");
    stand_in.switch(|switches| {
        switches.move_answer_after = Some(Duration::from_secs(1));
        switches.slow_reads = Some((1, Duration::from_secs(1)));
    });
    let moving = {
        let zonal = Arc::clone(&zonal);
        std::thread::spawn(move || {
            write(
                &zonal,
                "p/m",
                &[2; 8192],
                Condition::IfMatch(tag),
                Shape::Whole,
            )
        })
    };
    std::thread::sleep(Duration::from_millis(100));
    let reading = {
        let zonal = Arc::clone(&zonal);
        std::thread::spawn(move || {
            wait(|done| {
                zonal.read(
                    "p/r",
                    0,
                    vec![0; 4096],
                    Instant::now() + Duration::from_secs(20),
                    done,
                )
            })
        })
    };
    std::thread::sleep(Duration::from_millis(300));
    front.go_away();
    let moved = moving.join().expect("the write");
    assert!(moved.is_ok(), "{moved:?}");
    let read = reading.join().expect("the read");
    assert!(
        matches!(&read, Ok((bytes, Read::Bytes(4096))) if bytes.iter().all(|byte| *byte == 7)),
        "{read:?}"
    );
    assert_eq!(stand_in.object("p/m").expect("there").data, vec![2; 8192]);
    let moves = stand_in
        .landings()
        .iter()
        .filter(|landing| landing.key == "p/m" && landing.what == "move")
        .count();
    assert_eq!(moves, 1, "moved once, found moved on reading back");
    let retried = zonal.retried().expect("counted");
    assert!(retried.connection >= 1, "{retried:?}");
    assert_eq!(retried.slowed, 0, "no slow-down counted: {retried:?}");
}
