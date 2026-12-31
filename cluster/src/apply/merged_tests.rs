use super::*;

fn report(state: &mut State, reported: Option<Reported>, sequence: u64) -> Outcome {
    apply_to(
        state,
        proto::Change {
            change: Some(Change::Reported(proto::Reported {
                reported,
                by: String::from("w1"),
                sequence,
                ..Default::default()
            })),
        },
    )
}

#[test]
fn a_merge_and_its_let_go_are_refused_and_change_nothing_until_the_change_is_applied() {
    for rules in [crate::rules::SIXTEENTH, crate::rules::SEVENTEENTH] {
        let mut state = State::from(proto::State {
            rules,
            ..Default::default()
        });
        let mut twin = state.clone();
        for (reported, sequence) in [
            Reported::Merged(proto::Merged {
                run: vec![String::from("d1.a"), String::from("d1.b")],
                into: String::from("d1.m"),
                places: Some(proto::Places::default()),
            }),
            Reported::LetGo(String::from("d1.m")),
        ]
        .into_iter()
        .zip(1..)
        {
            assert!(
                matches!(
                    report(&mut state, Some(reported), sequence),
                    Outcome::Refused(_)
                ),
                "refused at rules {rules}"
            );
            assert!(matches!(
                report(&mut twin, None, sequence),
                Outcome::Refused(_)
            ));
            assert_eq!(
                state.encode(),
                twin.encode(),
                "no more changed at rules {rules} than by a report of nothing"
            );
        }
    }
}
