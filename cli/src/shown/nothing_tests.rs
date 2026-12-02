use super::*;

#[test]
fn a_host_that_points_at_nothing_shows_nothing() {
    assert_eq!(host_target(None), "nothing");
    assert_eq!(
        host_target(Some(&HostTarget {
            machine: "mch_1".to_owned(),
            port: 80,
        })),
        "mch_1:80"
    );
}
