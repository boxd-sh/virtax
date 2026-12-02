use super::{LOG_BOUND_PERCENT, bound_segments};

const MIB: u64 = 1 << 20;

#[test]
fn the_bound_is_one_number_the_owner_chose() {
    assert!(
        matches!(LOG_BOUND_PERCENT, 125 | 150),
        "the bound is 1.25x, or 1.5x if holding 1.25x costs a third of the guest's write speed: {LOG_BOUND_PERCENT}"
    );
}

#[test]
fn a_bound_of_125_and_of_150_hundredths_give_the_log_a_quarter_and_a_half_again() {
    assert_eq!(bound_segments(64 * MIB, 4 * MIB, 125), 20 + 2);
    assert_eq!(bound_segments(64 * MIB, 4 * MIB, 150), 24 + 2);
    assert_eq!(bound_segments(8 << 30, 64 * MIB, 125), 160 + 2);
    assert_eq!(bound_segments(8 << 30, 64 * MIB, 150), 192 + 2);
    assert_eq!(
        bound_segments(MIB, 64 * MIB, 125),
        1 + 2,
        "a part of a segment takes a whole one"
    );
}
