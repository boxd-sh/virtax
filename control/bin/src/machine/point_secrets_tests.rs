use virtax_cluster::state::{Points, State};
use virtax_machine::proto::{Environment, FromPoint, Inside, NoSuchStore, Point, Start, start};

use super::point_secrets;

/// The point p1, whose machine took its environment from the store sto_1,
/// which is gone.
fn a_point_whose_store_is_gone() -> State {
    let mut state = State::default();
    let Ok(_) = state.put::<Points>(Point {
        id: String::from("p1"),
        ready: true,
        inside: Some(Inside {
            environment: Some(Environment {
                env_from: vec![String::from("sto_1")],
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    });
    state
}

#[test]
fn a_machine_from_a_point_whose_store_is_gone_is_refused_as_it_comes_in() {
    let state = a_point_whose_store_is_gone();
    let start = Start {
        from: Some(start::From::Point(FromPoint {
            point: String::from("p1"),
            disk: String::from("dsk_a"),
        })),
    };
    let refused = point_secrets(&state, Some(&start)).expect_err("refused");
    assert!(
        crate::failure::detail_of::<NoSuchStore>(&refused).is_some(),
        "{refused:?}"
    );
    assert!(point_secrets(&state, None).is_ok());
}
