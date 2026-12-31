//! A single node stays one: a file that gives it more hosts is refused before any host is changed, by the run from
//! its hosts and by the dry run from its state; and a former single node's network is taken off a host with its unit
//! stopped before the file its stop reads is removed.

use tempfile::TempDir;

use crate::spec::ClusterSpec;
use crate::state::ClusterState;
use crate::up::{asking, single_node_stays, single_node_taken_off, stale_single_node_mark};

const TWO_HOSTS: &str = r#"
[[control]]
name = "ctl-0"
ssh = "ubuntu@192.0.2.10"
at = "192.0.2.11"

[[worker]]
name = "worker-0"
ssh = "ubuntu@192.0.2.10"
at = "192.0.2.12"

[[worker]]
name = "worker-1"
ssh = "ubuntu@192.0.2.20"
at = "192.0.2.20"

[worker.storage.target]
paths = ["192.0.2.30:4420"]
subsystem = "nqn.2026-12.example:pool"
host_nqn = "nqn.2014-08.example:worker-1"
host_id = "00000000-0000-4000-8000-000000000020"

[worker.storage.pools.pool]
nguid = "00000000-0000-4000-8000-0000000000aa"
"#;

fn spec() -> ClusterSpec {
    let file = TWO_HOSTS.replacen(
        "at = \"192.0.2.12\"\n",
        "at = \"192.0.2.12\"\n\n[worker.storage.target]\npaths = [\"192.0.2.30:4420\"]\nsubsystem = \"nqn.2026-12.example:pool\"\nhost_nqn = \"nqn.2014-08.example:worker-0\"\nhost_id = \"00000000-0000-4000-8000-000000000012\"\n\n[worker.storage.pools.pool]\nnguid = \"00000000-0000-4000-8000-0000000000aa\"\n",
        1,
    );
    ClusterSpec::parse(&file).expect("a file of two hosts")
}

#[test]
fn a_single_node_given_more_hosts_is_refused_naming_what_to_do() {
    let spec = spec();
    assert_eq!(
        single_node_stays(&spec, &["ctl-0".to_owned(), "worker-0".to_owned()], false),
        [
            "this cluster is a single node (its nodes ctl-0, worker-0 run as one), and this file gives it more hosts (ubuntu@192.0.2.10, ubuntu@192.0.2.20): a single node takes no more hosts, and nothing of it is stopped, moved or taken off by this run. A cluster of several hosts is installed fresh, with a state directory of its own, once the single node is taken off its host"
        ]
    );
    let dry = single_node_stays(&spec, &[], true);
    assert!(dry[0].starts_with("this cluster is a single node (the state says it was installed as one; the run decides it from the hosts), and this file gives it more hosts"), "{}", dry[0]);
    assert!(
        single_node_stays(&spec, &[], false).is_empty(),
        "a cluster that was never a single node grows"
    );
}

#[test]
fn the_state_says_a_single_node_once_a_run_installed_one_and_a_state_before_says_nothing() {
    let dir = TempDir::new().expect("a directory");
    let state = ClusterState::load_or_init(&dir.path().join("state"), true).expect("a state");
    assert!(!state.was_single_node());
    state.mark_single_node().expect("marked");
    state
        .mark_single_node()
        .expect("marked again, nothing changed");
    assert!(state.was_single_node());
    let again = ClusterState::load_or_init(&dir.path().join("state"), true)
        .expect("the state loads with the mark");
    assert!(again.was_single_node());
}

#[test]
fn every_host_is_asked_whether_it_holds_a_single_node_s_network() {
    let asked = asking(&spec()).expect("asked");
    for (name, asked) in asked {
        assert!(
            asked
                .script
                .contains("[ ! -e /etc/virtax/single-node.env ] || echo 'single-node here'"),
            "{name}: {}",
            asked.script
        );
    }
}

/// The stop of the single node's unit reads its file: the unit is stopped before the file is removed.
#[test]
fn a_former_single_node_s_unit_is_stopped_before_its_file_is_removed() {
    let said = single_node_taken_off();
    let stop = said
        .find("systemctl disable --now virtax-single-node.service")
        .expect("the unit is stopped");
    let remove = said
        .find("rm -fv -- /etc/virtax/single-node.env")
        .expect("the file is removed");
    assert!(stop < remove, "{said}");
    let dns = said
        .find("rm -f -- /etc/virtax/single-node-dns.env")
        .expect("the file of DNS is removed too");
    assert!(stop < dns, "{said}");
}

/// The mark is stale only where the run finds nothing of a single node: no host runs this state's keys and none holds
/// its network. Then it is taken off and the run goes on; otherwise it holds, and the run refuses.
#[test]
fn a_single_node_mark_no_host_bears_out_is_stale_and_taken_off() {
    let none: [String; 0] = [];
    let ctl = ["ctl-0".to_owned()];
    assert!(
        stale_single_node_mark(true, &none, &none),
        "an install that never finished, or one taken off by hand"
    );
    assert!(
        !stale_single_node_mark(true, &ctl, &none),
        "a host runs the cluster's keys"
    );
    assert!(
        !stale_single_node_mark(true, &none, &ctl),
        "a host holds its network"
    );
    assert!(!stale_single_node_mark(false, &none, &none), "no mark");
    assert!(
        single_node_stays(&spec(), &none, false).is_empty(),
        "the run goes on once the mark is off"
    );

    let dir = TempDir::new().expect("a directory");
    let state = ClusterState::load_or_init(&dir.path().join("state"), true).expect("a state");
    state.mark_single_node().expect("marked");
    state.unmark_single_node().expect("taken off");
    assert!(!state.was_single_node());
    state
        .unmark_single_node()
        .expect("taken off again, nothing there");
}
