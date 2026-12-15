use virtax_license::{ClusterId, Feature, Keys, Rejection, Terms};

const ALL: [&str; 9] = [
    include_str!("vectors/opt-out.txt"),
    include_str!("vectors/no-features.txt"),
    include_str!("vectors/noncommercial.txt"),
    include_str!("vectors/unknown-feature.txt"),
    include_str!("vectors/bound-cluster.txt"),
    include_str!("vectors/expired.txt"),
    include_str!("vectors/expired-bound.txt"),
    include_str!("vectors/unknown-terms.txt"),
    include_str!("vectors/no-terms.txt"),
];

fn bound() -> ClusterId {
    "00112233445566778899aabbccddeeff"
        .parse()
        .expect("a cluster id")
}

#[test]
fn a_release_build_takes_none_of_the_vectors() {
    for text in ALL {
        assert_eq!(
            Keys::RELEASE.read(text, Some(&bound())),
            Err(Rejection::UnknownKey)
        );
    }
}

#[test]
fn this_build_reads_the_vectors_as_its_kind_of_build_does() {
    for text in ALL {
        #[cfg(debug_assertions)]
        let expected = Keys::DEBUG.read(text, Some(&bound()));
        #[cfg(not(debug_assertions))]
        let expected = Err(Rejection::UnknownKey);
        assert_eq!(virtax_license::read(text, Some(&bound())), expected);
    }
}

#[test]
fn feature_1_is_named_usage_reports_opt_out() {
    assert_eq!(Feature::UsageReportsOptOut.number(), 1);
    assert_eq!(Feature::UsageReportsOptOut.name(), "usage-reports-opt-out");
}

#[test]
fn terms_are_numbered_named_and_said_as_the_spec_writes_them() {
    let all: Vec<(u32, &str, &str)> = Terms::ALL
        .into_iter()
        .map(|terms| (terms.number(), terms.name(), terms.said()))
        .collect();
    assert_eq!(
        all,
        [
            (1, "noncommercial", "Noncommercial use"),
            (2, "small-company", "Small Company Exception"),
            (3, "evaluation", "Evaluation"),
            (4, "commercial", "Commercial license"),
        ]
    );
    assert_eq!(Terms::of_number(0), None);
    assert_eq!(Terms::of_number(5), None);
}
