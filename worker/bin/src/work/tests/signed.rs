use super::*;

/// A moved machine's times are told from Run's arrival, and below zero when
/// this worker's view showed the move before Run came.
#[test]
fn a_time_before_the_one_it_is_told_from_is_below_zero() {
    let told = Instant::now();
    let later = told + Duration::from_micros(1500);
    assert_eq!(signed_us(told, later), 1500);
    assert_eq!(signed_us(later, told), -1500);
    assert_eq!(signed_us(told, told), 0);
}
