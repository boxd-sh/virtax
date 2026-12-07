use std::collections::BTreeMap;

use super::copies_tests::{Dice, Story, applied, entry, open};
use super::*;
use crate::MachineEvent;
use crate::proto::{self, CalledOff, Placed, change::Change as Kind};

/// What the comparison of the state before and after one change says
/// happened to machines, as control's comparison told it before machines
/// were told change by change: the reference for the mirror. What is called
/// off is put in the order of machines, as the mirror puts it.
fn compared(before: &State, after: &State) -> Vec<MachineEvent> {
    let old: BTreeMap<&str, &Placed> = before.machines.iter().map(|m| (m.id.as_str(), m)).collect();
    let new: BTreeMap<&str, &Placed> = after.machines.iter().map(|m| (m.id.as_str(), m)).collect();
    let mut events = Vec::new();
    for (id, machine) in &new {
        match old.get(id) {
            None => events.push(MachineEvent::Created {
                machine: (*id).to_owned(),
            }),
            Some(was) => {
                if was.phase != machine.phase {
                    events.push(MachineEvent::Phase {
                        machine: (*id).to_owned(),
                        from: was.phase,
                        to: machine.phase,
                    });
                }
                if let (Some(from), Some(to)) = (&was.on, &machine.on)
                    && from != to
                {
                    events.push(MachineEvent::Moved {
                        machine: (*id).to_owned(),
                        from: from.clone(),
                        to: to.clone(),
                    });
                }
            }
        }
    }
    for id in old.keys().filter(|id| !new.contains_key(*id)) {
        events.push(MachineEvent::Removed {
            machine: (*id).to_owned(),
        });
    }
    let mut called: Vec<(&String, &CalledOff)> = after
        .called_off
        .iter()
        .filter(|(machine, off)| {
            !before
                .called_off
                .get(*machine)
                .is_some_and(|was| was.times == off.times)
        })
        .collect();
    called.sort_by_key(|(machine, _)| *machine);
    events.extend(
        called
            .into_iter()
            .map(|(machine, off)| MachineEvent::CalledOff {
                machine: machine.clone(),
                doing: off.doing,
                why: off.why.clone(),
            }),
    );
    events
}

#[derive(Default, Debug)]
struct Counted {
    created: u64,
    phase: u64,
    moved: u64,
    called_off: u64,
    removed: u64,
}

impl Counted {
    fn add(&mut self, events: &[MachineEvent]) {
        for event in events {
            match event {
                MachineEvent::Created { .. } => self.created += 1,
                MachineEvent::Phase { .. } => self.phase += 1,
                MachineEvent::Moved { .. } => self.moved += 1,
                MachineEvent::CalledOff { .. } => self.called_off += 1,
                MachineEvent::Removed { .. } => self.removed += 1,
            }
        }
    }
}

/// Over long runs of changes as a cluster applies them (machines made, run,
/// paused, hibernated and woken, captured, stopped and removed, some changes
/// refused), what the mirror says after each change is what the comparison
/// of the state before and after that change says.
#[test]
fn after_every_applied_change_the_mirror_says_what_the_comparison_says() {
    let mut counted = Counted::default();
    for seed in 1..=2 {
        let mut dice = Dice(seed);
        let mut story = Story::new();
        let mut state = State::default();
        let mut mirror = mirror::Mirror::of(&state);
        let mut changes = Story::start();
        for index in 0..1_200u64 {
            changes.extend(story.step(index, &mut dice));
            for change in changes.drain(..) {
                let before = state.clone();
                let _ = apply::apply(
                    &mut state,
                    proto::Change {
                        change: Some(change),
                    },
                );
                let told = mirror.told(&state);
                assert_eq!(told, compared(&before, &state), "seed {seed}, step {index}");
                counted.add(&told);
            }
        }
    }
    assert!(
        counted.created > 200 && counted.phase > 400 && counted.removed > 40,
        "every kind the story makes was seen: {counted:?}"
    );
}

/// For random edits of machines and of what is called off (phases and
/// workers changed, workers given and taken, machines made at the end and in
/// the middle, removed, lists in another order, things called off again or
/// forgotten), the mirror says what the comparison says.
#[test]
fn for_random_edits_the_mirror_says_what_the_comparison_says() {
    let mut dice = Dice(17);
    let mut counted = Counted::default();
    let mut state = State::default();
    let mut mirror = mirror::Mirror::of(&state);
    let worker = |dice: &mut Dice| match dice.roll(4) {
        0 => None,
        n => Some(format!("w{n}")),
    };
    let mut made = 0u64;
    for step in 0..8_000 {
        let before = state.clone();
        for _ in 0..1 + dice.roll(3) {
            let count = state.machines.len() as u64;
            let at = usize::try_from(dice.roll(count.max(1))).expect("small");
            match dice.roll(9) {
                0 | 1 => {
                    made += 1;
                    let machine = Placed {
                        id: format!("m{made}"),
                        phase: i32::try_from(dice.roll(4)).expect("small"),
                        on: worker(&mut dice),
                        ..Default::default()
                    };
                    let at = usize::try_from(dice.roll(count + 1)).expect("small");
                    state.machines.insert(at, machine);
                }
                2 if count > 0 => {
                    state.machines.remove(at);
                }
                3 if count > 0 => {
                    state.machines[at].phase = i32::try_from(dice.roll(4)).expect("small")
                }
                4 if count > 0 => state.machines[at].on = worker(&mut dice),
                5 if count > 1 => {
                    let other = usize::try_from(dice.roll(count)).expect("small");
                    state.machines.swap(at, other);
                }
                6 if count > 0 => {
                    let id = state.machines[at].id.clone();
                    let times = state.called_off.get(&id).map_or(0, |off| off.times) + 1;
                    state.called_off.insert(
                        id,
                        CalledOff {
                            doing: i32::try_from(dice.roll(3)).expect("small"),
                            why: format!("why {step}"),
                            times,
                            at: None,
                        },
                    );
                }
                7 => {
                    let id = state.called_off.keys().next().cloned();
                    if let Some(id) = id {
                        state.called_off.remove(&id);
                    }
                }
                _ => state
                    .machines
                    .iter_mut()
                    .for_each(|machine| machine.wanted += 1),
            }
        }
        let told = mirror.told(&state);
        assert_eq!(told, compared(&before, &state), "step {step}");
        counted.add(&told);
    }
    assert!(
        counted.created > 300
            && counted.phase > 300
            && counted.moved > 150
            && counted.called_off > 300
            && counted.removed > 150,
        "every kind was seen: {counted:?}"
    );
}

fn reported(what: proto::reported::Reported) -> Kind {
    Kind::Reported(proto::Reported {
        reported: Some(what),
        ..Default::default()
    })
}

/// A machine made and run on a node that tells machines: each change sent as
/// agreed carries what it did, at its own position, and each published state
/// says the position of the last change sent with it. A node that does not
/// tell machines sends none.
#[tokio::test]
async fn each_change_sent_as_agreed_carries_what_it_did_to_machines() {
    use virtax_machine::proto::Phase;
    for tells in [true, false] {
        let directory = tempfile::tempdir().expect("a directory");
        let (mut log, mut machine) = open(directory.path()).await;
        if tells {
            machine.tell_machines();
        }
        let mut agreed = machine.shared().agreed();
        let mut changes = Story::start();
        changes.extend([
            Kind::CreateDisk(proto::CreateDisk {
                id: String::from("d1"),
                made: None,
                size: 1 << 30,
                described: None,
                live: String::from("d1-live"),
                base: String::from("d1-base"),
            }),
            reported(proto::reported::Reported::Ready(proto::ReadyDisk {
                disk: String::from("d1"),
                size: 0,
                says: None,
            })),
            Kind::CreateMachine(proto::CreateMachine {
                id: String::from("m1"),
                made: None,
                start: Some(virtax_machine::proto::Start {
                    from: Some(virtax_machine::proto::start::From::Efi(
                        virtax_machine::proto::FromEfi {
                            disk: String::from("d1"),
                            size: Some(virtax_machine::proto::Size {
                                cpus: 1,
                                memory: 1 << 20,
                                most: None,
                            }),
                        },
                    )),
                }),
                described: None,
                devices: Vec::new(),
                on: String::from("w1"),
            }),
            reported(proto::reported::Reported::Transition(proto::Transition {
                machine: String::from("m1"),
                to: Phase::Running as i32,
                on: String::from("w1"),
            })),
        ]);
        let last = u64::try_from(changes.len()).expect("small");
        let entries: Vec<EntryOf<Types>> = changes
            .into_iter()
            .zip(1..)
            .map(|(change, index)| entry(index, change))
            .collect();
        applied(&mut log, &mut machine, entries).await;
        let mut said = Vec::new();
        for _ in 0..last {
            let one = agreed.try_recv().expect("each change is sent as agreed");
            said.extend(one.machines.into_iter().map(|event| (one.at.0, event)));
        }
        let current = machine.shared().current();
        assert_eq!(current.told, Position(last), "the last change sent with it");
        let wanted = match tells {
            true => vec![
                (
                    last - 1,
                    MachineEvent::Created {
                        machine: String::from("m1"),
                    },
                ),
                (
                    last,
                    MachineEvent::Phase {
                        machine: String::from("m1"),
                        from: Phase::Stopped as i32,
                        to: Phase::Running as i32,
                    },
                ),
            ],
            false => Vec::new(),
        };
        assert_eq!(said, wanted, "a node that tells machines: {tells}");
        assert_eq!(
            current.since,
            Position(0),
            "it told every change since it started"
        );
    }
}

/// A state handed whole starts what this node tells of machines again from
/// that state: the published state says so, and the next change is told
/// against the state handed.
#[tokio::test]
async fn a_state_handed_whole_starts_the_telling_again() {
    let directory = tempfile::tempdir().expect("a directory");
    let (mut log, mut machine) = open(directory.path()).await;
    machine.tell_machines();
    let mut handed = State::default();
    handed.machines.push(Placed {
        id: String::from("m9"),
        ..Default::default()
    });
    let meta = SnapshotMetaOf::<Types> {
        last_log_id: Some(super::copies_tests::id(40)),
        last_membership: StoredMembershipOf::<Types>::default(),
    };
    machine
        .install_snapshot(&meta, prost::Message::encode_to_vec(&handed))
        .await
        .expect("installed");
    assert_eq!(machine.shared().current().since, Position(40));
    let mut agreed = machine.shared().agreed();
    applied(
        &mut log,
        &mut machine,
        vec![entry(
            41,
            Kind::RemoveMachine(proto::RemoveMachine {
                machine: String::from("m9"),
            }),
        )],
    )
    .await;
    let one = agreed.try_recv().expect("the change is sent as agreed");
    assert!(machine.shared().current().state.machines.is_empty());
    assert_eq!(
        one.machines,
        vec![MachineEvent::Removed {
            machine: String::from("m9"),
        }],
        "told against the state handed"
    );
}
