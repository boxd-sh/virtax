//! What is left of a bring of several layers of memory, some of them here
//! as the storage server's conversation ends, is given to the storage server
//! that comes back; a bring all of whose layers are here is given again to
//! none.

use super::*;
use crate::cluster::Local;
use crate::state::State;

fn worker(directory: &tempfile::TempDir) -> Local {
    Local::open("w-1".into(), directory.path().join("record.json"), || {
        State::new(64 << 20, Vec::new())
    })
    .unwrap()
}

fn bring(layers: &[&str]) -> Order {
    Order::Bring(
        layers
            .iter()
            .map(|layer| MemoryLayerName::from(*layer))
            .collect(),
        Default::default(),
    )
}

async fn here(cluster: &Local, heard: &Hearing, layer: &str) {
    heard_for_test(
        cluster,
        heard,
        wire::told::Told::Here(wire::TellHere {
            layer: layer.to_owned(),
        }),
    )
    .await;
}

/// The orders the storage server that comes back is given, of those `sent`.
fn given_again(
    heard: &Hearing,
    sent: &[(Order, Option<virtax_program::TraceContext>)],
) -> Vec<Order> {
    heard
        .still_unanswered(sent)
        .into_iter()
        .map(|(order, _)| order)
        .filter(Order::is_given_again)
        .collect()
}

#[tokio::test]
async fn what_is_left_of_a_bring_is_given_to_the_storage_server_that_comes_back() {
    let directory = tempfile::tempdir().unwrap();
    let cluster = worker(&directory);
    let heard = Hearing::default();
    let sent = bring(&["mem_small", "mem_large"]);
    heard.ordered(&sent);
    let sent = [(sent, None)];
    here(&cluster, &heard, "mem_small").await;
    assert_eq!(
        given_again(&heard, &sent),
        [bring(&["mem_large"])],
        "the layer that is not here yet is brought by the storage server that comes back"
    );
    heard.fail_cut(&sent);
    assert_eq!(
        heard.unanswered(&|_| true),
        [bring(&["mem_large"])],
        "and it is still waited for, not failed"
    );
    here(&cluster, &heard, "mem_large").await;
    assert_eq!(
        given_again(&heard, &sent),
        Vec::<Order>::new(),
        "a bring all of whose layers are here is given again to none"
    );
}

/// Two brings of one layer wait at once, the second wake's own included:
/// each is given again as the rest of its own, never taken for the other's.
#[tokio::test]
async fn two_brings_of_one_layer_are_each_given_again() {
    let directory = tempfile::tempdir().unwrap();
    let cluster = worker(&directory);
    // Two wakes over a base, the first one's top here.
    let heard = Hearing::default();
    let (first, second) = (
        bring(&["mem_base", "mem_top1"]),
        bring(&["mem_base", "mem_top2"]),
    );
    heard.ordered(&first);
    heard.ordered(&second);
    let sent = [(first, None), (second.clone(), None)];
    here(&cluster, &heard, "mem_top1").await;
    assert_eq!(
        given_again(&heard, &sent),
        [bring(&["mem_base"]), second],
        "the first wake's rest, and the second's whole"
    );
    // One bring of the base, then one of the base and a top: nothing here.
    let heard = Hearing::default();
    let (base, more) = (bring(&["mem_base"]), bring(&["mem_base", "mem_top"]));
    heard.ordered(&base);
    heard.ordered(&more);
    let sent = [(base.clone(), None), (more.clone(), None)];
    assert_eq!(given_again(&heard, &sent), [base, more], "both, as sent");
}
