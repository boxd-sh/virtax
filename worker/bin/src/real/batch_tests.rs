use prost::Message;
use virtax_cluster::apply::{Answer, Outcome};
use virtax_cluster::proto as cluster;

use super::each_outcome;

#[test]
fn a_batch_s_answer_is_told_back_to_each_report_in_its_order() {
    use cluster::report_outcomes::{Answered, Outcome as Told, Refused, outcome::Outcome as One};
    let told = cluster::ReportOutcomes {
        outcomes: vec![
            Told {
                outcome: Some(One::Answered(Answered {
                    type_name: String::from("virtax.cluster.Noted"),
                    bytes: Vec::new(),
                })),
            },
            Told {
                outcome: Some(One::Refused(Refused {
                    code: 9,
                    reason: String::from("the segment is not free"),
                    detail_type: String::from("virtax.cluster.SegmentTaken"),
                    detail: Vec::new(),
                })),
            },
        ],
    };
    let answer = Outcome::Done(Answer {
        type_name: String::from("virtax.cluster.ReportOutcomes"),
        bytes: told.encode_to_vec(),
    });
    let each = each_outcome(Some(&answer), 2);
    assert!(matches!(each[0], Some(Outcome::Done(_))));
    match &each[1] {
        Some(Outcome::Refused(refusal)) => {
            assert_eq!(refusal.detail_type, "virtax.cluster.SegmentTaken")
        }
        other => panic!("the second report was refused: {other:?}"),
    }
}

#[test]
fn a_batch_answered_otherwise_tells_each_report_the_same() {
    let each = each_outcome(None, 3);
    assert_eq!(each.len(), 3);
    assert!(each.iter().all(Option::is_none));
}
