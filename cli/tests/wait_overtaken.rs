//! A wait ends once someone has meanwhile asked for something else of the machine, as the SDKs' waits end as
//! overtaken: a failure like a call-off, with what the wait was for and what the machine is wanted as now; never a
//! wait for what will not come. A stop is not overtaken by what is asked after it has stopped the machine.

use std::net::{Ipv4Addr, SocketAddr};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_stream::wrappers::{ReceiverStream, TcpListenerStream};
use tonic::codegen::BoxStream;
use tonic::{Request, Response, Status, async_trait};
use virtax_cluster_proto::{Placed, Wanted};
use virtax_control_api::cluster as c;
use virtax_control_api::machine as m;
use virtax_machine::proto as model;

/// A machine asked to go to `to` from `from`. A moment after the events have started, another call is agreed: the
/// machine is then wanted `then_wanted`, or, for a move, placed on a third worker; `reached` is a phase an event
/// says it got to first.
#[derive(Clone)]
struct Fake {
    from: model::Phase,
    to: model::Phase,
    then_wanted: model::Phase,
    reached: Option<model::Phase>,
    /// For a move: the machine placed on a third worker with nothing under way, where it was to be wanted otherwise.
    third_worker: bool,
    moving: bool,
    /// For a move: its answer names no worker, as a move waiting for a worker with room is answered.
    no_worker_named: bool,
    told: Arc<AtomicBool>,
}

impl Fake {
    fn new(from: model::Phase, to: model::Phase, then_wanted: model::Phase) -> Self {
        Self {
            from,
            to,
            then_wanted,
            reached: None,
            third_worker: false,
            moving: false,
            no_worker_named: false,
            told: Arc::default(),
        }
    }

    fn wanted(&self, machine: String) -> Response<Wanted> {
        Response::new(Wanted {
            machine,
            wanted: self.to.into(),
            ..Default::default()
        })
    }

    fn placed(&self, machine: String) -> Placed {
        let told = self.told.load(Ordering::SeqCst);
        let phase = match (told, self.reached) {
            (true, Some(reached)) => reached,
            _ => self.from,
        };
        let wanted = if told && !self.third_worker {
            self.then_wanted
        } else {
            self.to
        };
        let (on, moving) = match (self.moving, told && self.third_worker) {
            // A machine stopped or hibernated is on no worker, as control places it.
            (false, _) if matches!(phase, model::Phase::Stopped | model::Phase::Hibernated) => {
                (None, None)
            }
            (false, _) => (Some("wrk-0".to_owned()), None),
            (true, false) => (Some("wrk-0".to_owned()), Some("wrk-1".to_owned())),
            (true, true) => (Some("wrk-2".to_owned()), None),
        };
        Placed {
            id: machine,
            name: "web".to_owned(),
            phase: phase.into(),
            wanted: wanted.into(),
            on,
            moving,
            shape: Some(model::Shape {
                cpus: 1,
                memory: 1 << 30,
                kind: model::Kind::Oci.into(),
                ..Default::default()
            }),
            ..Default::default()
        }
    }
}

#[async_trait]
impl m::machine_server::Machine for Fake {
    async fn start(&self, request: Request<m::StartRequest>) -> Result<Response<Wanted>, Status> {
        Ok(self.wanted(request.into_inner().machine))
    }

    async fn stop(&self, request: Request<m::StopRequest>) -> Result<Response<Wanted>, Status> {
        Ok(self.wanted(request.into_inner().machine))
    }

    async fn pause(&self, request: Request<m::PauseRequest>) -> Result<Response<Wanted>, Status> {
        Ok(self.wanted(request.into_inner().machine))
    }

    async fn resume(&self, request: Request<m::ResumeRequest>) -> Result<Response<Wanted>, Status> {
        Ok(self.wanted(request.into_inner().machine))
    }

    async fn hibernate(
        &self,
        request: Request<m::HibernateRequest>,
    ) -> Result<Response<Wanted>, Status> {
        Ok(self.wanted(request.into_inner().machine))
    }

    async fn wake(&self, request: Request<m::WakeRequest>) -> Result<Response<Wanted>, Status> {
        Ok(self.wanted(request.into_inner().machine))
    }

    async fn r#move(&self, request: Request<m::MoveRequest>) -> Result<Response<Placed>, Status> {
        let mut answer = self.placed(request.into_inner().machine);
        if self.no_worker_named {
            answer.moving = None;
        }
        Ok(Response::new(answer))
    }

    async fn create(&self, _: Request<m::CreateRequest>) -> Result<Response<Placed>, Status> {
        Ok(Response::new(self.placed("m-1".to_owned())))
    }

    async fn get(&self, request: Request<m::GetRequest>) -> Result<Response<Placed>, Status> {
        Ok(Response::new(self.placed(request.into_inner().machine)))
    }
}

#[async_trait]
impl c::cluster_server::Cluster for Fake {
    async fn events(
        &self,
        _: Request<c::EventsRequest>,
    ) -> Result<Response<BoxStream<c::Event>>, Status> {
        let fake = self.clone();
        let (send, events) = mpsc::channel(8);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            fake.told.store(true, Ordering::SeqCst);
            let what = match fake.reached {
                Some(reached) => c::event::What::MachinePhase(c::MachinePhase {
                    machine: "m-1".to_owned(),
                    from: fake.from.into(),
                    to: reached.into(),
                }),
                None => c::event::What::Changed(c::Changed {
                    of: c::changed::Of::Machine.into(),
                    id: "m-1".to_owned(),
                    gone: false,
                }),
            };
            let _ = send
                .send(Ok(c::Event {
                    at: 1,
                    time: None,
                    what: Some(what),
                }))
                .await;
            std::future::pending::<()>().await;
        });
        Ok(Response::new(Box::pin(ReceiverStream::new(events))))
    }
}

/// How long a wait that was overtaken may take to say so: the events tell of the other call at once, and vx reads the
/// machine on that event.
const WITHIN: Duration = Duration::from_secs(5);

async fn waited(last: u8, fake: Fake, words: &[&str]) -> (std::process::Output, Duration) {
    let address = Ipv4Addr::new(127, 96, 0, last);
    let listener = TcpListener::bind(SocketAddr::from((address, 7400)))
        .await
        .expect("a loopback address to listen on");
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(m::machine_server::MachineServer::new(fake.clone()))
            .add_service(c::cluster_server::ClusterServer::new(fake))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );
    let home = std::env::temp_dir().join("vx-wait-overtaken");
    let started = Instant::now();
    let output = tokio::time::timeout(
        WITHIN,
        tokio::process::Command::new(env!("CARGO_BIN_EXE_vx"))
            .args(words)
            .env("VIRTAX_API", address.to_string())
            .env("VIRTAX_API_KEY", "secret")
            .env("HOME", &home)
            .env("LOCALAPPDATA", &home)
            .env("NO_COLOR", "1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .unwrap_or_else(|_| {
        panic!("{words:?}: vx still waits after {WITHIN:?}, for what will not come")
    })
    .expect("vx runs");
    (output, started.elapsed())
}

/// The wait ended as overtaken: a conflict (4), in these words, with what it was for and what is wanted now.
fn overtaken(output: &std::process::Output, doing: &str, wanted: &str) {
    let said = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(4), "{said}");
    assert!(
        said.contains("error: something else was asked of the machine meanwhile"),
        "{said}"
    );
    assert!(said.contains("machine: m-1"), "{said}");
    assert!(said.contains(&format!("doing: {doing}")), "{said}");
    assert!(said.contains(&format!("wanted: {wanted}")), "{said}");
}

/// The issue's case: a start waited for, and a stop agreed before the machine is up.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_waited_for_ends_once_the_machine_is_stopped_meanwhile() {
    use model::Phase::*;
    let (output, took) = waited(
        1,
        Fake::new(Stopped, Running, Stopped),
        &["machine", "start", "m-1", "--wait"],
    )
    .await;
    overtaken(&output, "start", "stopped");
    assert!(took < WITHIN, "{took:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_waited_for_ends_once_the_machine_is_hibernated_meanwhile() {
    use model::Phase::*;
    let (output, _) = waited(
        2,
        Fake::new(Stopped, Running, Hibernated),
        &["machine", "start", "m-1", "--wait"],
    )
    .await;
    overtaken(&output, "start", "hibernated");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wake_waited_for_ends_once_the_machine_is_stopped_meanwhile() {
    use model::Phase::*;
    let (output, _) = waited(
        3,
        Fake::new(Hibernated, Running, Stopped),
        &["machine", "wake", "m-1", "--wait"],
    )
    .await;
    overtaken(&output, "wake", "stopped");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hibernation_waited_for_ends_once_the_machine_is_woken_meanwhile() {
    use model::Phase::*;
    let (output, _) = waited(
        4,
        Fake::new(Running, Hibernated, Running),
        &["machine", "hibernate", "m-1", "--wait"],
    )
    .await;
    overtaken(&output, "hibernate", "running");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hibernation_waited_for_ends_once_the_machine_is_stopped_meanwhile() {
    use model::Phase::*;
    let (output, _) = waited(
        5,
        Fake::new(Running, Hibernated, Stopped),
        &["machine", "hibernate", "m-1", "--wait"],
    )
    .await;
    overtaken(&output, "hibernate", "stopped");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pause_waited_for_ends_once_it_is_undone_meanwhile() {
    use model::Phase::*;
    let (output, _) = waited(
        6,
        Fake::new(Running, Paused, Running),
        &["machine", "pause", "m-1", "--wait"],
    )
    .await;
    overtaken(&output, "pause", "running");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resume_waited_for_ends_once_it_is_undone_meanwhile() {
    use model::Phase::*;
    let (output, _) = waited(
        7,
        Fake::new(Paused, Running, Paused),
        &["machine", "resume", "m-1", "--wait"],
    )
    .await;
    overtaken(&output, "resume", "paused");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_waited_for_ends_once_the_machine_is_started_before_it_stopped() {
    use model::Phase::*;
    let (output, _) = waited(
        8,
        Fake::new(Running, Stopped, Running),
        &["machine", "stop", "m-1", "--wait"],
    )
    .await;
    overtaken(&output, "stop", "running");
}

/// A stop is not overtaken by what is asked after it has stopped the machine: the event says it stopped, and the
/// start asked after it changes nothing of how the stop ended.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_is_not_overtaken_by_a_start_asked_after_it_stopped_the_machine() {
    use model::Phase::*;
    let mut fake = Fake::new(Running, Stopped, Running);
    fake.reached = Some(Stopped);
    let (output, _) = waited(9, fake, &["machine", "stop", "m-1", "--wait"]).await;
    let said = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{said}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "The machine m-1 is stopped.\n"
    );
}

/// Under --json the stop's answer is one read of its own, as it is after the event, never a record mixed from an
/// older read.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_that_stopped_answers_a_read_of_its_own() {
    use model::Phase::*;
    let mut fake = Fake::new(Running, Stopped, Running);
    fake.reached = Some(Stopped);
    let (output, _) = waited(15, fake, &["machine", "stop", "m-1", "--wait", "--json"]).await;
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let answer: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("the answer as JSON");
    assert_eq!(answer["machine"], "m-1", "{answer}");
    assert_eq!(answer["phase"], "stopped", "{answer}");
    // The read before the event had it running on wrk-0: nothing of that read is in the answer.
    assert!(answer.get("on").is_none(), "{answer}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_made_machine_waited_for_ends_once_it_is_stopped_meanwhile() {
    use model::Phase::*;
    let (output, _) = waited(
        10,
        Fake::new(Stopped, Running, Stopped),
        &["machine", "create", "dsk_1", "--wait"],
    )
    .await;
    overtaken(&output, "create", "stopped");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_waited_for_ends_once_the_machine_is_stopped_meanwhile() {
    use model::Phase::*;
    let mut fake = Fake::new(Running, Running, Stopped);
    fake.moving = true;
    let (output, _) = waited(
        11,
        fake,
        &["machine", "move", "m-1", "--to", "wrk-1", "--wait"],
    )
    .await;
    overtaken(&output, "move", "stopped");
}

/// A move whose answer named no worker ends too once the machine is stopped meanwhile, as the SDKs end it.
#[tokio::test(flavor = "multi_thread")]
async fn a_move_that_named_no_worker_ends_once_the_machine_is_stopped_meanwhile() {
    use model::Phase::*;
    let mut fake = Fake::new(Running, Running, Stopped);
    fake.moving = true;
    fake.no_worker_named = true;
    fake.reached = Some(Stopped);
    let (output, _) = waited(14, fake, &["machine", "move", "m-1", "--wait"]).await;
    overtaken(&output, "move", "stopped");
}

/// A move whose machine is found on a third worker with nothing under way was moved on, or placed again, before a
/// read saw it land: overtaken, as the SDKs end it.
#[tokio::test(flavor = "multi_thread")]
async fn a_move_waited_for_ends_once_the_machine_is_found_on_a_third_worker() {
    use model::Phase::*;
    let mut fake = Fake::new(Running, Running, Running);
    fake.moving = true;
    fake.third_worker = true;
    let (output, _) = waited(
        12,
        fake,
        &["machine", "move", "m-1", "--to", "wrk-1", "--wait"],
    )
    .await;
    overtaken(&output, "move", "running");
}

/// The failure as JSON, as the other failures are given.
#[tokio::test(flavor = "multi_thread")]
async fn an_overtaken_wait_is_given_as_json_as_the_other_failures_are() {
    use model::Phase::*;
    let (output, _) = waited(
        13,
        Fake::new(Stopped, Running, Stopped),
        &["machine", "start", "m-1", "--wait", "--json"],
    )
    .await;
    assert_eq!(output.status.code(), Some(4));
    // What is being done is said first, as with a call-off; the failure is the last line.
    let text = String::from_utf8_lossy(&output.stderr);
    let said: serde_json::Value =
        serde_json::from_str(text.lines().last().expect("a line")).expect("the failure as JSON");
    assert_eq!(said["failure"], "conflict", "{said}");
    assert_eq!(
        said["reason"], "something else was asked of the machine meanwhile",
        "{said}"
    );
    assert_eq!(said["machine"], "m-1", "{said}");
    assert_eq!(said["doing"], "start", "{said}");
    assert_eq!(said["wanted"], "stopped", "{said}");
}
