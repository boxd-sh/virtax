//! What the machines feed: the memory given to each worker, worked out
//! again from the rows after every write.

use super::derived::fed_is_built_again;
use crate::proto;
use crate::state::{Derived, Machines};
use virtax_machine::proto as model;

#[test]
fn what_the_machines_feed_is_what_their_rows_make_after_every_write() {
    let workers = |at: u64| ["", "w1", "w2", "w3"][at as usize];
    let phases = [
        model::Phase::Stopped,
        model::Phase::Running,
        model::Phase::Paused,
        model::Phase::Hibernated,
    ];
    fed_is_built_again::<Machines>(
        2_000,
        |dice| {
            let on = workers(dice.roll(4));
            let moving = workers(dice.roll(4));
            let mut machine = proto::Placed {
                id: format!("m{}", dice.roll(12)),
                on: (!on.is_empty()).then(|| String::from(on)),
                moving: (!moving.is_empty()).then(|| String::from(moving)),
                shape: (dice.roll(5) != 0).then(|| model::Shape {
                    memory: dice.roll(4) << 28,
                    ..Default::default()
                }),
                ..Default::default()
            };
            machine.set_wanted(phases[dice.roll(4) as usize]);
            machine.set_phase(phases[dice.roll(4) as usize]);
            machine
        },
        |state| {
            // The spec's words, not the feed's code: what a worker has
            // given counts a machine on the worker it is on while it is
            // wanted running or paused (below the sixteenth rules), or, from
            // them, from the change that places it there (it is wanted
            // running or paused) until that worker says it has stopped or is
            // hibernated (it is no longer running or paused); and on a worker
            // it is moving to, once.
            let up =
                |phase: model::Phase| matches!(phase, model::Phase::Running | model::Phase::Paused);
            let mut wanted = Derived::default();
            for row in state.table::<Machines>().in_order() {
                let memory = row.shape.as_ref().map_or(0, |shape| shape.memory);
                let counted = |there: bool| {
                    let on = row.on.clone().filter(|_| there);
                    let moving = row
                        .moving
                        .clone()
                        .filter(|moving| on.as_ref() != Some(moving));
                    on.into_iter().chain(moving).collect::<Vec<String>>()
                };
                for worker in counted(up(row.wanted())) {
                    wanted.given.add(worker, memory);
                }
                for worker in counted(up(row.wanted()) || up(row.phase())) {
                    wanted.held.add(worker, memory);
                }
            }
            wanted
        },
    );
}
