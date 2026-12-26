//! Two copies of a state compared row by row: a row both hold as the very
//! same row is the same without being compared, and every difference is
//! still found: a row changed in place, a row added, a row gone, and the
//! order rows stand in.

use virtax_machine::proto as model;

use crate::proto::KeptStore;
use crate::state::{State, Stores};

/// A secret store `id` holding the one secret `name`.
fn store(id: &str, name: &str) -> KeptStore {
    KeptStore {
        store: Some(model::SecretStore {
            id: String::from(id),
            secrets: vec![String::from(name)],
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// A state of three secret stores, put n1, n2, n3.
fn three() -> State {
    let mut state = State::default();
    for (id, name) in [("n1", "a"), ("n2", "b"), ("n3", "c")] {
        let Ok(_) = state.put::<Stores>(store(id, name));
    }
    state
}

#[test]
fn a_copy_shares_every_row_and_is_the_same() {
    let state = three();
    let copy = state.clone();
    assert!(state == copy);
    assert!(state.differing_tables(&copy).is_empty());
}

#[test]
fn a_row_changed_in_place_is_found() {
    let state = three();
    let mut copy = state.clone();
    let Ok(_) = copy.put::<Stores>(store("n2", "changed"));
    assert!(
        state.differing_tables(&copy).contains(&"stores"),
        "the stores differ"
    );
    assert!(state != copy);
}

#[test]
fn a_row_put_again_as_it_was_is_the_same() {
    let state = three();
    let mut copy = state.clone();
    let Ok(_) = copy.put::<Stores>(store("n2", "b"));
    assert!(
        state.differing_tables(&copy).is_empty(),
        "the same row, made anew, compares the same"
    );
}

#[test]
fn a_row_added_or_gone_is_found() {
    let state = three();
    let mut added = state.clone();
    let Ok(_) = added.put::<Stores>(store("n4", "d"));
    assert!(
        state.differing_tables(&added).contains(&"stores"),
        "the stores differ"
    );
    let mut gone = state.clone();
    gone.delete::<Stores>(&String::from("n2"));
    assert!(
        state.differing_tables(&gone).contains(&"stores"),
        "the stores differ"
    );
    let mut swapped = state.clone();
    swapped.delete::<Stores>(&String::from("n3"));
    let Ok(_) = swapped.put::<Stores>(store("n4", "c"));
    assert!(
        state.differing_tables(&swapped).contains(&"stores"),
        "as many rows, one of them another"
    );
}

#[test]
fn the_order_rows_stand_in_is_found() {
    let state = three();
    let mut other = State::default();
    for (id, name) in [("n2", "b"), ("n1", "a"), ("n3", "c")] {
        let Ok(_) = other.put::<Stores>(store(id, name));
    }
    assert!(
        state.differing_tables(&other).contains(&"stores"),
        "the same rows standing in another order"
    );
}
