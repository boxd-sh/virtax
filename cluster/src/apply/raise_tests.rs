use super::*;

fn apply(state: &mut State, change: proto::Change) -> Outcome {
    apply_to(state, change)
}

fn raise(to: u32) -> proto::Change {
    proto::Change {
        change: Some(Change::RaiseRules(proto::RaiseRules { to })),
    }
}

#[test]
fn the_rules_are_raised_from_the_change_on_and_never_lowered_or_raised_to_what_is_agreed() {
    let mut state = State::default();
    state
        .control_builds
        .insert(String::from("ctl-0"), String::from("b"));
    state
        .control_applies
        .insert(String::from("ctl-0"), proto::Applies { from: 1, to: 9 });
    assert_eq!(crate::rules_of(&state), 1);
    let refused = |state: &mut State, to: u32| {
        let before = state.clone();
        let outcome = apply(state, raise(to));
        assert!(
            matches!(outcome, Outcome::Refused(_)),
            "a raise to {to}: {outcome:?}"
        );
        assert!(*state == before, "a refused raise changes nothing");
    };
    refused(&mut state, 1);
    refused(&mut state, 0);
    assert!(matches!(apply(&mut state, raise(3)), Outcome::Done(_)));
    assert_eq!(crate::rules_of(&state), 3);
    refused(&mut state, 3);
    refused(&mut state, 2);
    assert!(matches!(apply(&mut state, raise(4)), Outcome::Done(_)));
    assert_eq!(state.rules, 4);
}

#[test]
fn a_raise_past_a_node_the_state_knows_cannot_follow_is_refused_as_it_is_applied() {
    let mut state = State::default();
    state
        .control_builds
        .insert(String::from("ctl-0"), String::from("b"));
    state
        .control_applies
        .insert(String::from("ctl-0"), proto::Applies { from: 1, to: 2 });
    apply(
        &mut state,
        proto::Change {
            change: Some(Change::Join(proto::JoinNode {
                name: String::from("w1"),
                at: String::from("10.0.0.1"),
                kind: proto::NodeKind::Worker as i32,
                applies: None,
            })),
        },
    );
    let before = state.clone();
    let outcome = apply(&mut state, raise(2));
    assert!(
        matches!(outcome, Outcome::Refused(_)),
        "a member that joined in the instant before, and has not said what it applies, is not passed: {outcome:?}"
    );
    assert!(state == before);
    crate::state::members::edit_member(&mut state, 0, |member| {
        member.applies = Some(proto::Applies { from: 1, to: 2 })
    });
    assert!(matches!(apply(&mut state, raise(2)), Outcome::Done(_)));
    assert_eq!(crate::rules_of(&state), 2);
}
