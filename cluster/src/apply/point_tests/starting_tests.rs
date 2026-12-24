//! A machine just starting, whose worker already holds places for its disk
//! before it says the machine runs: from the tenth rules a point of it, or a
//! copy of its disk, is refused as between phases, never as a disk a move
//! left not whole. Below them the refusal keeps its words.

use super::*;

fn refusal(outcome: Outcome) -> Refusal {
    match outcome {
        Outcome::Refused(refusal) => refusal,
        Outcome::Done(_) => panic!("applied"),
    }
}

/// m1 asked to run on w1 over d1, and w1 granted a place for d1's live
/// layer, as the guest's first writes need it, before it says m1 runs.
fn starting(rules: u32) -> State {
    let mut state = cluster_from(State::from(proto::State {
        rules,
        ..Default::default()
    }));
    disk(&mut state, "d1");
    done::<proto::Placed>(apply(&mut state, efi_machine("m1", "d1", "10.1.0.2")));
    grant(&mut state, 0, Name::Disk(String::from("d1-live")));
    let machine = machine_of(&state, "m1").expect("m1 is there");
    assert_eq!(
        (machine.phase(), machine.wanted()),
        (Phase::Stopped, Phase::Running),
        "m1 is starting"
    );
    assert!(
        not_whole(&state, "d1").is_some(),
        "its disk looks, to not_whole alone, like one a move left"
    );
    state
}

fn asked_to_capture(state: &mut State) -> Outcome {
    apply(
        state,
        change(Change::CaptureMachine(proto::CaptureMachine {
            machine: String::from("m1"),
            point: String::from("p1"),
            made: None,
            described: None,
            disks: vec![proto::CapturedDisk {
                name: String::from("boot"),
                disk: String::from("p1-disk"),
                live: String::from("p1-live"),
            }],
        })),
    )
}

fn asked_to_copy(state: &mut State) -> Outcome {
    apply(
        state,
        change(Change::CopyDisk(proto::CopyDisk {
            id: String::from("c1"),
            disk: String::from("d1"),
            live: String::from("c1-live"),
            source_live: String::from("d1-next"),
            ..Default::default()
        })),
    )
}

fn between_phases(refused: &Refusal) -> bool {
    refused.detail_type == "virtax.machine.WrongPhase"
        && refused.decode::<model::WrongPhase>().is_ok_and(|wrong| {
            wrong.phase == Phase::Stopped as i32 && wrong.toward == Some(Phase::Running as i32)
        })
}

fn not_whole_refusal(refused: &Refusal) -> bool {
    refused.detail_type == "virtax.machine.DiskNotWhole"
}

#[test]
fn from_the_tenth_rules_a_point_of_a_machine_just_starting_is_refused_as_between_phases() {
    let mut state = starting(10);
    let before = state.encode();
    let refused = refusal(asked_to_capture(&mut state));
    assert!(between_phases(&refused), "{refused:?}");
    assert_eq!(state.encode(), before, "nothing changes");
    transition(&mut state, "m1", Phase::Running);
    done::<model::Point>(asked_to_capture(&mut state));
}

#[test]
fn from_the_tenth_rules_a_copy_of_a_disk_its_machine_just_starting_writes_is_refused_as_between_phases()
 {
    let mut state = starting(10);
    let before = state.encode();
    let refused = refusal(asked_to_copy(&mut state));
    assert!(between_phases(&refused), "{refused:?}");
    assert_eq!(state.encode(), before, "nothing changes");
}

#[test]
fn below_the_tenth_rules_both_keep_their_words() {
    let mut state = starting(9);
    let before = state.encode();
    let refused = refusal(asked_to_capture(&mut state));
    assert!(not_whole_refusal(&refused), "a point: {refused:?}");
    let refused = refusal(asked_to_copy(&mut state));
    assert!(not_whole_refusal(&refused), "a copy: {refused:?}");
    assert_eq!(state.encode(), before, "nothing changes");
}

#[test]
fn from_the_tenth_rules_a_disk_a_move_left_not_whole_is_still_refused_as_not_whole() {
    let mut state = starting(10);
    transition(&mut state, "m1", Phase::Running);
    state.update::<Volumes, _>(&String::from("d1"), |volume| {
        volume.open = None;
        volume.held = None;
    });
    let refused = refusal(asked_to_copy(&mut state));
    assert!(not_whole_refusal(&refused), "{refused:?}");
    let refused = refusal(asked_to_capture(&mut state));
    assert!(not_whole_refusal(&refused), "{refused:?}");
}
