//! What a control node needs of every machine to tell, change by change, what
//! happened to it: each machine's id, phase and worker, and what is called
//! off. Compared with the state after each change's first apply, it says
//! what that change did, whichever part of applying it did it.
//!
//! What it costs: it reads every machine of the state after each change,
//! and that state has just been swapped in, so it is read cold. Measured in
//! control under load, a change took 5-8 us at 500 machines, 53-67 us at
//! 2,000 and 188-213 us at 5,000 (a warm bench says 31 us at 5,000, which is
//! not what a running node pays).

use std::collections::HashMap;

use crate::MachineEvent;
use crate::proto::{Placed, State};

struct Seen {
    id: String,
    phase: i32,
    on: Option<String>,
}

impl Seen {
    fn of(machine: &Placed) -> Self {
        Self {
            id: machine.id.clone(),
            phase: machine.phase,
            on: machine.on.clone(),
        }
    }

    fn same(&self, machine: &Placed) -> bool {
        self.phase == machine.phase && self.on == machine.on
    }
}

pub(super) struct Mirror {
    machines: Vec<Seen>,
    called_off: HashMap<String, u64>,
}

/// One machine that is new, or whose phase or worker is no longer what was
/// seen: its id, what was seen of it, and what it is now.
type Differing<'a> = (&'a str, Option<(i32, Option<&'a str>)>, &'a Placed);

/// One step of walking what was seen beside what is now, by position.
enum Step {
    /// The machine at this place of what was seen is gone.
    Removed { seen: usize },
    /// The machine at `now` is new, before the place `seen` of what was seen.
    Inserted { seen: usize, now: usize },
    /// The same machine at both places, its phase or worker no longer what
    /// was seen.
    Differs { seen: usize, now: usize },
}

/// How what was seen and what is now pair up: the steps where they differ,
/// in order, and, when the walk could not tell, the places from which the
/// rest is paired by id instead.
struct Walk {
    steps: Vec<Step>,
    by_id: Option<(usize, usize)>,
}

impl Mirror {
    pub(super) fn of(state: &State) -> Self {
        Self {
            machines: state.machines.iter().map(Seen::of).collect(),
            called_off: called_off(state),
        }
    }

    /// Walks what was seen beside what is now while their ids match, and
    /// past one machine removed or made at a time (as applying a change
    /// does, since a list keeps its order). Where it can tell neither, or a
    /// machine looks both gone and made (the list in another order), the
    /// rest is paired by id.
    fn walk(&self, now: &[Placed]) -> Walk {
        let seen = &self.machines;
        let (mut at_seen, mut at_now) = (0, 0);
        let mut steps = Vec::new();
        let mut by_id = None;
        while at_seen < seen.len() && at_now < now.len() {
            if seen[at_seen].id == now[at_now].id {
                if !seen[at_seen].same(&now[at_now]) {
                    steps.push(Step::Differs {
                        seen: at_seen,
                        now: at_now,
                    });
                }
                at_seen += 1;
                at_now += 1;
            } else if seen
                .get(at_seen + 1)
                .is_some_and(|next| next.id == now[at_now].id)
            {
                steps.push(Step::Removed { seen: at_seen });
                at_seen += 1;
            } else if now
                .get(at_now + 1)
                .is_some_and(|next| next.id == seen[at_seen].id)
            {
                steps.push(Step::Inserted {
                    seen: at_seen,
                    now: at_now,
                });
                at_now += 1;
            } else {
                by_id = Some((at_seen, at_now));
                break;
            }
        }
        if by_id.is_none() {
            steps.extend((at_seen..seen.len()).map(|seen| Step::Removed { seen }));
            steps.extend((at_now..now.len()).map(|now| Step::Inserted {
                seen: seen.len(),
                now,
            }));
        }
        let gone: std::collections::HashSet<&str> = steps
            .iter()
            .filter_map(|step| match step {
                Step::Removed { seen: at } => Some(seen[*at].id.as_str()),
                _ => None,
            })
            .collect();
        let structural = steps
            .iter()
            .any(|step| !matches!(step, Step::Differs { .. }));
        let reordered = match by_id {
            Some(_) => structural,
            None => steps.iter().any(|step| {
                matches!(step, Step::Inserted { now: at, .. } if gone.contains(now[*at].id.as_str()))
            }),
        };
        if reordered {
            let first = steps
                .iter()
                .find_map(|step| match step {
                    Step::Removed { seen } | Step::Inserted { seen, .. } => Some(*seen),
                    Step::Differs { .. } => None,
                })
                .unwrap_or(0);
            let paired = steps
                .iter()
                .take_while(|step| matches!(step, Step::Differs { seen, .. } if *seen < first))
                .count();
            steps.truncate(paired);
            by_id = Some((first, first));
        }
        Walk { steps, by_id }
    }

    /// What happened to machines since the state last seen, in the order of
    /// their ids: each made, each phase changed and each move, then each
    /// removed, then each thing called off; and `state` is seen from then on.
    pub(super) fn told(&mut self, state: &State) -> Vec<MachineEvent> {
        let now = &state.machines;
        let walk = self.walk(now);
        let seen = &self.machines;
        let mut differing: Vec<Differing<'_>> = Vec::new();
        let mut gone: Vec<String> = Vec::new();
        for step in &walk.steps {
            match *step {
                Step::Removed { seen: at } => gone.push(seen[at].id.clone()),
                Step::Inserted { now: at, .. } => differing.push((&now[at].id, None, &now[at])),
                Step::Differs { seen: was, now: at } => differing.push((
                    &now[at].id,
                    Some((seen[was].phase, seen[was].on.as_deref())),
                    &now[at],
                )),
            }
        }
        if let Some((from_seen, from_now)) = walk.by_id {
            let old: HashMap<&str, &Seen> = seen[from_seen..]
                .iter()
                .map(|seen| (seen.id.as_str(), seen))
                .collect();
            let new: HashMap<&str, &Placed> = now[from_now..]
                .iter()
                .map(|now| (now.id.as_str(), now))
                .collect();
            for now in &now[from_now..] {
                match old.get(now.id.as_str()) {
                    Some(seen) if seen.same(now) => {}
                    seen => differing.push((
                        &now.id,
                        seen.map(|seen| (seen.phase, seen.on.as_deref())),
                        now,
                    )),
                }
            }
            gone.extend(
                old.keys()
                    .filter(|id| !new.contains_key(*id))
                    .map(|id| (*id).to_owned()),
            );
        }
        differing.sort_unstable_by_key(|(id, _, _)| *id);
        gone.sort_unstable();
        let mut events = Vec::new();
        for (id, seen, now) in &differing {
            match seen {
                None => events.push(MachineEvent::Created {
                    machine: (*id).to_owned(),
                }),
                Some((phase, on)) => {
                    if *phase != now.phase {
                        events.push(MachineEvent::Phase {
                            machine: (*id).to_owned(),
                            from: *phase,
                            to: now.phase,
                        });
                    }
                    if let (Some(from), Some(to)) = (on, now.on.as_deref())
                        && *from != to
                    {
                        events.push(MachineEvent::Moved {
                            machine: (*id).to_owned(),
                            from: (*from).to_owned(),
                            to: to.to_owned(),
                        });
                    }
                }
            }
        }
        events.extend(
            gone.into_iter()
                .map(|machine| MachineEvent::Removed { machine }),
        );
        let mut called: Vec<(&String, &crate::proto::CalledOff)> = state
            .called_off
            .iter()
            .filter(|(machine, off)| self.called_off.get(*machine) != Some(&off.times))
            .collect();
        called.sort_unstable_by_key(|(machine, _)| *machine);
        events.extend(
            called
                .into_iter()
                .map(|(machine, off)| MachineEvent::CalledOff {
                    machine: machine.clone(),
                    doing: off.doing,
                    why: off.why.clone(),
                }),
        );
        let mut shift = 0isize;
        let place = |at: usize, shift: isize| usize::try_from(at as isize + shift).unwrap_or(0);
        for step in &walk.steps {
            match *step {
                Step::Removed { seen } => {
                    self.machines.remove(place(seen, shift));
                    shift -= 1;
                }
                Step::Inserted { seen, now: at } => {
                    self.machines.insert(place(seen, shift), Seen::of(&now[at]));
                    shift += 1;
                }
                Step::Differs { seen, now: at } => {
                    self.machines[place(seen, shift)] = Seen::of(&now[at]);
                }
            }
        }
        if let Some((from_seen, from_now)) = walk.by_id {
            self.machines.truncate(place(from_seen, shift));
            self.machines.extend(now[from_now..].iter().map(Seen::of));
        }
        if self.called_off.len() != state.called_off.len()
            || state
                .called_off
                .iter()
                .any(|(machine, off)| self.called_off.get(machine) != Some(&off.times))
        {
            self.called_off = called_off(state);
        }
        events
    }
}

fn called_off(state: &State) -> HashMap<String, u64> {
    state
        .called_off
        .iter()
        .map(|(machine, off)| (machine.clone(), off.times))
        .collect()
}
