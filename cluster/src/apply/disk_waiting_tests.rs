use super::*;

fn apply(state: &mut State, change: proto::Change) -> Outcome {
    apply_to(state, change)
}

fn waiting(state: &mut State, why: Option<&str>) -> Outcome {
    apply(
        state,
        proto::Change {
            change: Some(Change::Reported(proto::Reported {
                reported: Some(Reported::DiskWaiting(proto::reported::DiskWaiting {
                    disk: String::from("dsk_1"),
                    why: why.map(String::from),
                })),
                ..Default::default()
            })),
        },
    )
}

#[test]
fn a_disk_says_why_it_waits_until_the_reason_is_taken_away_or_it_is_ready() {
    let mut state = State::from(proto::State {
        disks: vec![model::Disk {
            id: String::from("dsk_1"),
            ..Default::default()
        }],
        ..Default::default()
    });
    waiting(
        &mut state,
        Some("the pool has no room for its image's layer"),
    );
    assert_eq!(
        state.disks[0].waiting.as_deref(),
        Some("the pool has no room for its image's layer")
    );
    waiting(&mut state, None);
    assert_eq!(state.disks[0].waiting, None);
    waiting(&mut state, Some("fetching its image from docker.io"));
    state.disks[0].ready = true;
    waiting(&mut state, Some("late"));
    assert_eq!(
        state.disks[0].waiting, None,
        "a ready disk waits for nothing"
    );
    state.disks[0].ready = false;
    waiting(&mut state, Some("fetching its image from docker.io"));
    state.disks[0].ready = true;
    let noted = apply(
        &mut state,
        proto::Change {
            change: Some(Change::LeaderElected(Default::default())),
        },
    );
    assert!(matches!(noted, Outcome::Done(_)));
    assert_eq!(
        state.disks[0].waiting, None,
        "the reason goes once the disk is ready"
    );
    assert!(matches!(
        apply(
            &mut state,
            proto::Change {
                change: Some(Change::Reported(proto::Reported {
                    reported: Some(Reported::DiskWaiting(proto::reported::DiskWaiting {
                        disk: String::from("dsk_none"),
                        why: Some(String::from("x")),
                    })),
                    ..Default::default()
                })),
            },
        ),
        Outcome::Refused(_)
    ));
}
