#![cfg(debug_assertions)]

mod sign;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use prost::Message;
use sign::Signed;
use sign::{payload, signature_over, signed, text, text_of};
use virtax_license::{At, ClusterId, Feature, Keys, Licensed, MOST_BYTES, Rejection, Terms};

fn read(text: &str) -> Result<virtax_license::License, Rejection> {
    Keys::DEBUG.read(text, None)
}

fn cluster() -> ClusterId {
    "00112233445566778899aabbccddeeff"
        .parse()
        .expect("a cluster id")
}

fn encoded(signed: &Signed) -> String {
    URL_SAFE_NO_PAD.encode(signed.encode_to_vec())
}

#[test]
fn a_text_signed_with_the_development_key_is_taken() {
    let license = read(&text(&payload())).expect("taken");
    assert_eq!(license.features, [Feature::UsageReportsOptOut]);
}

#[test]
fn white_space_around_the_text_is_not_part_of_it() {
    assert!(read(&format!("  \n\t{}\r\n ", text(&payload()))).is_ok());
}

#[test]
fn what_is_not_a_license() {
    let good = encoded(&signed(&payload()));
    let texts = [
        String::new(),
        String::from("hello"),
        String::from("virtax-lic1"),
        format!("virtax-lic1{good}"),
        format!("virtax-lic_{good}"),
        format!("virtax-lic01_{good}"),
        format!("virtax-lic+1_{good}"),
        format!("virtax-lic 1_{good}"),
        format!("virtax-lic1_{good}="),
        format!("virtax-lic1_{}", good.replacen('A', "+", 1)),
        format!("virtax-lic1_{}", good.replacen('A', "/", 1)),
        format!("virtax-lic1_{}", good.replacen('A', "!", 1)),
        format!("virtax-lic1_{} ", &good[..good.len() / 2]),
        format!("VIRTAX-LIC1_{good}"),
        String::from("virtax-lic1_AAAA"),
        format!("virtax-lic0_{good}"),
        format!("virtax-lic00_{good}"),
        format!("virtax-lic-1_{good}"),
    ];
    for text in texts {
        assert_eq!(read(&text), Err(Rejection::NotALicense), "{text:?}");
    }
}

#[test]
fn a_text_of_more_than_4_kib_is_not_a_license_before_anything_is_decoded() {
    let mut long = payload();
    long.licensee = "x".repeat(MOST_BYTES);
    assert_eq!(read(&text(&long)), Err(Rejection::NotALicense));
    let lic2 = format!("virtax-lic2_{}", "A".repeat(MOST_BYTES));
    assert_eq!(read(&lic2), Err(Rejection::NotALicense));
    let mut fits = payload();
    fits.licensee = String::from("x");
    let length = text(&fits).len();
    fits.licensee = "x".repeat(1 + MOST_BYTES * 3 / 4 - length * 3 / 4 - 8);
    let near = text(&fits);
    assert!(near.len() <= MOST_BYTES, "{}", near.len());
    assert!(read(&near).is_ok());
}

#[test]
fn a_signature_that_is_not_64_bytes_is_not_a_license() {
    for length in [0, 63, 65] {
        let mut bad = signed(&payload());
        bad.signature.resize(length, 0);
        assert_eq!(read(&text_of(&bad)), Err(Rejection::NotALicense));
    }
}

#[test]
fn a_signed_payload_that_does_not_decode_is_not_a_license() {
    let bytes = vec![0x0a, 0xff];
    let bad = Signed {
        key: sign::DEVELOPMENT_ID,
        signature: signature_over(&bytes),
        payload: bytes,
    };
    assert_eq!(read(&text_of(&bad)), Err(Rejection::NotALicense));
}

#[test]
fn a_signed_id_that_is_not_16_bytes_is_not_a_license() {
    for length in [0, 15, 17] {
        let mut bad = payload();
        bad.id = vec![7; length];
        assert_eq!(read(&text(&bad)), Err(Rejection::NotALicense));
    }
}

#[test]
fn another_format_number_is_a_newer_format() {
    let good = encoded(&signed(&payload()));
    for number in ["2", "10", "99999999999"] {
        let text = format!("virtax-lic{number}_{good}");
        assert_eq!(read(&text), Err(Rejection::NewerFormat), "{number}");
    }
    assert_eq!(read("virtax-lic2_!!"), Err(Rejection::NewerFormat));
}

#[test]
fn a_payload_whose_format_is_not_the_prefix_s() {
    let mut newer = payload();
    newer.format = 2;
    assert_eq!(read(&text(&newer)), Err(Rejection::NewerFormat));
    let mut older = payload();
    older.format = 0;
    assert_eq!(read(&text(&older)), Err(Rejection::NotALicense));
}

#[test]
fn a_key_this_build_does_not_carry_is_unknown() {
    for key in [0, 2, 0xFFFF_0002] {
        let mut other = signed(&payload());
        other.key = key;
        other.signature = vec![0; 64];
        assert_eq!(read(&text_of(&other)), Err(Rejection::UnknownKey));
    }
    assert_eq!(
        Keys::RELEASE.read(&text(&payload()), None),
        Err(Rejection::UnknownKey)
    );
}

#[test]
fn key_1_is_known_and_checks_its_own_signatures() {
    let mut by_one = signed(&payload());
    by_one.key = 1;
    assert_eq!(
        Keys::RELEASE.read(&text_of(&by_one), None),
        Err(Rejection::BadSignature)
    );
}

#[test]
fn a_changed_text_does_not_hold() {
    let good = signed(&payload());
    let mut payload_changed = good.clone();
    payload_changed.payload[3] ^= 1;
    let mut signature_changed = good.clone();
    signature_changed.signature[10] ^= 1;
    let mut without_context = good.clone();
    without_context.signature = {
        use ed25519_dalek::Signer;
        sign::development().sign(&good.payload).to_bytes().to_vec()
    };
    for bad in [payload_changed, signature_changed, without_context] {
        assert_eq!(read(&text_of(&bad)), Err(Rejection::BadSignature));
    }
}

#[test]
fn a_signature_is_checked_strictly() {
    const ORDER: [u8; 32] = [
        0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde,
        0x14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10,
    ];
    let mut malleable = signed(&payload());
    let mut carry = 0u16;
    for (s, l) in malleable.signature[32..].iter_mut().zip(ORDER) {
        let sum = u16::from(*s) + u16::from(l) + carry;
        *s = sum.to_le_bytes()[0];
        carry = sum >> 8;
    }
    assert_eq!(read(&text_of(&malleable)), Err(Rejection::BadSignature));
}

#[test]
fn a_bound_license_is_for_another_cluster_anywhere_else() {
    let mut bound = payload();
    bound.cluster = Some(cluster().to_string());
    let text = text(&bound);
    assert_eq!(
        Keys::DEBUG
            .read(&text, Some(&cluster()))
            .map(|license| license.cluster),
        Ok(Some(cluster()))
    );
    let elsewhere: ClusterId = "0123456789abcdef0123456789abcdef".parse().expect("an id");
    assert_eq!(
        Keys::DEBUG.read(&text, Some(&elsewhere)),
        Err(Rejection::OtherCluster)
    );
    assert_eq!(Keys::DEBUG.read(&text, None), Err(Rejection::OtherCluster));
    for named in ["00112233445566778899AABBCCDDEEFF", "0011", ""] {
        bound.cluster = Some(String::from(named));
        let text = sign::text(&bound);
        assert_eq!(
            Keys::DEBUG.read(&text, Some(&cluster())),
            Err(Rejection::OtherCluster)
        );
    }
}

#[test]
fn dates_that_do_not_read() {
    let cases = [
        (1_797_206_400, 0),
        (0, 0),
        (1_797_206_400, 1_797_206_399),
        (-1, 1_797_206_400),
        (1_797_206_400, 253_402_300_800),
        (1_797_206_400, i64::MAX),
    ];
    for (issued, expires) in cases {
        let mut bad = payload();
        bad.issued = issued;
        bad.expires = expires;
        assert_eq!(
            read(&text(&bad)),
            Err(Rejection::BadDates),
            "{issued} {expires}"
        );
    }
    let mut one_second = payload();
    one_second.expires = one_second.issued;
    assert!(read(&text(&one_second)).is_ok());
}

#[test]
fn the_first_reason_in_the_order_written_is_given() {
    let mut both = payload();
    both.cluster = Some(cluster().to_string());
    both.expires = 0;
    assert_eq!(read(&text(&both)), Err(Rejection::OtherCluster));
    let mut unknown_and_bad = signed(&payload());
    unknown_and_bad.key = 9;
    unknown_and_bad.payload[0] ^= 1;
    assert_eq!(read(&text_of(&unknown_and_bad)), Err(Rejection::UnknownKey));
    let mut bad_and_bound = signed(&both);
    bad_and_bound.signature[0] ^= 1;
    assert_eq!(read(&text_of(&bad_and_bound)), Err(Rejection::BadSignature));
}

#[test]
fn grace_is_never_more_than_30_days() {
    let mut long = payload();
    long.grace_days = 45;
    assert_eq!(read(&text(&long)).map(|license| license.grace_days), Ok(30));
}

#[test]
fn features_this_build_does_not_know_are_dropped() {
    let mut many = payload();
    many.features = vec![99, 1, 0, 1, 2];
    assert_eq!(
        read(&text(&many)).map(|license| license.features),
        Ok(vec![Feature::UsageReportsOptOut])
    );
}

#[test]
fn every_reason_has_its_words_and_shows_none_of_the_text() {
    let names: Vec<&str> = Rejection::ALL.iter().map(|why| why.name()).collect();
    assert_eq!(
        names,
        [
            "not-a-license",
            "newer-format",
            "unknown-key",
            "bad-signature",
            "other-cluster",
            "unbound-evaluation",
            "bad-dates"
        ]
    );
    assert_eq!(
        Rejection::UnboundEvaluation.to_string(),
        "An evaluation license names the cluster it is for, and this one names none."
    );
    assert_eq!(
        Rejection::NewerFormat.to_string(),
        "The license was made for a newer virtax. Upgrade the cluster, then install it."
    );
    let text = text(&payload());
    let mut bad = signed(&payload());
    bad.signature[0] ^= 1;
    let why = read(&text_of(&bad)).expect_err("refused");
    assert!(!format!("{why:?} {why}").contains(&text[12..30]));
}

#[test]
fn a_newer_format_is_newer_whatever_follows_it() {
    for rest in ["!", "!!", "=", "AA=", "+/", " x", ""] {
        let text = format!("virtax-lic2_{rest}");
        assert_eq!(read(&text), Err(Rejection::NewerFormat), "{text:?}");
    }
}

#[test]
fn read_for_any_cluster_takes_a_bound_license_and_refuses_the_rest_as_before() {
    let mut bound = payload();
    bound.cluster = Some(cluster().to_string());
    let license = Keys::DEBUG
        .read_for_any_cluster(&text(&bound))
        .expect("a license for some cluster");
    assert_eq!(license.cluster, Some(cluster()));
    bound.cluster = Some(String::from("not an id"));
    assert_eq!(
        Keys::DEBUG.read_for_any_cluster(&text(&bound)),
        Err(Rejection::OtherCluster)
    );
    assert_eq!(
        Keys::DEBUG.read_for_any_cluster("virtax-lic1_AAAA"),
        Err(Rejection::NotALicense)
    );
    let mut undated = payload();
    undated.expires = 0;
    assert_eq!(
        Keys::DEBUG.read_for_any_cluster(&text(&undated)),
        Err(Rejection::BadDates)
    );
}

fn evaluation() -> sign::Payload {
    let mut evaluation = payload();
    evaluation.terms = Terms::Evaluation.number();
    evaluation
}

#[test]
fn an_evaluation_that_names_no_cluster_is_taken_nowhere() {
    let text = text(&evaluation());
    let elsewhere: ClusterId = "0123456789abcdef0123456789abcdef".parse().expect("an id");
    for cluster in [Some(&cluster()), Some(&elsewhere), None] {
        assert_eq!(
            Keys::DEBUG.read(&text, cluster),
            Err(Rejection::UnboundEvaluation)
        );
        assert_eq!(
            Keys::DEBUG.licensed(Some(&text), cluster, At(1_797_206_400)),
            Licensed::Rejected(Rejection::UnboundEvaluation)
        );
    }
    assert_eq!(
        Keys::DEBUG.read_for_any_cluster(&text),
        Err(Rejection::UnboundEvaluation)
    );
}

#[test]
fn an_evaluation_bound_to_a_cluster_is_taken_only_there() {
    let mut bound = evaluation();
    bound.cluster = Some(cluster().to_string());
    let text = text(&bound);
    let license = Keys::DEBUG
        .read(&text, Some(&cluster()))
        .expect("taken in its cluster");
    assert_eq!(
        (license.terms, license.cluster),
        (Some(Terms::Evaluation), Some(cluster()))
    );
    assert_eq!(
        Keys::DEBUG
            .read_for_any_cluster(&text)
            .map(|license| license.cluster),
        Ok(Some(cluster()))
    );
    let elsewhere: ClusterId = "0123456789abcdef0123456789abcdef".parse().expect("an id");
    assert_eq!(
        Keys::DEBUG.read(&text, Some(&elsewhere)),
        Err(Rejection::OtherCluster)
    );
    assert_eq!(Keys::DEBUG.read(&text, None), Err(Rejection::OtherCluster));
}

#[test]
fn the_other_terms_and_none_are_taken_without_a_cluster_as_before() {
    for terms in [
        Terms::Noncommercial.number(),
        Terms::SmallCompany.number(),
        Terms::Commercial.number(),
        0,
        99,
    ] {
        let mut unbound = payload();
        unbound.terms = terms;
        let text = text(&unbound);
        assert_eq!(
            Keys::DEBUG
                .read(&text, Some(&cluster()))
                .map(|license| license.cluster),
            Ok(None),
            "{terms}"
        );
        assert!(Keys::DEBUG.read(&text, None).is_ok(), "{terms}");
        assert!(Keys::DEBUG.read_for_any_cluster(&text).is_ok(), "{terms}");
    }
}

#[test]
fn an_unbound_evaluation_comes_after_other_cluster_and_before_bad_dates() {
    let mut undated = evaluation();
    undated.expires = 0;
    assert_eq!(read(&text(&undated)), Err(Rejection::UnboundEvaluation));
    let mut misnamed = evaluation();
    misnamed.cluster = Some(String::from("not an id"));
    misnamed.expires = 0;
    assert_eq!(
        Keys::DEBUG.read(&text(&misnamed), Some(&cluster())),
        Err(Rejection::OtherCluster)
    );
    let mut unsigned = signed(&evaluation());
    unsigned.signature[0] ^= 1;
    assert_eq!(read(&text_of(&unsigned)), Err(Rejection::BadSignature));
}
