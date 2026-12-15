mod sign;

use virtax_license::{Rejection, read};

#[test]
#[ignore = "release/takes-no-development-license runs it in the release's own profile"]
fn this_build_takes_no_development_license() {
    let texts = [
        sign::text(&sign::payload()),
        String::from(include_str!("vectors/opt-out.txt")),
        String::from(include_str!("vectors/expired.txt")),
        String::from(include_str!("vectors/expired-bound.txt")),
    ];
    for text in texts {
        assert_eq!(read(&text, None), Err(Rejection::UnknownKey));
    }
}
