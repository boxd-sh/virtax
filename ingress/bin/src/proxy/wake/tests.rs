use std::net::{IpAddr, Ipv4Addr};

use tokio::sync::watch;

use super::*;
use crate::state::{HostName, HostTarget, Machine, Mode, View};

/// The cluster as a fake control would have it: what it was asked to wake.
#[derive(Default)]
struct Cluster {
    asked: Mutex<Vec<(MachineId, HostId)>>,
}

struct Asking(Arc<Cluster>);

impl Asker for Asking {
    fn wake(&self, machine: &MachineId, host: &HostId) -> Asked {
        self.0
            .asked
            .lock()
            .unwrap()
            .push((machine.clone(), host.clone()));
        Box::pin(async { Ok(()) })
    }
}

const AT: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 64, 0, 3));

fn view(phase: Phase) -> Arc<View> {
    Arc::new(View {
        machines: vec![Machine {
            id: MachineId::from("m"),
            address: Some(AT),
            on: None,
            phase,
            wanted: None,
            nets: Vec::new(),
        }],
        ..Default::default()
    })
}

fn host(wakes: bool) -> Host {
    Host {
        id: HostId::from("hst_one"),
        hostname: HostName::try_from(String::from("app.example.test")).unwrap(),
        mode: Mode::Pass,
        to: Some(HostTarget {
            machine: MachineId::from("m"),
            port: 80,
        }),
        from: None,
        proxy_protocol: false,
        wakes,
    }
}

fn wakes() -> (Wakes, Arc<Cluster>) {
    let cluster = Arc::new(Cluster::default());
    (Wakes::new(Arc::new(Asking(cluster.clone()))), cluster)
}

/// Connections for a hibernated machine's host that wakes are held, the
/// cluster is asked once however many arrive while it wakes, and each goes
/// on to the machine the moment this node's view shows it running.
#[tokio::test(start_paused = true)]
async fn connections_are_held_while_the_machine_wakes_and_carried_on_once_it_runs() {
    let (wakes, cluster) = wakes();
    let (tell, learned) = watch::channel(view(Phase::Hibernated));
    let host = host(true);
    let held: Vec<_> = (0..3)
        .map(|_| {
            let (wakes, learned, host) = (wakes.clone(), learned.clone(), host.clone());
            tokio::spawn(async move { wakes.reach(&learned, &host).await })
        })
        .collect();
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(held.iter().all(|one| !one.is_finished()), "they are held");
    assert_eq!(
        *cluster.asked.lock().unwrap(),
        vec![(MachineId::from("m"), HostId::from("hst_one"))],
        "one wake for every connection that arrived while it wakes"
    );
    tell.send_replace(view(Phase::Running));
    for one in held {
        assert_eq!(one.await.unwrap().unwrap(), SocketAddr::new(AT, 80));
    }
}

/// A machine that does not run within ten seconds is answered as one that
/// does not answer, and a connection after that may ask again.
#[tokio::test(start_paused = true)]
async fn a_machine_not_running_after_ten_seconds_is_answered_as_not_running() {
    let (wakes, cluster) = wakes();
    let (_tell, learned) = watch::channel(view(Phase::Hibernated));
    let started = Instant::now();
    let reached = wakes.reach(&learned, &host(true)).await;
    assert!(matches!(
        reached,
        Err(Unreachable::NotRunning {
            phase: Phase::Hibernated,
            ..
        })
    ));
    assert!(started.elapsed() >= WAKING && started.elapsed() < WAKING + Duration::from_secs(1));
    assert_eq!(cluster.asked.lock().unwrap().len(), 1);
    let _ = wakes.reach(&learned, &host(true)).await;
    assert_eq!(cluster.asked.lock().unwrap().len(), 2, "asked again later");
}

/// Only a hibernated machine is woken, and only for a host that wakes: a
/// stopped or a paused machine, or a host that does not wake, is answered at
/// once and the cluster is asked nothing.
#[tokio::test(start_paused = true)]
async fn only_a_hibernated_machine_of_a_host_that_wakes_is_woken() {
    let (wakes, cluster) = wakes();
    for (phase, wakes_it) in [
        (Phase::Stopped, true),
        (Phase::Paused, true),
        (Phase::Hibernated, false),
    ] {
        let (_tell, learned) = watch::channel(view(phase));
        let started = Instant::now();
        let reached = wakes.reach(&learned, &host(wakes_it)).await;
        assert!(
            matches!(reached, Err(Unreachable::NotRunning { phase: found, .. }) if found == phase)
        );
        assert_eq!(started.elapsed(), Duration::ZERO, "answered at once");
    }
    assert!(cluster.asked.lock().unwrap().is_empty());
    let (_tell, learned) = watch::channel(view(Phase::Running));
    assert_eq!(
        wakes.reach(&learned, &host(true)).await.unwrap(),
        SocketAddr::new(AT, 80)
    );
    assert!(
        cluster.asked.lock().unwrap().is_empty(),
        "a running one is not woken"
    );
}

/// What happens to a machine woken for a host, once it ran: none, or its
/// one connection left before it ran.
async fn woken_and_asleep_again(
    stays: bool,
) -> (Wakes, Arc<Cluster>, watch::Sender<Arc<View>>, Learned) {
    let (wakes, cluster) = wakes();
    let (tell, learned) = watch::channel(view(Phase::Hibernated));
    let first = {
        let (wakes, learned) = (wakes.clone(), learned.clone());
        tokio::spawn(async move { wakes.reach(&learned, &host(true)).await })
    };
    tokio::time::sleep(Duration::from_millis(1500)).await;
    if !stays {
        first.abort();
    }
    tell.send_replace(view(Phase::Running));
    match first.await {
        Ok(reached) => assert_eq!(reached.unwrap(), SocketAddr::new(AT, 80)),
        Err(left) => assert!(left.is_cancelled()),
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    tell.send_replace(view(Phase::Hibernated));
    (wakes, cluster, tell, learned)
}

/// The next connection for a machine that ran after it was woken and sleeps
/// again: the cluster is asked again, and it goes on to the machine once it
/// runs.
async fn woken_again_for_the_next(stays: bool) {
    let (wakes, cluster, tell, learned) = woken_and_asleep_again(stays).await;
    let next = {
        let (wakes, learned) = (wakes.clone(), learned.clone());
        tokio::spawn(async move { wakes.reach(&learned, &host(true)).await })
    };
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(cluster.asked.lock().unwrap().len(), 2, "asked again");
    tell.send_replace(view(Phase::Running));
    assert_eq!(next.await.unwrap().unwrap(), SocketAddr::new(AT, 80));
}

/// A machine that ran for the connection it was woken for, and sleeps again,
/// is woken again for the next connection, however soon.
#[tokio::test(start_paused = true)]
async fn a_machine_that_ran_and_sleeps_again_is_woken_for_the_next_connection() {
    woken_again_for_the_next(true).await;
}

/// So is one whose connection left before it ran.
#[tokio::test(start_paused = true)]
async fn a_machine_woken_for_a_connection_that_left_is_woken_again_once_it_slept() {
    woken_again_for_the_next(false).await;
}
