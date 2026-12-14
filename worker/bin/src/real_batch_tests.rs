use std::collections::VecDeque;

use virtax_cluster::proto as cluster;

use super::{BATCH, BATCH_BYTES, Queued, TooLarge, batch_of, smaller};

fn given_back(layer: &str, segments: usize) -> Queued {
    let reported = cluster::Reported {
        reported: Some(cluster::reported::Reported::GivenBack(
            cluster::reported::GivenBack {
                runs: Vec::new(),
                layer: Some(cluster::StoredLayerName {
                    name: Some(cluster::stored_layer_name::Name::Disk(layer.to_owned())),
                }),
                segments: (0..segments)
                    .map(|at| cluster::SegmentAt {
                        on: String::from("storage-1"),
                        at: at as u64 * (64 << 20),
                    })
                    .collect(),
                node: String::from("worker-0"),
            },
        )),
        ..Default::default()
    };
    Queued {
        registered: vec![cluster::Change {
            change: Some(cluster::change::Change::Reported(reported.clone())),
        }],
        reported,
        done: None,
        trace: None,
    }
}

fn bytes(batch: &[Queued]) -> usize {
    batch
        .iter()
        .map(|report| prost::Message::encoded_len(&report.reported))
        .sum()
}

#[test]
fn one_change_carries_at_most_its_bytes_and_its_count_of_reports_and_none_is_lost() {
    let mut pending: VecDeque<Queued> = (0..64)
        .map(|index| given_back(&format!("layer-{index}"), 3000))
        .collect();
    let mut sent = 0;
    while !pending.is_empty() {
        let batch = batch_of(&mut pending);
        assert!(!batch.is_empty(), "every batch carries a report");
        assert!(batch.len() <= BATCH);
        assert!(
            batch.len() == 1 || bytes(&batch) <= BATCH_BYTES,
            "a change of {} reports carries {} bytes",
            batch.len(),
            bytes(&batch)
        );
        sent += batch.len();
    }
    assert_eq!(sent, 64, "every report goes, in some change");
}

#[test]
fn small_reports_go_sixty_four_to_a_change() {
    let mut pending: VecDeque<Queued> = (0..100)
        .map(|index| given_back(&format!("layer-{index}"), 1))
        .collect();
    assert_eq!(batch_of(&mut pending).len(), BATCH);
    assert_eq!(batch_of(&mut pending).len(), 100 - BATCH);
}

const REFUSED: TooLarge = TooLarge(virtax_cluster::NotProposed::TooLarge {
    size: 5 << 20,
    most: 4 << 20,
});

fn segments(report: &Queued) -> usize {
    match &report.reported.reported {
        Some(cluster::reported::Reported::GivenBack(given)) => given.segments.len(),
        _ => 0,
    }
}

#[test]
fn a_change_refused_for_its_size_goes_again_smaller_and_never_as_it_was() {
    let batch: Vec<Queued> = (0..4)
        .map(|index| given_back(&format!("layer-{index}"), 10))
        .collect();
    let again = smaller(batch, REFUSED.clone());
    assert_eq!(
        again.len(),
        4,
        "a batch goes again as its reports, in order"
    );

    let again = smaller(vec![given_back("huge", 9000)], REFUSED.clone());
    assert_eq!(
        again.iter().map(segments).collect::<Vec<_>>(),
        vec![4500, 4500],
        "one report of segments given back goes again in two parts"
    );

    let (done, answered) = tokio::sync::oneshot::channel();
    let mut alone = given_back("one", 1);
    alone.done = Some(done);
    assert!(
        smaller(vec![alone], REFUSED.clone()).is_empty(),
        "a report that cannot be said in parts is dropped, not sent again"
    );
    assert!(
        answered.blocking_recv().expect("an answer").0.is_err(),
        "whoever waits on it is told it was refused"
    );
}
