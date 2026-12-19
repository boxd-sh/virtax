//! Two refusals made before any host is changed: a host's own address inside the machines' block, and a shared pool
//! volume with fewer pieces than the workers that share it.

use std::net::Ipv4Addr;

use crate::spec::{ClusterSpec, check_machines_block, named_nodes};
use virtax_control_api::cluster::{PoolAnswer, PoolVolumeSeen};

use crate::up::{not_yet_known, pool_room_asked, pool_room_judged};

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

/// Control's answer for one pool volume of `size` bytes, as Cluster/Pool gives it.
fn seen(volume: &str, size: u64) -> PoolAnswer {
    PoolAnswer {
        volumes: vec![PoolVolumeSeen {
            volume: volume.to_owned(),
            size,
            ..Default::default()
        }],
        reserve: 0,
    }
}

#[tokio::test]
async fn a_shared_pool_control_sees_with_fewer_pieces_than_workers_is_refused_and_one_with_enough_taken()
 {
    let spec = ClusterSpec::parse(&file("192.0.2.10", None)).expect("the file");
    assert_eq!(
        pool_room_asked(&spec, async { Some(Ok(seen("pool", 64 << 30))) }).await,
        [
            "pool volume 'pool' is 64.0 GiB and 2 workers share it (worker-1, worker-2): the cluster hands a pool out in pieces of 64 GiB, one to a worker at a time, so it serves 1 of them and the others' disks never become ready; give it more than 64 GiB, or have fewer workers share it"
        ]
    );
    assert!(
        pool_room_asked(&spec, async { Some(Ok(seen("pool", 100 << 30))) })
            .await
            .is_empty(),
        "two pieces, the last shorter"
    );
}

/// No running cluster to ask, control that cannot be asked, or a volume it does not see yet: nothing is refused,
/// and the volume is said as not judged.
#[tokio::test]
async fn a_pool_whose_size_cannot_be_known_yet_is_said_and_not_judged() {
    let spec = ClusterSpec::parse(&file("192.0.2.10", None)).expect("the file");
    assert!(
        pool_room_asked(&spec, async { None }).await.is_empty(),
        "a fresh cluster"
    );
    assert!(
        pool_room_asked(&spec, async {
            Some(Err(anyhow::anyhow!("Cluster/Pool RPC failed")))
        })
        .await
        .is_empty(),
        "control could not be asked"
    );
    assert!(
        pool_room_asked(&spec, async { Some(Ok(seen("another", 1 << 30))) })
            .await
            .is_empty(),
        "the cluster does not see this volume yet"
    );
    assert_eq!(
        not_yet_known("pool"),
        "pool volume 'pool': its size is known once the first worker has opened it, so whether it has a piece of 64 GiB for each worker that shares it is not judged before this run"
    );
}

/// A control node's API address and an ingress node's public addresses are on the host's card: inside the block,
/// they are refused as the others are.
#[test]
fn the_api_s_address_and_an_ingress_node_s_public_address_are_checked_too() {
    let api = file("192.0.2.10", None).replacen(
        "at = \"192.0.2.10\"\n",
        "at = \"192.0.2.10\"\napi_listen = \"10.64.9.9:7400\"\n",
        1,
    );
    let said = ClusterSpec::parse(&api)
        .expect_err("the API inside")
        .to_string();
    assert!(
        said.starts_with(
            "node 'ctl-0' has its API listen at 10.64.9.9, inside the machines' block"
        ),
        "{said}"
    );
    let ingress = format!(
        "{}\n[[ingress]]\nname = \"ingress-0\"\nssh = \"ubuntu@192.0.2.40\"\nat = \"192.0.2.40\"\naddresses = [\"10.64.7.7/32\"]\n",
        file("192.0.2.10", None)
    );
    let said = ClusterSpec::parse(&ingress)
        .expect_err("a public address inside")
        .to_string();
    assert!(
        said.starts_with(
            "node 'ingress-0' carries the public address 10.64.7.7, inside the machines' block"
        ),
        "{said}"
    );
}

#[test]
fn the_piece_is_the_cluster_s_own() {
    assert_eq!(virtax_cluster::apply::POOL_PIECE, 64 << 30);
}

/// A running cluster whose control could not be asked (no leader in time, no connection, a failed Cluster/Pool) is
/// told so, never that its size is known once a worker opens the volume; a first run, whose state holds no key, is
/// told that.
#[test]
fn a_running_cluster_whose_control_could_not_be_asked_is_said_so() {
    let spec = ClusterSpec::parse(&file("192.0.2.10", None)).expect("the file");
    let (said, refused) = pool_room_judged(
        &spec,
        Some(Err(anyhow::anyhow!("no leader answered within 5 s"))),
    );
    assert!(refused.is_empty());
    assert_eq!(
        said,
        [
            "control could not be asked (no leader answered within 5 s), so whether pool volume 'pool' has a piece for each worker that shares it is not judged before this run"
        ]
    );
    let (said, refused) = pool_room_judged(&spec, None);
    assert!(refused.is_empty());
    assert_eq!(said, [not_yet_known("pool")], "a first run");
}
