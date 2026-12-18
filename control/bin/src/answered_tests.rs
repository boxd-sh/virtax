use virtax_cluster::proto::Placed;
use virtax_machine::proto::{Architecture, Needs, Point};

use super::Answered;

fn needs(architecture: Architecture) -> Option<Needs> {
    Some(Needs {
        architecture: architecture as i32,
    })
}

#[test]
fn a_machine_made_before_the_eighth_rules_is_answered_as_needing_x86_64() {
    assert_eq!(
        Placed::default().answered().needs,
        needs(Architecture::X8664)
    );
}

#[test]
fn a_machine_that_says_what_it_needs_is_answered_as_it_says() {
    let placed = Placed {
        needs: needs(Architecture::Arm64),
        ..Placed::default()
    };
    assert_eq!(placed.answered().needs, needs(Architecture::Arm64));
}

#[test]
fn a_point_captured_before_the_eighth_rules_is_answered_as_needing_x86_64() {
    assert_eq!(
        Point::default().answered().needs,
        needs(Architecture::X8664)
    );
}

#[test]
fn a_point_that_says_what_it_needs_is_answered_as_it_says() {
    let point = Point {
        needs: needs(Architecture::Arm64),
        ..Point::default()
    };
    assert_eq!(point.answered().needs, needs(Architecture::Arm64));
}

/// Every handler that answers one machine or one point answers it through
/// `answer`, so that none leaves out what it needs.
#[test]
fn every_answer_of_one_machine_or_point_says_what_it_needs() {
    for (name, source) in [
        ("machine.rs", include_str!("machine.rs")),
        ("point.rs", include_str!("point.rs")),
        ("inside.rs", include_str!("inside.rs")),
    ] {
        let mut rest = source;
        while let Some(at) = rest.find("-> Result<Response<") {
            let after = &rest[at + "-> Result<Response<".len()..];
            let end = after.find("\n    }\n").unwrap_or(after.len());
            let body = &after[..end];
            if after.starts_with("Placed>") || after.starts_with("Point>") {
                assert!(
                    !body.contains("Response::new"),
                    "{name}: a handler answers one machine or point without `answer`: {}",
                    &body[..body.len().min(200)]
                );
                assert!(body.contains("crate::answered::answer"), "{name}: {body}");
            }
            rest = after;
        }
    }
}
