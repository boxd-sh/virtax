//! A machine carried on (a point's copy, a wake, a move) runs on under a new
//! vmm: the connections init had stay open in the machine, and the first
//! byte init writes on one of them is answered with a reset, ending every
//! call on it. The vmm makes the ask of how the machine's command ends on a
//! connection of its own (`virtax_vmm::call::on_its_own`), so that its
//! answer, written when its wait is up, ends no other call.

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::{Assets, assets, root};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, watch};
use tokio_stream::wrappers::ReceiverStream;
use tonic::transport::Channel;
use virtax_init_proto::init::init_client::InitClient;
use virtax_init_proto::init::{EndedRequest, ExecRequest};
use virtax_program::testing::Running;
use virtax_vmm::call::{Connections, ENDED, on_its_own};

const EXEC: &str = "/virtax.init.Init/Exec";

/// Init, with its ask of how the command ended waiting a second, not half
/// a minute.
async fn started(assets: &Assets) -> Running {
    let at = assets.directory.path().join("channel");
    let mut running = Running::start_with(
        root().to_str().expect("a path in UTF-8"),
        &[
            "--library",
            &assets.library,
            "--assets",
            assets.directory.path().to_str().expect("a path in UTF-8"),
            "--unix",
            at.to_str().expect("a path in UTF-8"),
        ],
        &[("VIRTAX_INIT_ENDED_WAIT_MS", "1000")],
    );
    let _ = virtax_program::testing::unix(&mut running, &at).await;
    running
}

/// A way to init as a vmm is: carried on, the connections made before it
/// pass nothing more to init, and the first byte init writes on one closes
/// it, as the new vmm resets a connection it does not know; those made
/// after it are the new vmm's, and go through.
fn way_to(to: PathBuf, at: PathBuf) -> watch::Sender<bool> {
    let (carry, carried) = watch::channel(false);
    let listener = tokio::net::UnixListener::bind(&at).expect("the way listens");
    tokio::spawn(async move {
        loop {
            let Ok((caller, _)) = listener.accept().await else {
                return;
            };
            let Ok(init) = tokio::net::UnixStream::connect(&to).await else {
                return;
            };
            let before = !*carried.borrow();
            let (mut from_caller, mut to_caller) = caller.into_split();
            let (mut from_init, mut to_init) = init.into_split();
            let (reset, mut resetting) = tokio::sync::oneshot::channel::<()>();
            let up = carried.clone();
            tokio::spawn(async move {
                let mut buffer = vec![0; 65536];
                loop {
                    let read = tokio::select! {
                        read = from_caller.read(&mut buffer) => read,
                        _ = &mut resetting => return,
                    };
                    let Ok(read) = read else { return };
                    if read == 0 || (before && *up.borrow()) {
                        let _ = (&mut resetting).await;
                        return;
                    }
                    if to_init.write_all(&buffer[..read]).await.is_err() {
                        return;
                    }
                }
            });
            let down = carried.clone();
            tokio::spawn(async move {
                let mut buffer = vec![0; 65536];
                loop {
                    let Ok(read) = from_init.read(&mut buffer).await else {
                        return;
                    };
                    if read == 0 {
                        return;
                    }
                    if before && *down.borrow() {
                        let _ = reset.send(());
                        return;
                    }
                    if to_caller.write_all(&buffer[..read]).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    carry
}

fn alive(pid: &Path) -> bool {
    std::fs::read_to_string(pid)
        .ok()
        .and_then(|pid| pid.trim().parse::<i32>().ok())
        .is_some_and(|pid| Path::new(&format!("/proc/{pid}")).exists())
}

/// A command run without keep, writing nothing, in a machine carried on
/// while the worker's ask of how the command ends waits: the ask's answer
/// resets its own connection only, and the command runs on, as before
/// that ask was made.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_writing_nothing_runs_on_in_a_machine_carried_on_while_its_end_is_asked() {
    let assets = assets();
    let running = started(&assets).await;
    let way = assets.directory.path().join("vmm");
    let carry = way_to(assets.directory.path().join("channel"), way.clone());
    let mut connections = Connections::default();
    let open = || virtax_guest_program::unix_channel(&way);
    let pid = assets.directory.path().join("pid");
    let (send, receive) = mpsc::channel(4);
    send.send(ExecRequest {
        command: vec![
            "sh".into(),
            "-c".into(),
            format!("echo $$ > {}; exec sleep 1000", pid.display()),
        ],
        user: Some(nix::unistd::getuid().to_string()),
        ..ExecRequest::default()
    })
    .await
    .unwrap();
    let mut answers = InitClient::new(connections.of(on_its_own(EXEC), 1, open))
        .exec(ReceiverStream::new(receive))
        .await
        .unwrap()
        .into_inner();
    tokio::spawn(async move { while answers.message().await.ok().flatten().is_some() {} });
    let mut asking = InitClient::new(connections.of(on_its_own(ENDED), 1, open));
    let asked = tokio::spawn(async move { asking.ended(EndedRequest { after: 0 }).await });
    for _ in 0..50 {
        if alive(&pid) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(alive(&pid), "the command runs");
    // The ask reaches init before the machine is carried on, as the
    // worker's is: one is waiting most of the time.
    tokio::time::sleep(Duration::from_millis(300)).await;
    carry.send_replace(true);
    // The ask's answer comes after its second, on its own connection, and
    // the reset with it.
    let _ = tokio::time::timeout(Duration::from_secs(5), asked).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(
        alive(&pid),
        "the command of the exec runs on: its connection was written on by nothing"
    );
    drop(send);
    assert!(running.stop().await.success());
}

/// After a carry-on, the ask whose connection was reset is made again on a
/// new one, as the worker asks again, and is answered there: what the ask
/// is for still reaches the worker.
#[tokio::test(flavor = "multi_thread")]
async fn the_ask_of_how_the_command_ends_is_answered_again_on_a_new_connection_after_a_carry_on() {
    let assets = assets();
    let running = started(&assets).await;
    let way = assets.directory.path().join("vmm");
    let carry = way_to(assets.directory.path().join("channel"), way.clone());
    let mut connections = Connections::default();
    let open = || virtax_guest_program::unix_channel(&way);
    let ask = |channel: Channel| async move {
        tokio::time::timeout(
            Duration::from_secs(10),
            InitClient::new(channel).ended(EndedRequest { after: 0 }),
        )
        .await
        .expect("the ask is answered, or fails, in time")
    };
    let first = tokio::spawn(ask(connections.of(true, 1, open)));
    tokio::time::sleep(Duration::from_millis(200)).await;
    carry.send_replace(true);
    assert!(
        first.await.unwrap().is_err(),
        "the ask on the connection from before the carry-on fails at its answer"
    );
    assert!(connections.broke(true, 1), "its connection is let go");
    let again = ask(connections.of(true, 1, open)).await;
    assert!(
        again.is_ok(),
        "asked again on a new connection, it is answered: {again:?}"
    );
    assert!(running.stop().await.success());
}
