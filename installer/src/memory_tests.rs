//! A host is refused before anything is changed when it has less memory than
//! its nodes run in, 2 GiB where a worker is among them and 512 MiB for a
//! control or an ingress node, and said to be below what is recommended under
//! 4 GiB and 1 GiB (installer:enoughMemory). The kernel's count of a host's
//! memory is 7/8 of its size or more.

use std::collections::BTreeMap;

use crate::spec::ClusterSpec;
use crate::up::memory_by_host;

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

fn spec() -> ClusterSpec {
    ClusterSpec::parse(
        r#"
[[cluster.ranges]]
name = "hosts"
use = "hosts"
blocks = ["203.0.113.0/24"]

[[control]]
name = "ctl-0"
ssh = "c"
at = "10.0.0.1"

[[worker]]
name = "worker-0"
ssh = "w"
at = "10.0.0.2"
outside = "eth0"

[worker.storage.pools.local]
file = "/var/lib/virtax/pool.img"
size = "64GiB"

[[ingress]]
name = "ingress-0"
ssh = "i"
at = "10.0.0.3"
addresses = ["203.0.113.10"]
"#,
    )
    .expect("a cluster file")
}

/// The judgement of hosts as `placed` puts the nodes on them, each host with
/// the memory given: what is refused and what is said.
fn judged(placed: &[(&str, &[&str], Option<u64>)]) -> (Vec<String>, Vec<String>) {
    let (mut hosts, mut memory) = (BTreeMap::new(), BTreeMap::new());
    for (host, nodes, said) in placed {
        for node in *nodes {
            hosts.insert((*node).to_owned(), format!("machine {host}"));
            if let Some(said) = said {
                memory.insert((*node).to_owned(), *said);
            }
        }
    }
    memory_by_host(&spec(), &hosts, &memory)
}

const ALL: &[&str] = &["ctl-0", "worker-0", "ingress-0"];

#[test]
fn the_single_node_of_the_report_is_refused_with_what_it_has_and_needs() {
    let (refused, below) = judged(&[("one", ALL, Some(954 * MIB))]);
    assert_eq!(
        refused,
        [
            "nodes 'ctl-0', 'worker-0' and 'ingress-0' are on a host with 954 MiB of memory, and a host where a worker is needs 2 GiB at the least: give the host more memory, or put them on a host that has it"
        ]
    );
    assert!(below.is_empty());
}

#[test]
fn a_host_of_two_gib_as_the_kernel_counts_it_is_taken_and_said_to_leave_little_for_machines() {
    let (refused, below) = judged(&[("one", ALL, Some(1946 * MIB))]);
    assert!(refused.is_empty(), "{refused:?}");
    assert_eq!(
        below,
        [
            "nodes 'ctl-0', 'worker-0' and 'ingress-0' are on a host with 1.9 GiB of memory, below the 4 GiB recommended for a host where a worker is: about 922 MiB is left for machines once the system and the node's own programs have theirs"
        ]
    );
}

#[test]
fn a_control_or_an_ingress_host_has_floors_of_its_own_and_is_never_told_of_machines() {
    let (refused, below) = judged(&[
        ("c", &["ctl-0"], Some(400 * MIB)),
        ("w", &["worker-0"], Some(16 * GIB)),
        ("i", &["ingress-0"], Some(800 * MIB)),
    ]);
    assert_eq!(
        refused,
        [
            "node 'ctl-0' is on a host with 400 MiB of memory, and a host of a control or an ingress node needs 512 MiB at the least: give the host more memory, or put it on a host that has it"
        ]
    );
    assert_eq!(
        below,
        [
            "node 'ingress-0' is on a host with 800 MiB of memory, below the 1 GiB recommended for a host of a control or an ingress node"
        ]
    );
}

#[test]
fn hosts_with_room_are_taken_without_a_word_and_one_that_says_nothing_is_not_judged() {
    let (refused, below) = judged(&[
        ("c", &["ctl-0", "ingress-0"], Some(GIB)),
        ("w", &["worker-0"], Some(4 * GIB)),
    ]);
    assert!(
        refused.is_empty() && below.is_empty(),
        "{refused:?} {below:?}"
    );
    let (refused, below) = judged(&[("one", ALL, None)]);
    assert!(refused.is_empty() && below.is_empty());
}

#[test]
fn seven_eighths_of_a_size_as_the_kernel_counts_it_is_that_size() {
    let worker = |said| judged(&[("w", &["worker-0"], Some(said))]);
    assert!(worker(1792 * MIB).0.is_empty(), "7/8 of 2 GiB is 2 GiB");
    assert_eq!(worker(1791 * MIB).0.len(), 1, "less is not");
    assert!(worker(3584 * MIB).1.is_empty(), "7/8 of 4 GiB is 4 GiB");
    assert_eq!(worker(3583 * MIB).1.len(), 1);
}
