//! What the raise to the eleventh rules puts right.

use super::*;
use crate::proto;

#[test]
fn a_disk_open_on_a_worker_and_held_by_none_is_held_by_it_again() {
    let mut state = State::from(proto::State {
        rules: 10,
        ..Default::default()
    });
    for (name, open, held) in [
        ("d-open-unheld", Some("w1"), None),
        ("d-open-held", Some("w1"), Some("w1")),
        ("d-closed-held", None, Some("w2")),
        ("d-closed-unheld", None, None),
    ] {
        let Ok(_) = state.put::<Volumes>(proto::Volume {
            name: String::from(name),
            open: open.map(String::from),
            held: held.map(String::from),
            ..Default::default()
        });
    }
    at_the_raise(
        &mut state,
        &crate::proto::RaiseRules {
            to: 11,
            judged: Vec::new(),
        },
    );
    let held = |name: &str| {
        state
            .table::<Volumes>()
            .get(&String::from(name))
            .and_then(|volume| volume.held.clone())
    };
    assert_eq!(held("d-open-unheld").as_deref(), Some("w1"));
    assert_eq!(held("d-open-held").as_deref(), Some("w1"));
    assert_eq!(held("d-closed-held").as_deref(), Some("w2"));
    assert_eq!(
        held("d-closed-unheld"),
        None,
        "nothing is held that is open nowhere"
    );
}
