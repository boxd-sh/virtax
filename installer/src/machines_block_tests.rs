//! Two refusals made before any host is changed: a host's own address inside the machines' block, and a shared pool
//! volume with fewer pieces than the workers that share it.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;

use crate::spec::{ClusterSpec, check_machines_block, named_nodes};
use crate::up::{namespace_sizes_said, pool_room};

fn worker(name: &str, at: &str) -> String {
    format!(
        r#"
[[worker]]
name = "{name}"
ssh = "ubuntu@{at}"
at = "{at}"

[worker.storage.target]
paths = ["192.0.2.30:4420"]
subsystem = "nqn.2026-12.example:pool"
host_nqn = "nqn.2014-08.example:{name}"
host_id = "00000000-0000-4000-8000-0000000000{}"

[worker.storage.pools.pool]
nguid = "00000000-0000-4000-8000-0000000000AA"
"#,
        name[name.len() - 1..].repeat(2)
    )
}

fn file(control_at: &str, addresses: Option<&str>) -> String {
    format!(
        "{}\n[[control]]\nname = \"ctl-0\"\nssh = \"ubuntu@{control_at}\"\nat = \"{control_at}\"\n{}{}",
        addresses.map_or(String::new(), |block| format!(
            "[cluster]\naddresses = \"{block}\"\n"
        )),
        worker("worker-1", "192.0.2.21"),
        worker("worker-2", "192.0.2.22")
    )
}

#[test]
fn a_host_inside_the_default_machines_block_is_refused_from_the_file_alone() {
    let said = ClusterSpec::parse(&file("10.64.0.5", None))
        .expect_err("inside 10.64.0.0/10")
        .to_string();
    assert_eq!(
        said,
        "node 'ctl-0' is at 10.64.0.5; node 'ctl-0' is reached at 10.64.0.5, inside the machines' block 10.64.0.0/10 (the cluster's default, as the file says no [cluster] addresses): a host inside the block its machines take their addresses from is one they cannot reach. Give the cluster a block that holds no host's address ([cluster] addresses = \"…\")"
    );
    assert!(
        ClusterSpec::parse(&file("192.0.2.10", None)).is_ok(),
        "outside the block"
    );
}

#[test]
fn a_host_inside_the_file_s_own_block_is_refused_and_another_block_takes_it() {
    let said = ClusterSpec::parse(&file("192.0.2.10", Some("192.0.2.0/24")))
        .expect_err("inside")
        .to_string();
    assert!(
        said.contains("node 'worker-1' is at 192.0.2.21")
            && said.contains("(the file's [cluster] addresses)"),
        "{said}"
    );
    assert!(
        ClusterSpec::parse(&file("10.64.0.5", Some("10.200.0.0/16"))).is_ok(),
        "the file's block holds no host"
    );
}

#[test]
fn a_node_at_a_name_is_checked_as_the_run_resolves_it() {
    let spec = ClusterSpec::parse(&file("192.0.2.10", None).replacen(
        "at = \"192.0.2.10\"",
        "at = \"ctl.home\"\nlisten = \"192.0.2.10\"",
        1,
    ))
    .expect("a name passes the file alone");
    assert_eq!(
        named_nodes(&spec),
        [("ctl-0".to_owned(), "ctl.home".to_owned())]
    );
    let inside = [(
        "ctl-0".to_owned(),
        "ctl.home".to_owned(),
        Ipv4Addr::new(10, 64, 3, 2),
    )];
    let said = check_machines_block(&spec, &inside)
        .expect_err("resolved inside")
        .to_string();
    assert!(said.starts_with("node 'ctl-0' is at ctl.home, which is 10.64.3.2, inside the machines' block 10.64.0.0/10"), "{said}");
    let outside = [(
        "ctl-0".to_owned(),
        "ctl.home".to_owned(),
        Ipv4Addr::new(192, 0, 2, 10),
    )];
    assert!(check_machines_block(&spec, &outside).is_ok());
}

#[test]
fn a_shared_namespace_with_fewer_pieces_than_workers_is_refused_and_one_with_enough_taken() {
    let spec = ClusterSpec::parse(&file("192.0.2.10", None)).expect("the file");
    let sizes =
        |bytes: u64| BTreeMap::from([("000000000000400080000000000000aa".to_owned(), bytes)]);
    assert_eq!(
        pool_room(&spec, &sizes(64 << 30)),
        [
            "pool volume 'pool' is 64.0 GiB and 2 workers share it (worker-1, worker-2): the cluster hands a pool out in pieces of 64 GiB, one to a worker at a time, so it serves 1 of them and the others' disks never become ready; it needs more than 64 GiB"
        ]
    );
    assert!(
        pool_room(&spec, &sizes(100 << 30)).is_empty(),
        "two pieces, the last shorter"
    );
    assert!(
        pool_room(&spec, &BTreeMap::new()).is_empty(),
        "a size no worker says yet is not judged"
    );
}

#[test]
fn a_worker_s_namespaces_are_read_by_id_and_size() {
    let said =
        "nguid 000000000000400080000000000000aa 68719476736\nnguid 0123 512\nsomething else\n";
    assert_eq!(
        namespace_sizes_said(said),
        BTreeMap::from([
            (
                "000000000000400080000000000000aa".to_owned(),
                68_719_476_736
            ),
            ("0123".to_owned(), 512),
        ])
    );
    assert_eq!(
        virtax_cluster::apply::POOL_PIECE,
        64 << 30,
        "the cluster's own piece"
    );
}
