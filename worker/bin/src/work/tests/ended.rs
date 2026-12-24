//! How an oci machine's command ended: its worker asks its init, reports
//! the end after which the machine goes off, and nothing else.

use std::sync::LazyLock;

use super::*;

/// The ends the stand-in init of each machine has, and how often it was
/// asked: a machine with none listed has an init that does not know the
/// question.
static ENDS: LazyLock<Mutex<BTreeMap<String, Vec<init::End>>>> = LazyLock::new(Mutex::default);
static ASKED: LazyLock<Mutex<BTreeMap<String, Vec<u64>>>> = LazyLock::new(Mutex::default);

/// The machines whose init answers an end after which they go off only once
/// they have gone off, that long after; and those whose answer is on its way.
static SLOWLY: LazyLock<Mutex<BTreeMap<String, Duration>>> = LazyLock::new(Mutex::default);
static ON_ITS_WAY: LazyLock<Mutex<BTreeSet<String>>> = LazyLock::new(Mutex::default);

/// The machines whose init does not answer their Begin yet.
static BEGINS_LATER: LazyLock<Mutex<BTreeSet<String>>> = LazyLock::new(Mutex::default);

pub(super) fn begins_later(machine: &str) -> bool {
    BEGINS_LATER.lock().unwrap().contains(machine)
}

pub(super) fn begin_later(machine: &str, later: bool) {
    let mut held = BEGINS_LATER.lock().unwrap();
    match later {
        true => held.insert(machine.to_owned()),
        false => held.remove(machine),
    };
}

pub(super) fn goes_off_slowly(machine: &str) -> Option<Duration> {
    SLOWLY.lock().unwrap().get(machine).copied()
}

pub(super) fn on_its_way(machine: &str) {
    ON_ITS_WAY.lock().unwrap().insert(machine.to_owned());
}

pub(super) fn ends(machine: &str) -> Option<Vec<init::End>> {
    ENDS.lock().unwrap().get(machine).cloned()
}

pub(super) fn asked(machine: &str, after: u64) {
    ASKED
        .lock()
        .unwrap()
        .entry(machine.to_owned())
        .or_default()
        .push(after);
}

pub(super) fn asks(machine: &str) -> Vec<u64> {
    ASKED
        .lock()
        .unwrap()
        .get(machine)
        .cloned()
        .unwrap_or_default()
}

pub(super) fn has(machine: &str, ends: Vec<init::End>) {
    ENDS.lock().unwrap().insert(machine.to_owned(), ends);
}

pub(super) fn end(number: u64, code: i32, goes_off: bool) -> init::End {
    init::End {
        number,
        how: Some(init::end::How::Code(code)),
        goes_off,
    }
}

/// Makes oci machine `machine` and waits until it runs.
async fn running(bench: &Bench, machine: &str, address: &str) {
    let volume = format!("{machine}.root");
    want(
        &bench.local,
        Want::Volume {
            volume: volume.as_str().into(),
            size: 64 * MIB,
            over: Vec::new(),
        },
    )
    .await;
    want(
        &bench.local,
        Want::Create {
            machine: machine.into(),
            shape: Shape {
                cpus: 1,
                memory: 64 * MIB,
                boot: "root".into(),
                nets: eth0(address),
            },
            boot: Boot::Kernel {
                kernel: "/kernel".into(),
                command_line: String::new(),
                assets: None,
            },
            disks: vec![Disk {
                name: "root".into(),
                volume: volume.as_str().into(),
            }],
            begin: Some(begin_of(machine, &[])),
        },
    )
    .await;
    want(&bench.local, phase_of(machine, Phase::Running)).await;
}

fn machine_of(bench: &Bench, machine: &str) -> Machine {
    bench.local.state().machines[&MachineId::from(machine)].clone()
}

/// Waits until `done` holds of `machine` in the record, or `within`.
async fn until(
    bench: &Bench,
    machine: &str,
    within: Duration,
    done: impl Fn(&Machine) -> bool,
) -> bool {
    tokio::time::timeout(within, async {
        while !done(&machine_of(bench, machine)) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .is_ok()
}

/// The end after which the machine goes off is reported, with how it ended,
/// and the cluster wants the machine stopped.
#[tokio::test]
async fn the_end_after_which_the_machine_goes_off_is_reported() {
    let bench = Bench::new().await;
    has("m-end", Vec::new());
    running(&bench, "m-end", "10.64.0.3").await;
    has("m-end", vec![end(1, 3, true)]);
    assert!(
        until(&bench, "m-end", Duration::from_secs(15), |found| found
            .ended
            == Some(crate::state::Ended::Code(3)))
        .await,
        "the end is in the record: {:?}",
        machine_of(&bench, "m-end").ended
    );
    assert_eq!(machine_of(&bench, "m-end").wanted, Phase::Stopped);
    assert!(
        asks("m-end").contains(&1),
        "the end answered is heard: asked past it ({:?})",
        asks("m-end")
    );
    bench.end().await;
}

/// An end after which init starts the command again is not reported, and
/// the machine runs on.
#[tokio::test]
async fn an_end_after_which_the_command_is_started_again_is_not_reported() {
    let bench = Bench::new().await;
    has("m-again", vec![end(1, 1, false), end(2, 1, false)]);
    running(&bench, "m-again", "10.64.0.4").await;
    assert!(
        until(&bench, "m-again", Duration::from_secs(15), |_| asks(
            "m-again"
        )
        .contains(&2))
        .await,
        "both ends are asked past: {:?}",
        asks("m-again")
    );
    let found = machine_of(&bench, "m-again");
    assert_eq!(found.ended, None);
    assert_eq!(found.wanted, Phase::Running);
    bench.end().await;
}

/// A machine a person stopped shows no end, whatever its init says while it
/// stops: its init is asked to stop it gently, and the command's end comes
/// back while the vmm still runs.
#[tokio::test]
async fn a_machine_stopped_by_a_person_shows_no_end() {
    let bench = Bench::new().await;
    has("m-stop", Vec::new());
    running(&bench, "m-stop", "10.64.0.5").await;
    assert!(
        until(&bench, "m-stop", Duration::from_secs(15), |_| !asks(
            "m-stop"
        )
        .is_empty())
        .await,
        "its init is asked"
    );
    *bench.processes.stop_takes.lock().unwrap() = Duration::from_secs(2);
    bench
        .local
        .change(|state| {
            if let Some(found) = state.machines.get_mut(&MachineId::from("m-stop")) {
                found.wanted = Phase::Stopped;
                found.gently = Some(Duration::from_secs(10));
            }
        })
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while bench.processes.stops.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("its init is asked to stop it");
    has("m-stop", vec![end(1, 143, true)]);
    want(&bench.local, phase_of("m-stop", Phase::Stopped)).await;
    assert!(
        asks("m-stop").len() >= 2,
        "its init was asked while it stopped: {:?}",
        asks("m-stop")
    );
    assert_eq!(machine_of(&bench, "m-stop").ended, None);
    bench.end().await;
}

/// An end the record already has is not reported again, as a worker asking
/// from the beginning hears it once more: the machine runs on.
#[tokio::test]
async fn an_end_the_record_has_is_not_reported_again() {
    let bench = Bench::new().await;
    has("m-had", Vec::new());
    running(&bench, "m-had", "10.64.0.6").await;
    bench
        .local
        .change(|state| {
            if let Some(found) = state.machines.get_mut(&MachineId::from("m-had")) {
                found.ended = Some(crate::state::Ended::Code(3));
            }
        })
        .unwrap();
    has("m-had", vec![end(1, 3, true)]);
    assert!(
        until(&bench, "m-had", Duration::from_secs(15), |_| asks("m-had")
            .contains(&1))
        .await,
        "the end is heard: {:?}",
        asks("m-had")
    );
    assert_eq!(machine_of(&bench, "m-had").wanted, Phase::Running);
    bench.end().await;
}

/// An init that does not know the question is asked once, and not again.
#[tokio::test]
async fn an_init_that_does_not_know_the_question_is_asked_no_more() {
    let bench = Bench::new().await;
    running(&bench, "m-old", "10.64.0.7").await;
    assert!(
        until(&bench, "m-old", Duration::from_secs(15), |_| !asks("m-old")
            .is_empty())
        .await,
        "its init is asked"
    );
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(asks("m-old"), [0], "asked once, from the beginning");
    bench.end().await;
}

/// The record takes the end and the vmm's own end in either order. Before
/// the tenth rules both end the same: stopped, with how its command ended.
/// From them, as the record has it (#2022), an end told once the machine is
/// wanted stopped is not kept: the vmm's own end taken first, then the end,
/// ends stopped with no end; the end first, with it.
#[test]
fn an_end_and_the_machine_stopping_in_either_order_end_as_the_record_has_it() {
    let ended = Change::Ended {
        machine: "m".into(),
        how: crate::state::Ended::Signal(String::from("KILL")),
    };
    let stopped = Change::Transition {
        machine: "m".into(),
        to: Phase::Stopped,
        on: "worker-0".into(),
    };
    let kill = Some(crate::state::Ended::Signal(String::from("KILL")));
    for (tenth, order, ends) in [
        (false, [&ended, &stopped], kill.clone()),
        (false, [&stopped, &ended], kill.clone()),
        (true, [&ended, &stopped], kill.clone()),
        (true, [&stopped, &ended], None),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let local = Local::open(
            "worker-0".into(),
            directory.path().join("record.json"),
            || State::new(64 * MIB, Vec::new()),
        )
        .unwrap();
        if tenth {
            local.at_the_tenth_rules();
        }
        local
            .change(|state| {
                state.machines.insert(
                    "m".into(),
                    Machine {
                        interrupt_controller: crate::state::InterruptController::GicV3,
                        most: None,
                        shape: Shape {
                            cpus: 1,
                            memory: 64 * MIB,
                            boot: "root".into(),
                            nets: Vec::new(),
                        },
                        boot: Boot::Kernel {
                            kernel: "/kernel".into(),
                            command_line: String::new(),
                            assets: None,
                        },
                        disks: Vec::new(),
                        on: Some("worker-0".into()),
                        phase: Phase::Running,
                        wanted: Phase::Running,
                        from: None,
                        begin: None,
                        regions: Vec::new(),
                        moving: None,
                        gently: None,
                        held_still_at_most: None,
                        ended: None,
                        arriving: None,
                    },
                );
            })
            .unwrap();
        for change in order {
            local.register(change.clone());
        }
        let found = &local.state().machines[&MachineId::from("m")];
        assert_eq!(
            (found.phase, found.ended.clone()),
            (Phase::Stopped, ends.clone()),
            "tenth rules {tenth}, the end {}",
            match std::ptr::eq(order[0], &ended) {
                true => "first",
                false => "after the vmm's own",
            }
        );
    }
}

/// An end init answers as the machine goes off, the vmm gone before the
/// answer reaches the worker, is reported all the same, before the vmm's own
/// end is.
#[tokio::test]
async fn an_end_answered_as_the_machine_goes_off_is_reported() {
    let bench = Bench::new().await;
    has("m-last", Vec::new());
    SLOWLY
        .lock()
        .unwrap()
        .insert("m-last".to_owned(), Duration::from_millis(1500));
    running(&bench, "m-last", "10.64.0.8").await;
    assert!(
        until(&bench, "m-last", Duration::from_secs(15), |_| !asks(
            "m-last"
        )
        .is_empty())
        .await,
        "its init is asked"
    );
    has("m-last", vec![end(1, 9, true)]);
    tokio::time::timeout(Duration::from_secs(10), async {
        while !ON_ITS_WAY.lock().unwrap().contains("m-last") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the end is on its way");
    // A change of the machine wakes a pass, which finds its vmm gone while
    // the answer is still on its way.
    bench
        .local
        .change(|state| {
            if let Some(found) = state.machines.get_mut(&MachineId::from("m-last")) {
                found.gently = Some(Duration::from_secs(1));
            }
        })
        .unwrap();
    assert!(
        until(&bench, "m-last", Duration::from_secs(15), |found| found
            .ended
            == Some(crate::state::Ended::Code(9)))
        .await,
        "the end is in the record: {:?}",
        machine_of(&bench, "m-last")
    );
    bench.end().await;
}

/// The ends are asked only once init has answered this run's Begin: a
/// machine made from another machine's point has that machine's ends in its
/// init until its own Begin is heard, and asked before, it would be told the
/// other machine's last end.
#[tokio::test]
async fn the_ends_are_asked_only_once_init_answered_the_run_s_begin() {
    let bench = Bench::new().await;
    let machine = "m-before-begin";
    has(machine, vec![end(1, 9, true)]);
    begin_later(machine, true);
    let volume = format!("{machine}.root");
    want(
        &bench.local,
        Want::Volume {
            volume: volume.as_str().into(),
            size: 64 * MIB,
            over: Vec::new(),
        },
    )
    .await;
    want(
        &bench.local,
        Want::Create {
            machine: machine.into(),
            shape: Shape {
                cpus: 1,
                memory: 64 * MIB,
                boot: "root".into(),
                nets: eth0("10.64.0.11"),
            },
            boot: Boot::Kernel {
                kernel: "/kernel".into(),
                command_line: String::new(),
                assets: None,
            },
            disks: vec![Disk {
                name: "root".into(),
                volume: volume.as_str().into(),
            }],
            begin: Some(begin_of(machine, &[])),
        },
    )
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(
        asks(machine),
        Vec::<u64>::new(),
        "nothing is asked before init answers the run's Begin"
    );
    begin_later(machine, false);
    assert!(
        until(&bench, machine, Duration::from_secs(15), |found| found
            .ended
            == Some(crate::state::Ended::Code(9)))
        .await,
        "asked once the Begin is answered"
    );
    bench.end().await;
}

/// The asks of a machine whose vmm listens no more end: a failed ask through
/// a socket nobody listens on is not made again.
#[tokio::test]
async fn the_asks_end_once_the_vmm_listens_no_more() {
    let directory = tempfile::tempdir().unwrap();
    let cluster = Local::open(
        "worker-0".into(),
        directory.path().join("record.json"),
        || State::new(64 * MIB, Vec::new()),
    )
    .unwrap();
    let asking = std::sync::atomic::AtomicBool::new(false);
    let gone = tokio::time::timeout(
        Duration::from_secs(5),
        crate::work::ask_ends_until_gone(
            &directory.path().join("no-vmm.sock"),
            &cluster,
            &MachineId::from("m-gone"),
            &asking,
        ),
    )
    .await;
    assert!(gone.is_ok(), "the asks end at once");
    assert!(!asking.load(std::sync::atomic::Ordering::Acquire));
}

/// An ask that fails while the vmm still listens (it refuses calls while the
/// machine is paused or held still) is made again after a pause that doubles,
/// to half a minute at most: in a minute and a half, seven asks, not ninety.
#[tokio::test(start_paused = true)]
async fn a_failing_ask_is_made_again_less_and_less_often() {
    let directory = tempfile::tempdir().unwrap();
    let socket = directory.path().join("refusing.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counting = Arc::clone(&calls);
    tokio::spawn(async move {
        while let Ok((connection, _)) = listener.accept().await {
            counting.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            drop(connection);
        }
    });
    let cluster = Local::open(
        "worker-0".into(),
        directory.path().join("record.json"),
        || State::new(64 * MIB, Vec::new()),
    )
    .unwrap();
    let asking = std::sync::atomic::AtomicBool::new(false);
    let _ = tokio::time::timeout(
        Duration::from_secs(90),
        crate::work::ask_ends_until_gone(&socket, &cluster, &MachineId::from("m-paused"), &asking),
    )
    .await;
    let calls = calls.load(std::sync::atomic::Ordering::SeqCst);
    assert!(
        (5..=20).contains(&calls),
        "the asks back off to half a minute: {calls} connections in a minute and a half, where an ask a second would make some 180"
    );
}

/// An end is reported only as an exit code, 0 to 255, or a signal's name of
/// capital letters and digits with + or -, at most sixteen bytes: what init
/// tells is the guest's own text.
#[test]
fn an_end_is_reported_only_as_an_exit_code_or_a_signal_s_name() {
    let of = |how: init::end::How| {
        crate::work::ended_as(&init::End {
            number: 1,
            how: Some(how),
            goes_off: true,
        })
    };
    use crate::state::Ended;
    use init::end::How;
    assert_eq!(of(How::Code(0)), Some(Ended::Code(0)));
    assert_eq!(of(How::Code(127)), Some(Ended::Code(127)));
    assert_eq!(of(How::Code(255)), Some(Ended::Code(255)));
    assert_eq!(of(How::Code(-1)), None);
    assert_eq!(of(How::Code(256)), None);
    assert_eq!(
        of(How::Signal("KILL".into())),
        Some(Ended::Signal("KILL".into()))
    );
    assert_eq!(
        of(How::Signal("RTMIN+15".into())),
        Some(Ended::Signal("RTMIN+15".into()))
    );
    for name in [
        "",
        "kill",
        "KILL\n",
        "TERM ",
        "SIGNALWITHALONGNAME",
        "\u{1F4A5}",
    ] {
        assert_eq!(of(How::Signal(name.into())), None, "{name:?}");
    }
    assert_eq!(
        crate::work::ended_as(&init::End {
            number: 1,
            how: None,
            goes_off: true,
        }),
        None
    );
}

/// A machine whose memory is carried on (woken here, as one made from a
/// point is) has its init begun already, and still its ends are asked only
/// once init has answered this run's Begin: what its init carried is told
/// from then.
#[tokio::test]
async fn a_carried_machine_s_ends_are_asked_only_once_init_answered_the_run_s_begin() {
    let bench = Bench::new().await;
    let machine = "m-woken";
    has(machine, Vec::new());
    running(&bench, machine, "10.64.0.12").await;
    want(
        &bench.local,
        Want::Want {
            machine: machine.into(),
            phase: Phase::Hibernated,
        },
    )
    .await;
    want(&bench.local, phase_of(machine, Phase::Hibernated)).await;
    has(machine, vec![end(1, 9, true)]);
    let before = asks(machine).len();
    begin_later(machine, true);
    want(
        &bench.local,
        Want::Want {
            machine: machine.into(),
            phase: Phase::Running,
        },
    )
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(
        asks(machine).len(),
        before,
        "nothing is asked of the woken machine before init answers the run's Begin"
    );
    begin_later(machine, false);
    assert!(
        until(&bench, machine, Duration::from_secs(15), |found| found
            .ended
            == Some(crate::state::Ended::Code(9)))
        .await,
        "asked once the Begin is answered"
    );
    bench.end().await;
}
