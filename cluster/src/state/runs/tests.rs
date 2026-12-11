use super::{PlaceRuns, covering, covers, end_of, places_of};
use crate::apply::SEGMENT;
use crate::proto;
use crate::state::table::Table;
use proto::place_run::Use;

fn run(on: &str, start: u64, places: u64) -> proto::PlaceRun {
    proto::PlaceRun {
        on: String::from(on),
        start,
        places,
        r#use: Some(Use::Sealed(proto::segment::Sealed {
            layer: Some(proto::StoredLayerName {
                name: Some(proto::stored_layer_name::Name::Disk(String::from("d1"))),
            }),
        })),
    }
}

#[test]
fn a_run_holds_its_places_and_no_other() {
    let three = run("storage-1", 4 * SEGMENT, 3);
    assert_eq!(end_of(&three), 7 * SEGMENT);
    for place in 4..7 {
        assert!(covers(&three, "storage-1", place * SEGMENT));
    }
    for at in [3 * SEGMENT, 7 * SEGMENT, 4 * SEGMENT + 4096] {
        assert!(!covers(&three, "storage-1", at), "{at}");
    }
    assert!(!covers(&three, "storage-2", 4 * SEGMENT));
    let ats: Vec<u64> = places_of(&three).map(|place| place.at).collect();
    assert_eq!(ats, vec![4 * SEGMENT, 5 * SEGMENT, 6 * SEGMENT]);
}

#[test]
fn the_run_that_holds_a_place_is_found_back_from_it_on_its_own_volume() {
    let runs = Table::<PlaceRuns>::of(vec![
        run("storage-1", 0, 2),
        run("storage-1", 4 * SEGMENT, 3),
        run("storage-1", 4 * SEGMENT + 4096, 1),
        run("storage-2", 5 * SEGMENT, 1),
    ])
    .expect("taken");
    let found = |on: &str, at: u64| covering(&runs, on, at).map(|run| (run.on.clone(), run.start));
    assert_eq!(
        found("storage-1", SEGMENT),
        Some((String::from("storage-1"), 0))
    );
    assert_eq!(found("storage-1", 2 * SEGMENT), None);
    assert_eq!(
        found("storage-1", 6 * SEGMENT),
        Some((String::from("storage-1"), 4 * SEGMENT))
    );
    assert_eq!(
        found("storage-1", 4 * SEGMENT + 4096),
        Some((String::from("storage-1"), 4 * SEGMENT + 4096))
    );
    assert_eq!(found("storage-1", 7 * SEGMENT), None);
    assert_eq!(found("storage-2", 4 * SEGMENT), None);
}
