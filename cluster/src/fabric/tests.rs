use super::*;

fn seen(network: &str, learned: u64, announced: u64) -> proto::NetworkSeen {
    proto::NetworkSeen {
        network: String::from(network),
        learned,
        announced,
    }
}

#[test]
fn learned_is_the_most_any_worker_holds_announced_is_added_up_and_an_old_term_counts_for_nothing() {
    let fabric = Fabric::default();
    fabric.heard("w-1", 3, vec![seen("a", 10, 2), seen("b", 1, 1)]);
    fabric.heard("w-2", 3, vec![seen("a", 12, 5)]);
    fabric.heard("w-3", 2, vec![seen("a", 99, 99)]);
    let figures = fabric.figures(3);
    let a = figures["a"];
    assert_eq!((a.learned, a.announced), (12, 7));
    assert!(a.said.is_some());
    assert_eq!((figures["b"].learned, figures["b"].announced), (1, 1));
    assert!(
        fabric.figures(4).is_empty(),
        "a worker not heard since this leader began counts for nothing"
    );
    assert_eq!(
        read(answer(&figures)),
        figures,
        "the wire keeps what it says"
    );
}
