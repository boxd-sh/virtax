use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::process::Output;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

use tokio::net::TcpListener;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::codegen::BoxStream;
use tonic::transport::Server;
use tonic::{Request, Response, Status};
use virtax_cluster_proto as cluster;
use virtax_control_api::{cluster as clusters, machine};
use virtax_machine::proto as model;

static NEXT: AtomicU8 = AtomicU8::new(1);

const WHY: &str = "worker-1 did not take the machine within 0.05 s; it runs on here, and the move can be tried again";

/// What the machine is after the first read.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum After {
    /// Still on worker-0, the move called off.
    #[default]
    CalledOff,
    /// On worker-0 with nothing under way and no call-off when read, the
    /// record from before the move as a node behind the move's agreement
    /// answers it; then arriving on worker-1 (the switch, seen by a read);
    /// then back on worker-0, paused, with no call-off recorded, as a
    /// bring-back leaves it below rules 9.
    StaleThenSwitchedThenBack,
    /// Moved to worker-1 (the event says so, the switch seen by it), then
    /// back on worker-0 with no call-off recorded when read.
    SwitchEventThenBack,
    /// Read far behind: on worker-0 arriving from worker-9 (an earlier
    /// move), then settled there; then this move's switch, arriving on
    /// worker-1; then back on worker-0 with no call-off recorded.
    EarlierArrivalThenSwitchThenBack,
    /// Read first from behind the move's agreement: on worker-0 with the
    /// move before's call-off; then moving to worker-1; then this move's
    /// call-off.
    PreviousCallOffThenOwn,
    /// Moved to worker-1 (the event says so), and taken on to worker-2 by a
    /// drain before it is read again: arriving there from worker-1.
    DrainedOn,
    /// Moved to worker-1 (the event says so), and on its way to worker-2 in
    /// a second move, which is called off, when it is read again.
    MovingOn,
    /// Put on worker-1 at the switch (the event says so) and arriving there
    /// from worker-0 when read; then brought back to worker-0, the move
    /// called off.
    ArrivingThenBack,
    /// Put on worker-1 at the switch and arriving there when read; then
    /// running there, no longer arriving.
    ArrivingThenSettled,
    /// Arriving on worker-1 with the move's call-off already recorded; then
    /// brought back to worker-0.
    ArrivingCalledOffThenBack,
    /// On worker-2 with nothing under way, nothing arriving and no call-off:
    /// moved on from worker-1, or placed again, before a read saw it land.
    Elsewhere,
}

impl After {
    fn says_moved(self) -> bool {
        matches!(
            self,
            Self::DrainedOn
                | Self::MovingOn
                | Self::ArrivingThenBack
                | Self::ArrivingThenSettled
                | Self::ArrivingCalledOffThenBack
                | Self::SwitchEventThenBack
        )
    }
}

#[derive(Clone, Default)]
struct Fake {
    me: String,
    reads: Arc<AtomicUsize>,
    after: After,
}

fn placed(moving: bool) -> cluster::Placed {
    cluster::Placed {
        id: "mch_1".into(),
        phase: model::Phase::Running.into(),
        wanted: model::Phase::Running.into(),
        on: Some("worker-0".into()),
        moving: moving.then(|| "worker-1".into()),
        called_off: (!moving).then(|| cluster::LastCalledOff {
            doing: cluster::Doing::Move.into(),
            why: WHY.into(),
            at: None,
        }),
        ..Default::default()
    }
}

#[tonic::async_trait]
impl clusters::cluster_server::Cluster for Fake {
    async fn leadership(
        &self,
        _: Request<clusters::LeadershipRequest>,
    ) -> Result<Response<BoxStream<clusters::LeadershipAnswer>>, Status> {
        let answer = clusters::LeadershipAnswer {
            leader: Some(cluster::Control {
                name: "control-1".into(),
                at: self.me.clone(),
                ..Default::default()
            }),
        };
        let leaders = tokio_stream::iter([Ok(answer)]).chain(tokio_stream::pending());
        Ok(Response::new(Box::pin(leaders)))
    }

    async fn events(
        &self,
        _: Request<clusters::EventsRequest>,
    ) -> Result<Response<BoxStream<clusters::Event>>, Status> {
        let reads = self.reads.clone();
        Ok(Response::new(Box::pin(after_each_read(reads, self.after))))
    }
}

/// An event after each read of the machine: the first says it moved to
/// worker-1 when the case has it moved there, every other only that it
/// changed.
fn after_each_read(
    reads: Arc<AtomicUsize>,
    after: After,
) -> impl tokio_stream::Stream<Item = Result<clusters::Event, Status>> {
    tokio_stream::iter(1_usize..).then(move |seen| {
        let reads = reads.clone();
        async move {
            while reads.load(Ordering::SeqCst) < seen {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            let what = if seen == 1 && after.says_moved() {
                clusters::event::What::MachineMoved(clusters::MachineMoved {
                    machine: "mch_1".into(),
                    from: "worker-0".into(),
                    to: "worker-1".into(),
                })
            } else {
                clusters::event::What::Changed(clusters::Changed {
                    of: clusters::changed::Of::Machine.into(),
                    id: "mch_1".into(),
                    gone: false,
                })
            };
            Ok(clusters::Event {
                at: u64::try_from(seen).unwrap_or(u64::MAX),
                time: None,
                what: Some(what),
            })
        }
    })
}

fn back_on_worker_0() -> cluster::Placed {
    cluster::Placed {
        phase: model::Phase::Paused.into(),
        moving: None,
        called_off: None,
        ..placed(true)
    }
}

fn arriving_on_worker_1() -> cluster::Placed {
    cluster::Placed {
        on: Some("worker-1".into()),
        moving: None,
        called_off: None,
        arriving: Some(cluster::Arriving {
            from: "worker-0".into(),
        }),
        ..placed(true)
    }
}

#[tonic::async_trait]
impl machine::machine_server::Machine for Fake {
    async fn r#move(
        &self,
        _: Request<machine::MoveRequest>,
    ) -> Result<Response<cluster::Placed>, Status> {
        Ok(Response::new(placed(true)))
    }

    async fn get(
        &self,
        _: Request<machine::GetRequest>,
    ) -> Result<Response<cluster::Placed>, Status> {
        let read = self.reads.fetch_add(1, Ordering::SeqCst);
        if read == 0 && self.after != After::PreviousCallOffThenOwn {
            return Ok(Response::new(placed(true)));
        }
        Ok(Response::new(match (self.after, read) {
            (After::EarlierArrivalThenSwitchThenBack, 1) => cluster::Placed {
                arriving: Some(cluster::Arriving {
                    from: "worker-9".into(),
                }),
                ..back_on_worker_0()
            },
            (After::EarlierArrivalThenSwitchThenBack, 2) => back_on_worker_0(),
            (After::EarlierArrivalThenSwitchThenBack, 3) => arriving_on_worker_1(),
            (After::EarlierArrivalThenSwitchThenBack, _) => back_on_worker_0(),
            (After::PreviousCallOffThenOwn, 0) => cluster::Placed {
                moving: None,
                called_off: Some(cluster::LastCalledOff {
                    doing: cluster::Doing::Move.into(),
                    why: "the move before".into(),
                    at: None,
                }),
                ..placed(true)
            },
            (After::PreviousCallOffThenOwn, 1) => placed(true),
            (After::PreviousCallOffThenOwn, _) => placed(false),
            (After::StaleThenSwitchedThenBack, 1) => back_on_worker_0(),
            (After::StaleThenSwitchedThenBack, 2) => arriving_on_worker_1(),
            (After::StaleThenSwitchedThenBack | After::SwitchEventThenBack, _) => {
                back_on_worker_0()
            }
            (After::ArrivingThenBack | After::ArrivingThenSettled, 1) => arriving_on_worker_1(),
            (After::ArrivingCalledOffThenBack, 1) => cluster::Placed {
                called_off: placed(false).called_off,
                ..arriving_on_worker_1()
            },
            (After::ArrivingThenBack | After::ArrivingCalledOffThenBack, _) => placed(false),
            (After::ArrivingThenSettled, _) => cluster::Placed {
                arriving: None,
                ..arriving_on_worker_1()
            },
            (after, _) => match after {
                After::CalledOff => placed(false),
                After::DrainedOn => cluster::Placed {
                    on: Some("worker-2".into()),
                    moving: None,
                    called_off: None,
                    arriving: Some(cluster::Arriving {
                        from: "worker-1".into(),
                    }),
                    ..placed(true)
                },
                After::MovingOn => cluster::Placed {
                    on: Some("worker-1".into()),
                    moving: Some("worker-2".into()),
                    ..placed(false)
                },
                After::Elsewhere => cluster::Placed {
                    on: Some("worker-2".into()),
                    moving: None,
                    called_off: None,
                    ..placed(true)
                },
                After::ArrivingThenBack
                | After::ArrivingThenSettled
                | After::ArrivingCalledOffThenBack
                | After::StaleThenSwitchedThenBack
                | After::SwitchEventThenBack
                | After::EarlierArrivalThenSwitchThenBack
                | After::PreviousCallOffThenOwn => unreachable!(),
            },
        }))
    }
}

async fn serve() -> Fake {
    serve_as(After::CalledOff).await
}

async fn serve_as(after: After) -> Fake {
    let at = IpAddr::V4(Ipv4Addr::new(
        127,
        75,
        0,
        NEXT.fetch_add(1, Ordering::Relaxed),
    ));
    let listener = TcpListener::bind(SocketAddr::new(at, virtax_control_api::PORT))
        .await
        .expect("the fake API binds");
    let fake = Fake {
        me: at.to_string(),
        after,
        ..Fake::default()
    };
    tokio::spawn(
        Server::builder()
            .add_service(clusters::cluster_server::ClusterServer::new(fake.clone()))
            .add_service(machine::machine_server::MachineServer::new(fake.clone()))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );
    fake
}

async fn vx(fake: &Fake, words: &[&str]) -> Output {
    let home =
        std::env::temp_dir().join(format!("vx-called-off-{}-{}", fake.me, std::process::id()));
    tokio::process::Command::new(env!("CARGO_BIN_EXE_vx"))
        .args(words)
        .env("VIRTAX_API", &fake.me)
        .env("VIRTAX_API_KEY", "vxk_test")
        .env("HOME", &home)
        .env("LOCALAPPDATA", &home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("NO_COLOR", "1")
        .output()
        .await
        .expect("vx runs")
}

#[tokio::test]
async fn a_waited_move_called_off_at_its_bound_fails_with_the_workers_words() {
    let fake = serve().await;
    let output = vx(
        &fake,
        &[
            "machine",
            "move",
            "mch_1",
            "--to",
            "worker-1",
            "--held-still-at-most",
            "50ms",
            "--wait",
        ],
    )
    .await;
    let printed = String::from_utf8_lossy(&output.stdout);
    let said = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(4), "out: {printed}\nerr: {said}");
    assert!(!printed.contains("is on worker-0"), "{printed}");
    assert!(said.contains("the operation was called off"), "{said}");
    assert!(said.contains(WHY), "{said}");
    assert!(said.contains("move"), "{said}");
    assert!(
        fake.reads.load(Ordering::SeqCst) >= 2,
        "the machine was read again after the change"
    );
}

/// The record a bring-back leaves below rules 9 (the machine back on the
/// worker it left, no move under way, no arrival, no call-off) is also the
/// record from before the move, which a node behind the move's agreement
/// answers: it reads again until the switch was seen, by a read or by the
/// event that the machine moved, and only then ends as undone, in the wait's
/// own words.
#[tokio::test]
async fn a_waited_move_back_on_its_source_is_undone_only_once_the_switch_was_seen() {
    for (after, reads) in [
        (After::StaleThenSwitchedThenBack, 4),
        (After::SwitchEventThenBack, 2),
    ] {
        let fake = serve_as(after).await;
        let output = vx(
            &fake,
            &["machine", "move", "mch_1", "--to", "worker-1", "--wait"],
        )
        .await;
        let printed = String::from_utf8_lossy(&output.stdout);
        let said = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(4), "out: {printed}\nerr: {said}");
        assert!(
            !printed.contains("is on"),
            "no success is printed: {printed}"
        );
        assert!(said.contains("the operation was called off"), "{said}");
        assert!(
            said.contains("the move was undone: the machine is on worker-0 again"),
            "{said}"
        );
        assert_eq!(
            fake.reads.load(Ordering::SeqCst),
            reads,
            "the record from before the move ends nothing"
        );
    }
}

/// A move that landed is answered as one, whatever takes the machine on
/// before it is read again: a drain that settles it elsewhere, or a second
/// move under way and called off.
#[tokio::test]
async fn a_waited_move_that_landed_succeeds_though_the_machine_is_taken_on_before_it_is_read() {
    for after in [After::DrainedOn, After::MovingOn] {
        let fake = serve_as(after).await;
        let output = vx(
            &fake,
            &["machine", "move", "mch_1", "--to", "worker-1", "--wait"],
        )
        .await;
        let printed = String::from_utf8_lossy(&output.stdout);
        let said = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "out: {printed}\nerr: {said}");
        assert!(printed.contains("is on worker-1"), "{printed}");
    }
}

/// A move put on its destination at the switch is not over while that worker
/// holds it as arriving: brought back, the wait ends in the call-off, never
/// as landed.
#[tokio::test]
async fn a_waited_move_brought_back_after_the_switch_fails_with_its_call_off() {
    let fake = serve_as(After::ArrivingThenBack).await;
    let output = vx(
        &fake,
        &["machine", "move", "mch_1", "--to", "worker-1", "--wait"],
    )
    .await;
    let printed = String::from_utf8_lossy(&output.stdout);
    let said = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(4), "out: {printed}\nerr: {said}");
    assert!(
        !printed.contains("is on"),
        "no success is printed: {printed}"
    );
    assert!(said.contains("the operation was called off"), "{said}");
    assert!(said.contains(WHY), "{said}");
    assert!(
        fake.reads.load(Ordering::SeqCst) >= 3,
        "read after the bring-back"
    );
}

/// A move put on its destination at the switch lands once that worker no
/// longer holds it as arriving.
#[tokio::test]
async fn a_waited_move_lands_once_its_machine_no_longer_arrives() {
    let fake = serve_as(After::ArrivingThenSettled).await;
    let output = vx(
        &fake,
        &["machine", "move", "mch_1", "--to", "worker-1", "--wait"],
    )
    .await;
    let printed = String::from_utf8_lossy(&output.stdout);
    let said = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "out: {printed}\nerr: {said}");
    assert!(printed.contains("is on worker-1"), "{printed}");
    assert!(
        fake.reads.load(Ordering::SeqCst) >= 3,
        "read once it settled"
    );
}

/// While the machine is still arriving where it went, a call-off already
/// recorded decides nothing: the wait reads again, and ends in the call-off
/// once the machine is brought back.
#[tokio::test]
async fn a_waited_move_still_arriving_with_its_call_off_recorded_reads_again() {
    let fake = serve_as(After::ArrivingCalledOffThenBack).await;
    let output = vx(
        &fake,
        &["machine", "move", "mch_1", "--to", "worker-1", "--wait"],
    )
    .await;
    let printed = String::from_utf8_lossy(&output.stdout);
    let said = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(4), "out: {printed}\nerr: {said}");
    assert!(said.contains("the operation was called off"), "{said}");
    assert!(
        fake.reads.load(Ordering::SeqCst) >= 3,
        "read again after the record that arrives"
    );
}

/// A machine on a third worker with nothing under way, nothing arriving and
/// no call-off was moved on, or placed again, before a read saw it land: the
/// wait ends as overtaken, as the SDKs' waits end it, saying what the machine
/// is wanted as now.
#[tokio::test]
async fn a_waited_move_found_on_a_third_worker_is_overtaken() {
    let fake = serve_as(After::Elsewhere).await;
    let output = vx(
        &fake,
        &["machine", "move", "mch_1", "--to", "worker-1", "--wait"],
    )
    .await;
    let printed = String::from_utf8_lossy(&output.stdout);
    let said = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(4), "out: {printed}\nerr: {said}");
    assert!(printed.is_empty(), "{printed}");
    assert!(
        said.ends_with(
            "error: something else was asked of the machine meanwhile\n  machine: mch_1\n  doing: move\n  wanted: running\n"
        ),
        "{said}"
    );
}

/// A record far behind, arriving on worker-0 from an earlier move, is no
/// switch of this one: the settled record that follows reads again, and the
/// wait ends as undone only after this move's own switch.
#[tokio::test]
async fn a_record_arriving_from_an_earlier_move_is_no_switch_of_this_one() {
    let fake = serve_as(After::EarlierArrivalThenSwitchThenBack).await;
    let output = vx(
        &fake,
        &["machine", "move", "mch_1", "--to", "worker-1", "--wait"],
    )
    .await;
    let said = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(4), "{said}");
    assert!(
        said.contains("the move was undone: the machine is on worker-0 again"),
        "{said}"
    );
    assert_eq!(
        fake.reads.load(Ordering::SeqCst),
        5,
        "read past the earlier arrival"
    );
}

/// A read from behind the move's agreement still shows the move before's
/// call-off: it ends nothing, and the wait ends in this move's own words.
#[tokio::test]
async fn the_call_off_of_the_move_before_ends_nothing() {
    let fake = serve_as(After::PreviousCallOffThenOwn).await;
    let output = vx(
        &fake,
        &["machine", "move", "mch_1", "--to", "worker-1", "--wait"],
    )
    .await;
    let said = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(4), "{said}");
    assert!(said.contains(WHY), "{said}");
    assert!(!said.contains("the move before"), "{said}");
    assert_eq!(fake.reads.load(Ordering::SeqCst), 3);
}
