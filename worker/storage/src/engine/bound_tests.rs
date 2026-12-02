use super::bound_segments;

const MIB: u64 = 1 << 20;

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
