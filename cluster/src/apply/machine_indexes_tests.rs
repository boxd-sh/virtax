//! The machines' indexes over a random run of the changes that write
//! machines: after every change each index holds what a scan of the rows
//! gives, and each value's rows read through the index come in the order a
//! walk of the table gives them.

use std::collections::BTreeMap;

use super::*;
use crate::state::table::{Has, Index};
use crate::state::{Kind as _, MachineMoving, Table};

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % sides
    }

    fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[usize::try_from(self.roll(of.len() as u64)).expect("small")]
    }
}

fn scanned<I: Index<Machines>>(table: &Table<Machines>) -> Vec<(I::Value, Vec<String>)> {
    let mut by: BTreeMap<I::Value, Vec<String>> = BTreeMap::new();
    for row in table.scan(..) {
        for value in I::values(row) {
            by.entry(value).or_default().push(Machines::key(row));
        }
    }
    for keys in by.values_mut() {
        keys.sort();
        keys.dedup();
    }
    by.into_iter().collect()
}

/// Index `I` against a scan, and each of its values read in blob order
/// against a walk of the table; the number of values it holds.
fn agrees<I: Index<Machines>>(state: &State, what: &str) -> usize
where
    <Machines as crate::state::Kind>::Indexes: Has<Machines, I>,
{
    let table = state.table::<Machines>();
    let entries = table.entries::<I>();
    assert_eq!(
        entries,
        scanned::<I>(table),
        "{what}: index {} against a scan",
        I::NAME
    );
    for (value, keys) in &entries {
        let read: Vec<&str> = table
            .by_in_order::<I>(value.clone()..=value.clone())
            .map(|machine| machine.id.as_str())
            .collect();
        let walked: Vec<&str> = table
            .in_order()
            .filter(|machine| I::values(machine).into_iter().any(|held| held == *value))
            .map(|machine| machine.id.as_str())
            .collect();
        assert_eq!(read, walked, "{what}: {} {value:?} in blob order", I::NAME);
        assert_eq!(
            table.count::<I>(value),
            u64::try_from(keys.len()).expect("small"),
            "{what}: {} {value:?} counted",
            I::NAME
        );
    }
    entries.len()
}

fn applied(state: &mut State, change: Change) -> Outcome {
    apply_to(
        state,
        proto::Change {
            change: Some(change),
        },
    )
}

fn reported(state: &mut State, reported: Reported) -> Outcome {
    applied(
        state,
        Change::Reported(proto::Reported {
            reported: Some(reported),
            ..Default::default()
        }),
    )
}

fn worker(state: &mut State, name: &str, at: &str) {
    applied(
        state,
        Change::Join(proto::JoinNode {
            name: String::from(name),
            at: String::from(at),
            kind: proto::NodeKind::Worker as i32,
            applies: None,
            has: Some(virtax_machine::proto::Has {
                architecture: virtax_machine::proto::Architecture::X8664 as i32,
                interrupt_controllers: Vec::new(),
            }),
        }),
    );
    applied(
        state,
        Change::Health(proto::FoundHealth {
            node: String::from(name),
            found: proto::Found::Alive as i32,
        }),
    );
    applied(
        state,
        Change::Capacity(proto::Capacity {
            node: String::from(name),
            cpus: 10_000,
            memory_total: 1 << 40,
            ..Default::default()
        }),
    );
}

fn disk(state: &mut State, id: &str) {
    applied(
        state,
        Change::CreateDisk(proto::CreateDisk {
            id: String::from(id),
            made: None,
            size: 1 << 30,
            described: None,
            live: format!("{id}-live"),
            base: format!("{id}-base"),
        }),
    );
    reported(
        state,
        Reported::Ready(proto::ReadyDisk {
            conversion: 0,
            layer: String::new(),
            disk: String::from(id),
            size: 0,
            says: None,
        }),
    );
}

fn net(name: &str, address: String) -> proto::NewDevice {
    proto::NewDevice {
        kind: Some(proto::new_device::Kind::Net(proto::NewNet {
            name: String::from(name),
            network: String::from("n"),
            address,
            pick_from: String::from("10.0.0.0/28"),
            ..Default::default()
        })),
    }
}

/// A machine of the table, picked by `dice`.
fn some_machine(state: &State, dice: &mut Dice) -> Option<proto::Placed> {
    let table = state.table::<Machines>();
    let at = usize::try_from(dice.roll(table.len().max(1) as u64)).expect("small");
    table.in_order().nth(at).cloned()
}

/// A machine at rest where it wants to be, running or paused on a worker,
/// picked by `dice`: one a move takes.
fn settled(state: &State, dice: &mut Dice) -> Option<proto::Placed> {
    let movable: Vec<&proto::Placed> = state
        .table::<Machines>()
        .in_order()
        .filter(|machine| {
            machine.on.is_some()
                && machine.moving.is_none()
                && machine.phase() == machine.wanted()
                && matches!(machine.phase(), Phase::Running | Phase::Paused)
        })
        .collect();
    let at = usize::try_from(dice.roll(movable.len().max(1) as u64)).expect("small");
    movable.get(at).map(|machine| (*machine).clone())
}

/// What the run reached: for each index, the most values it held at once.
#[derive(Debug, Default)]
struct Reached {
    on: usize,
    moving: usize,
    from: usize,
    disk: usize,
    address: usize,
}

fn every_index_agrees(state: &State, what: &str, reached: &mut Reached) {
    reached.on = reached.on.max(agrees::<MachineOn>(state, what));
    reached.moving = reached.moving.max(agrees::<MachineMoving>(state, what));
    reached.from = reached.from.max(agrees::<MachineFrom>(state, what));
    reached.disk = reached.disk.max(agrees::<MachineDisk>(state, what));
    reached.address = reached.address.max(agrees::<MachineAddress>(state, what));
    for worker in ["w1", "w2", "w3"] {
        assert_eq!(
            place::given_to(state, worker),
            place::given_to_walked(state, worker),
            "{what}: the memory given to {worker} against a walk"
        );
    }
}

#[test]
fn over_a_random_run_of_changes_every_machine_index_is_its_scan_and_reads_in_blob_order() {
    for seed in 1..=3 {
        let mut dice = Dice(seed);
        let mut state = State::default();
        for (name, at) in [("w1", "10.9.0.1"), ("w2", "10.9.0.2"), ("w3", "10.9.0.3")] {
            worker(&mut state, name, at);
        }
        applied(
            &mut state,
            Change::CreateNetwork(proto::CreateNetwork {
                extern_: None,
                own: None,
                id: String::from("n"),
                made: None,
                described: None,
                range: None,
            }),
        );
        let mut reached = Reached::default();
        let mut sequence = 0;
        for step in 0..1_200u64 {
            let what = format!("seed {seed} step {step}");
            match dice.roll(16) {
                0..=3 => {
                    let own = format!("d{step}");
                    disk(&mut state, &own);
                    let address = match dice.roll(3) {
                        0 => String::new(),
                        _ => format!("10.0.0.{}", dice.roll(12)),
                    };
                    let on = String::from(dice.pick(&["", "w1", "w2", "w3"]));
                    applied(
                        &mut state,
                        Change::CreateMachine(proto::CreateMachine {
                            id: format!("m{step}"),
                            made: None,
                            start: Some(model::Start {
                                from: Some(model::start::From::Efi(model::FromEfi {
                                    architecture: None,
                                    disk: own,
                                    size: Some(model::Size {
                                        cpus: 1,
                                        memory: 1 << 20,
                                        most: None,
                                    }),
                                })),
                            }),
                            described: None,
                            devices: vec![net("eth0", address)],
                            on,
                        }),
                    );
                }
                4..=5 => {
                    let Some(machine) = some_machine(&state, &mut dice) else {
                        continue;
                    };
                    let Some(on) = machine.on.clone() else {
                        continue;
                    };
                    let to = match dice.roll(6) {
                        0 => Phase::Stopped,
                        1 => Phase::Paused,
                        _ => machine.wanted(),
                    };
                    sequence += 1;
                    applied(
                        &mut state,
                        Change::Reported(proto::Reported {
                            reported: Some(Reported::Transition(proto::Transition {
                                machine: machine.id.clone(),
                                to: to as i32,
                                on: on.clone(),
                            })),
                            by: on,
                            incarnation: 1,
                            sequence,
                            made_of: None,
                        }),
                    );
                }
                6 => {
                    let Some(machine) = some_machine(&state, &mut dice) else {
                        continue;
                    };
                    applied(
                        &mut state,
                        Change::HibernateMachine(proto::HibernateMachine {
                            machine: machine.id,
                        }),
                    );
                }
                7 => {
                    let Some(machine) = some_machine(&state, &mut dice) else {
                        continue;
                    };
                    reported(
                        &mut state,
                        Reported::Taken(proto::TakenHere {
                            point: format!("{}.h{step}", machine.id),
                            of: Some(proto::Taken {
                                memory: Vec::new(),
                                disks: Vec::new(),
                            }),
                            machine: machine.id,
                        }),
                    );
                }
                8 => {
                    let Some(machine) = settled(&state, &mut dice) else {
                        continue;
                    };
                    applied(
                        &mut state,
                        Change::MoveMachine(proto::MoveMachine {
                            machine: machine.id.clone(),
                            to: String::from(dice.pick(&["w1", "w2", "w3"])),
                            held_still_at_most: None,
                            ..Default::default()
                        }),
                    );
                }
                9 => {
                    let Some(machine) = some_machine(&state, &mut dice) else {
                        continue;
                    };
                    let Some(to) = machine.moving.clone() else {
                        continue;
                    };
                    let point = format!("{}.move.{step}", machine.id);
                    reported(
                        &mut state,
                        Reported::Taken(proto::TakenHere {
                            point: point.clone(),
                            of: Some(proto::Taken {
                                memory: Vec::new(),
                                disks: Vec::new(),
                            }),
                            machine: machine.id.clone(),
                        }),
                    );
                    reported(
                        &mut state,
                        Reported::Moved(proto::reported::Moved {
                            machine: machine.id,
                            to,
                            from: point,
                        }),
                    );
                }
                10 => {
                    let Some(machine) = some_machine(&state, &mut dice) else {
                        continue;
                    };
                    let extra = format!("x{step}");
                    let disk_of = if dice.roll(2) == 0 {
                        disk(&mut state, &extra);
                        extra
                    } else {
                        format!("d{}", dice.roll(step.max(1)))
                    };
                    let device = if dice.roll(2) == 0 {
                        proto::NewDevice {
                            kind: Some(proto::new_device::Kind::Block(model::BlockDevice {
                                name: format!("b{step}"),
                                disk: disk_of,
                                ..Default::default()
                            })),
                        }
                    } else {
                        net(&format!("eth{step}"), format!("10.0.0.{}", dice.roll(12)))
                    };
                    applied(
                        &mut state,
                        Change::PlugDevice(proto::PlugDevice {
                            machine: machine.id,
                            device: Some(device),
                        }),
                    );
                }
                11 => {
                    let Some(machine) = some_machine(&state, &mut dice) else {
                        continue;
                    };
                    applied(
                        &mut state,
                        Change::StartMachine(proto::StartMachine {
                            machine: machine.id,
                            on: String::from(dice.pick(&["", "w1", "w2", "w3"])),
                        }),
                    );
                }
                12 => {
                    let Some(machine) = some_machine(&state, &mut dice) else {
                        continue;
                    };
                    applied(
                        &mut state,
                        Change::StopMachine(proto::StopMachine {
                            machine: machine.id,
                            force: true,
                            grace: 0,
                        }),
                    );
                }
                13 => {
                    let Some(machine) = some_machine(&state, &mut dice) else {
                        continue;
                    };
                    applied(
                        &mut state,
                        Change::WakeMachine(proto::WakeMachine {
                            machine: machine.id,
                            on: String::new(),
                        }),
                    );
                }
                14 => {
                    let Some(machine) = some_machine(&state, &mut dice) else {
                        continue;
                    };
                    applied(
                        &mut state,
                        Change::RemoveMachine(proto::RemoveMachine {
                            machine: machine.id,
                        }),
                    );
                }
                _ => {
                    let node = String::from(dice.pick(&["w1", "w2", "w3"]));
                    if dice.roll(2) == 0 {
                        applied(&mut state, Change::Drain(proto::DrainNode { node }));
                    } else {
                        applied(&mut state, Change::Undrain(proto::UndrainNode { node }));
                    }
                }
            }
            every_index_agrees(&state, &what, &mut reached);
        }
        assert!(
            reached.on > 1
                && reached.moving > 1
                && reached.from > 1
                && reached.disk > 1
                && reached.address > 1,
            "seed {seed}: every index held more than one value at once: {reached:?}"
        );
    }
}

/// Makes machine `id` on w1 with its own root disk and a net at `address`.
fn made_with(state: &mut State, id: &str, address: &str) -> Outcome {
    let root = format!("{id}-root");
    disk(state, &root);
    applied(
        state,
        Change::CreateMachine(proto::CreateMachine {
            id: String::from(id),
            made: None,
            start: Some(model::Start {
                from: Some(model::start::From::Efi(model::FromEfi {
                    architecture: None,
                    disk: root,
                    size: Some(model::Size {
                        cpus: 1,
                        memory: 1 << 20,
                        most: None,
                    }),
                })),
            }),
            described: None,
            devices: vec![net("eth0", String::from(address))],
            on: String::from("w1"),
        }),
    )
}

fn one_worker_and_its_network() -> State {
    let mut state = State::default();
    worker(&mut state, "w1", "10.9.0.1");
    applied(
        &mut state,
        Change::CreateNetwork(proto::CreateNetwork {
            extern_: None,
            own: None,
            id: String::from("n"),
            made: None,
            described: None,
            range: None,
        }),
    );
    state
}

#[test]
fn a_disk_a_machine_has_as_its_second_block_is_in_use_by_it() {
    let mut state = one_worker_and_its_network();
    assert!(matches!(
        made_with(&mut state, "mch_a", "10.0.0.1"),
        Outcome::Done(_)
    ));
    disk(&mut state, "extra");
    let plugged = applied(
        &mut state,
        Change::PlugDevice(proto::PlugDevice {
            machine: String::from("mch_a"),
            device: Some(proto::NewDevice {
                kind: Some(proto::new_device::Kind::Block(model::BlockDevice {
                    name: String::from("extra"),
                    disk: String::from("extra"),
                    ..Default::default()
                })),
            }),
        }),
    );
    assert!(matches!(plugged, Outcome::Done(_)), "plugged: {plugged:?}");
    let Outcome::Refused(refusal) = applied(
        &mut state,
        Change::RemoveDisk(proto::RemoveDisk {
            disk: String::from("extra"),
        }),
    ) else {
        panic!("a disk a machine has as its second block is removed");
    };
    let in_use: model::DiskInUse = refusal.decode().expect("in use");
    assert_eq!(in_use.machine, "mch_a");
}

#[test]
fn an_address_a_machine_s_net_has_is_taken_for_the_next_machine() {
    let mut state = one_worker_and_its_network();
    assert!(matches!(
        made_with(&mut state, "mch_a", "10.0.0.5"),
        Outcome::Done(_)
    ));
    let Outcome::Refused(refusal) = made_with(&mut state, "mch_b", "10.0.0.5") else {
        panic!("a second machine is given an address a net already has");
    };
    let taken: model::AddressTaken = refusal.decode().expect("taken");
    assert_eq!(taken.address, "10.0.0.5");
}

fn arriving(id: &str, disk: &str, from: &str) -> proto::Placed {
    proto::Placed {
        id: String::from(id),
        shape: Some(model::Shape {
            devices: vec![model::Device {
                kind: Some(model::device::Kind::Block(model::BlockDevice {
                    name: String::from("root"),
                    disk: String::from(disk),
                    ..Default::default()
                })),
            }],
            ..Default::default()
        }),
        arriving: Some(proto::Arriving {
            from: String::from(from),
        }),
        ..Default::default()
    }
}

/// At the fifth rules the machines stand by key: of two kept machines that
/// have one disk, the one of the lowest id is named, though it was made
/// last.
#[test]
fn a_disk_two_kept_machines_have_is_used_by_and_not_let_go_for_the_first_by_key() {
    let mut state = held::with(
        proto::State {
            rules: 5,
            ..Default::default()
        },
        [
            arriving("mch_z", "shared", "w1"),
            arriving("mch_a", "shared", "w2"),
        ],
    );
    let Ok(_) = state.put::<Disks>(model::Disk {
        id: String::from("shared"),
        ..Default::default()
    });
    assert_eq!(
        not_let_go(&state, "shared").map(|refused| refused.worker),
        Some(String::from("w2")),
        "the worker of the machine first by key, not of the one made first"
    );
    let Outcome::Refused(refusal) = applied(
        &mut state,
        Change::RemoveDisk(proto::RemoveDisk {
            disk: String::from("shared"),
        }),
    ) else {
        panic!("a disk two machines have is removed");
    };
    let in_use: model::DiskInUse = refusal.decode().expect("in use");
    assert_eq!(
        in_use.machine, "mch_a",
        "the machine first by key, not the one made first"
    );
}

/// How often the random run below met each kind of machine it is about.
#[derive(Debug, Default)]
struct Met {
    /// Changes that a node applied, not refused.
    done: usize,
    /// A machine still running or paused while it is wanted stopped or
    /// hibernated: what the sixteenth rules count and the fifteenth do not.
    leaving: usize,
    /// A machine moving to another worker.
    moving: usize,
    /// A machine wanted running on a worker it does not run on yet.
    coming: usize,
}

/// A worker that joins with this build's rules, alive and large.
fn worker_applying(state: &mut State, name: &str, at: &str) {
    applied(
        state,
        Change::Join(proto::JoinNode {
            name: String::from(name),
            at: String::from(at),
            kind: proto::NodeKind::Worker as i32,
            applies: Some(crate::APPLIES),
            has: Some(virtax_machine::proto::Has {
                architecture: virtax_machine::proto::Architecture::X8664 as i32,
                interrupt_controllers: Vec::new(),
            }),
        }),
    );
    applied(
        state,
        Change::Health(proto::FoundHealth {
            node: String::from(name),
            found: proto::Found::Alive as i32,
        }),
    );
    applied(
        state,
        Change::Capacity(proto::Capacity {
            node: String::from(name),
            cpus: 10_000,
            memory_total: 1 << 40,
            ..Default::default()
        }),
    );
}

/// A seeded run of the changes that move what a worker has given, at the
/// fifteenth and at the sixteenth rules: starts and their give-ups, stops
/// with a grace, hibernations and their call-offs, the worker's reports,
/// moves and a worker found dead. After every change the memory each worker
/// has given, as the derived sum has it, is its walk: at the fifteenth the
/// machines wanted running or paused, at the sixteenth those that are or
/// are wanted to be, and at both those moving to it.
#[test]
fn over_a_random_run_what_each_worker_has_given_is_its_walk_at_the_fifteenth_and_sixteenth_rules() {
    const WORKERS: [&str; 3] = ["w1", "w2", "w3"];
    for rules in [15, 16] {
        for seed in 1..=4 {
            let mut dice = Dice(seed * 7919 + u64::from(rules));
            let mut state = State::from(proto::State {
                rules: 15,
                ..Default::default()
            });
            for (name, at) in [("w1", "10.9.0.1"), ("w2", "10.9.0.2"), ("w3", "10.9.0.3")] {
                worker_applying(&mut state, name, at);
            }
            state.set_rules(rules);
            applied(
                &mut state,
                Change::CreateNetwork(proto::CreateNetwork {
                    extern_: None,
                    own: None,
                    id: String::from("n"),
                    made: None,
                    described: None,
                    range: None,
                }),
            );
            let mut met = Met::default();
            let mut sequence = 0;
            for step in 0..1_500u64 {
                let what = format!("rules {rules}, seed {seed}, step {step}");
                let outcome = match dice.roll(14) {
                    0..=2 => {
                        let own = format!("d{step}");
                        disk(&mut state, &own);
                        applied(
                            &mut state,
                            Change::CreateMachine(proto::CreateMachine {
                                id: format!("m{step}"),
                                made: None,
                                start: Some(model::Start {
                                    from: Some(model::start::From::Efi(model::FromEfi {
                                        architecture: None,
                                        disk: own,
                                        size: Some(model::Size {
                                            cpus: 1,
                                            memory: (1 + dice.roll(4)) << 20,
                                            most: None,
                                        }),
                                    })),
                                }),
                                described: None,
                                devices: Vec::new(),
                                on: String::from(dice.pick(&["", "w1", "w2", "w3"])),
                            }),
                        )
                    }
                    3..=4 => {
                        // Its worker says where the machine is now.
                        let Some(machine) = some_machine(&state, &mut dice) else {
                            continue;
                        };
                        let Some(on) = machine.on.clone() else {
                            continue;
                        };
                        let to = match dice.roll(5) {
                            0 => Phase::Stopped,
                            1 => Phase::Paused,
                            2 => Phase::Hibernated,
                            _ => machine.wanted(),
                        };
                        sequence += 1;
                        applied(
                            &mut state,
                            Change::Reported(proto::Reported {
                                reported: Some(Reported::Transition(proto::Transition {
                                    machine: machine.id.clone(),
                                    to: to as i32,
                                    on: on.clone(),
                                })),
                                by: on,
                                incarnation: 1,
                                sequence,
                                made_of: None,
                            }),
                        )
                    }
                    5 => {
                        let Some(machine) = some_machine(&state, &mut dice) else {
                            continue;
                        };
                        applied(
                            &mut state,
                            Change::HibernateMachine(proto::HibernateMachine {
                                machine: machine.id,
                            }),
                        )
                    }
                    6 => {
                        // A stop with a grace, or forced.
                        let Some(machine) = some_machine(&state, &mut dice) else {
                            continue;
                        };
                        let force = dice.roll(4) == 0;
                        applied(
                            &mut state,
                            Change::StopMachine(proto::StopMachine {
                                machine: machine.id,
                                force,
                                grace: if force { 0 } else { 300 },
                            }),
                        )
                    }
                    7 => {
                        let Some(machine) = some_machine(&state, &mut dice) else {
                            continue;
                        };
                        applied(
                            &mut state,
                            Change::StartMachine(proto::StartMachine {
                                machine: machine.id,
                                on: String::from(dice.pick(&["", "w1", "w2", "w3"])),
                            }),
                        )
                    }
                    8 => {
                        let Some(machine) = some_machine(&state, &mut dice) else {
                            continue;
                        };
                        applied(
                            &mut state,
                            Change::WakeMachine(proto::WakeMachine {
                                machine: machine.id,
                                on: String::new(),
                            }),
                        )
                    }
                    9 => {
                        // A call-off: of a start (a start given up), or of the
                        // machine's hibernation, whose point it names.
                        let Some(machine) = some_machine(&state, &mut dice) else {
                            continue;
                        };
                        let (doing, point) = match dice.roll(2) {
                            0 => (proto::Doing::Start, String::new()),
                            _ => (
                                proto::Doing::Hibernation,
                                machine.from.clone().unwrap_or_default(),
                            ),
                        };
                        reported(
                            &mut state,
                            Reported::Stayed(proto::reported::Stayed {
                                machine: machine.id,
                                why: String::from("called off"),
                                doing: doing.into(),
                                at: None,
                                point,
                            }),
                        )
                    }
                    10 => {
                        let Some(machine) = some_machine(&state, &mut dice) else {
                            continue;
                        };
                        reported(
                            &mut state,
                            Reported::Taken(proto::TakenHere {
                                point: format!("{}.h{step}", machine.id),
                                of: Some(proto::Taken {
                                    memory: Vec::new(),
                                    disks: Vec::new(),
                                }),
                                machine: machine.id,
                            }),
                        )
                    }
                    11 => {
                        let Some(machine) = settled(&state, &mut dice) else {
                            continue;
                        };
                        applied(
                            &mut state,
                            Change::MoveMachine(proto::MoveMachine {
                                machine: machine.id.clone(),
                                to: String::from(dice.pick(&WORKERS)),
                                held_still_at_most: None,
                                ..Default::default()
                            }),
                        )
                    }
                    12 => {
                        let Some(machine) = some_machine(&state, &mut dice) else {
                            continue;
                        };
                        let Some(to) = machine.moving.clone() else {
                            continue;
                        };
                        let point = format!("{}.move.{step}", machine.id);
                        reported(
                            &mut state,
                            Reported::Taken(proto::TakenHere {
                                point: point.clone(),
                                of: Some(proto::Taken {
                                    memory: Vec::new(),
                                    disks: Vec::new(),
                                }),
                                machine: machine.id.clone(),
                            }),
                        );
                        reported(
                            &mut state,
                            Reported::Moved(proto::reported::Moved {
                                machine: machine.id,
                                to,
                                from: point,
                            }),
                        )
                    }
                    _ => {
                        // A worker found dead, or alive again.
                        applied(
                            &mut state,
                            Change::Health(proto::FoundHealth {
                                node: String::from(dice.pick(&WORKERS)),
                                found: match dice.roll(3) {
                                    0 => proto::Found::Dead,
                                    _ => proto::Found::Alive,
                                } as i32,
                            }),
                        )
                    }
                };
                if matches!(outcome, Outcome::Done(_)) {
                    met.done += 1;
                }
                for machine in state.table::<Machines>().in_order() {
                    let there = |phase: Phase| matches!(phase, Phase::Running | Phase::Paused);
                    if machine.on.is_some() && there(machine.phase()) && !there(machine.wanted()) {
                        met.leaving += 1;
                    }
                    if machine.moving.is_some() {
                        met.moving += 1;
                    }
                    if machine.on.is_some() && there(machine.wanted()) && !there(machine.phase()) {
                        met.coming += 1;
                    }
                }
                for worker in WORKERS {
                    assert_eq!(
                        place::given_to(&state, worker),
                        place::given_to_walked(&state, worker),
                        "{what}: what {worker} has given, derived and walked"
                    );
                }
            }
            eprintln!("rules {rules}, seed {seed}: {met:?}");
            assert!(
                met.done > 300 && met.leaving > 20 && met.moving > 5 && met.coming > 20,
                "rules {rules}, seed {seed}: the run met too little: {met:?}"
            );
        }
    }
}
