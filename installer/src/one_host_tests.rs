use std::net::Ipv4Addr;

use tempfile::TempDir;
use virtax_cluster::Configuration;

use crate::one_host::{OneHost, Prefix, all_on_one, host_address, pick, place, seen};
use crate::render::render_all;
use crate::spec::ClusterSpec;
use crate::state::ClusterState;

const SINGLE_NODE: &str = include_str!("../single-node.example.toml");

/// What a host with a cluster's worker on it said: `ip -o -4 addr show`, `---`, `ip -4 route show table all`.
const A_HOST: &str = "1: lo    inet 127.0.0.1/8 scope host lo\\       valid_lft forever preferred_lft forever
2: ens3    inet 192.168.100.10/24 brd 192.168.100.255 scope global ens3\\       valid_lft forever preferred_lft forever
4: virtax-net0    inet 10.64.0.1/32 scope global virtax-net0\\       valid_lft forever preferred_lft forever
---
default via 192.168.100.1 dev ens3 proto static
10.64.0.2 dev virtax-net0 proto 157 scope link src 192.168.100.10
192.168.100.0/24 dev ens3 proto kernel scope link src 192.168.100.10
local 10.64.0.1 dev virtax-net0 table local proto kernel scope host src 10.64.0.1
local 127.0.0.0/8 dev lo table local proto kernel scope host src 127.0.0.1
local 127.0.0.1 dev lo table local proto kernel scope host src 127.0.0.1
broadcast 127.255.255.255 dev lo table local proto kernel scope link src 127.0.0.1
local 192.168.100.10 dev ens3 table local proto kernel scope host src 192.168.100.10
broadcast 192.168.100.255 dev ens3 table local proto kernel scope link src 192.168.100.10
";

fn machines() -> Vec<(Prefix, String)> {
    vec![(
        Prefix::parse("10.64.0.0/10").expect("a block"),
        "the machines' addresses".to_owned(),
    )]
}

fn range(text: &str) -> Prefix {
    Prefix::parse(text).expect("a range")
}

#[test]
fn a_host_s_addresses_and_routes_are_read_and_its_default_route_left_out() {
    let seen = seen(A_HOST);
    assert_eq!(
        seen.addresses,
        [
            (range("127.0.0.1/8"), "lo".to_owned()),
            (range("192.168.100.10/24"), "ens3".to_owned()),
            (range("10.64.0.1/32"), "virtax-net0".to_owned()),
        ]
    );
    assert_eq!(seen.routes.len(), 8, "{:?}", seen.routes);
    assert!(
        seen.routes
            .contains(&(range("10.64.0.2/32"), "virtax-net0".to_owned()))
    );
    assert!(
        seen.routes
            .iter()
            .all(|(to, _)| !to.meets(range("8.8.8.8/32"))),
        "no default route"
    );
    assert_eq!(pick(&seen, &machines()), Ok(range("10.255.255.248/29")));
}

#[test]
fn the_first_range_that_meets_nothing_of_the_host_is_picked() {
    let host = |more_addresses: &str, more_routes: &str| {
        seen(&format!(
            "2: ens3    inet 192.0.2.10/24 scope global ens3\n{more_addresses}---\n192.0.2.0/24 dev ens3 proto kernel\n{more_routes}"
        ))
    };
    assert_eq!(
        pick(
            &host("3: wg0    inet 10.255.255.250/32 scope global wg0\n", ""),
            &machines()
        ),
        Ok(range("172.31.255.248/29")),
        "an address of the host in the first"
    );
    assert_eq!(
        pick(
            &host("", "10.0.0.0/8 via 192.0.2.1 dev ens3\n"),
            &machines()
        ),
        Ok(range("172.31.255.248/29")),
        "a route of the host over the first"
    );
    assert_eq!(
        pick(
            &host("", ""),
            &[(range("10.0.0.0/8"), "the machines' addresses".to_owned())]
        ),
        Ok(range("172.31.255.248/29")),
        "the machines' addresses over the first"
    );
    assert_eq!(
        pick(
            &host(
                "",
                "10.0.0.0/8 via 192.0.2.1 dev ens3\n172.16.0.0/12 dev docker0\nunreachable 192.168.0.0/16\n"
            ),
            &machines()
        ),
        Err(vec![
            "10.255.255.248/29 meets the host's route to 10.0.0.0/8 on ens3".to_owned(),
            "172.31.255.248/29 meets the host's route to 172.16.0.0/12 on docker0".to_owned(),
            "192.168.255.248/29 meets the host's route to 192.168.0.0/16".to_owned(),
        ]),
        "none free: each named with what it meets"
    );
}

#[test]
fn the_range_the_host_already_carries_for_its_nodes_is_kept() {
    let host = seen(
        "2: ens3    inet 192.0.2.10/24 scope global ens3\n7: vx-ing    inet 172.31.255.249/29 scope global vx-ing\n8: vx-ing    inet 172.31.255.251/29 scope global vx-ing\n---\n172.31.255.248/29 dev vx-ing proto kernel\n",
    );
    assert_eq!(pick(&host, &machines()), Ok(range("172.31.255.248/29")));
}

#[test]
fn nodes_are_on_one_host_when_their_hosts_say_one_host() {
    assert!(all_on_one(&[
        "machine abc 1",
        "machine abc 1",
        "machine abc 1"
    ]));
    assert!(!all_on_one(&[
        "machine abc 1",
        "machine abd 1",
        "machine abc 1"
    ]));
    assert!(
        !all_on_one(&["machine abc 1", "machine abc 2"]),
        "one machine id, two boots: two hosts cloned alike"
    );
    assert!(
        !all_on_one(&["machine abc 1"]),
        "one node is no single node of three"
    );
    assert!(
        !all_on_one(&["node c", "node c"]),
        "a host that says nothing of itself is a host of its own"
    );
}

#[test]
fn a_single_node_s_nodes_take_their_own_addresses_and_the_api_stays_on_the_host_s() {
    let mut spec = ClusterSpec::parse(SINGLE_NODE).expect("the single-node starter");
    let host = host_address(&spec).expect("one address");
    assert_eq!(host, Ipv4Addr::new(192, 0, 2, 10));
    let one = OneHost {
        host,
        range: range("10.255.255.248/29"),
    };
    place(&mut spec, one).expect("placed");
    spec.validate().expect("still a cluster");
    assert_eq!(spec.worker[0].at, Ipv4Addr::new(10, 255, 255, 249));
    assert_eq!(spec.ingress[0].at, "10.255.255.250");
    assert_eq!(spec.control[0].at, "10.255.255.251");
    assert_eq!(
        spec.ingress[0].addresses,
        ["192.0.2.10"],
        "the outside address is the host's"
    );
    let temp = TempDir::new().expect("a directory");
    let state = ClusterState::load_or_init(temp.path(), true).expect("a state");
    let rendered = render_all(&spec, &state).expect("rendered and read back");
    let control: Configuration =
        toml::from_str(&rendered.controls[0].control_toml).expect("control reads it");
    assert_eq!(control.own.at.as_str(), "10.255.255.251");
    assert_eq!(control.own.listen.to_string(), "10.255.255.251");
    assert_eq!(
        control.own.api_listen.map(|at| at.to_string()).as_deref(),
        Some("192.0.2.10:7400"),
        "vx and the SDKs reach the API at the host's own address"
    );
    assert_eq!(
        control
            .common
            .controls
            .iter()
            .map(|control| control.at.as_str())
            .collect::<Vec<_>>(),
        ["10.255.255.251"]
    );
    let worker: Configuration =
        toml::from_str(&rendered.workers[0].worker_toml).expect("the worker reads it");
    assert_eq!(worker.own.at.as_str(), "10.255.255.249");
    let ingress: Configuration =
        toml::from_str(&rendered.ingress[0].ingress_toml).expect("the ingress reads it");
    assert_eq!(ingress.own.at.as_str(), "10.255.255.250");
}

#[test]
fn an_api_listen_the_file_says_is_kept_on_a_single_node() {
    let with = SINGLE_NODE.replacen(
        "name = \"ctl-0\"\n",
        "name = \"ctl-0\"\napi_listen = \"192.0.2.10:8400\"\n",
        1,
    );
    let mut spec = ClusterSpec::parse(&with).expect("valid");
    place(
        &mut spec,
        OneHost {
            host: Ipv4Addr::new(192, 0, 2, 10),
            range: range("10.255.255.248/29"),
        },
    )
    .expect("placed");
    assert_eq!(
        spec.control[0]
            .api_listen
            .map(|at| at.to_string())
            .as_deref(),
        Some("192.0.2.10:8400")
    );
}

#[test]
fn nodes_on_one_host_that_say_different_addresses_are_refused_by_name() {
    let with = SINGLE_NODE.replacen(
        "name = \"worker-0\"\n",
        "name = \"worker-0\"\nat = \"192.0.2.11\"\n",
        1,
    );
    let spec = ClusterSpec::parse(&with).expect("the file alone is valid");
    let refused = format!("{:#}", host_address(&spec).expect_err("refused"));
    assert!(
        refused.starts_with(
            "the nodes of this file are all on one host but do not say one address: 'ctl-0' says 192.0.2.10 and 'worker-0' says 192.0.2.11"
        ),
        "{refused}"
    );
}

#[test]
fn a_single_node_s_network_is_given_its_card_addresses_and_spans_and_its_nodes_their_flags() {
    let mut spec = ClusterSpec::parse(&SINGLE_NODE.replace(
        "only = [{ from = 30000, to = 32767 }]",
        "only = [{ from = 30000, to = 32767 }, { from = 25565, to = 25565 }]",
    ))
    .expect("the single-node starter");
    place(
        &mut spec,
        OneHost {
            host: Ipv4Addr::new(192, 0, 2, 10),
            range: range("10.255.255.248/29"),
        },
    )
    .expect("placed");
    let single = spec.single_node.as_ref().expect("a single node");
    assert_eq!(
        single.env(),
        "VIRTAX_SINGLE_NODE_ARGS=\"--card eth0 --address 192.0.2.10 --worker-at 10.255.255.249 --ingress-at 10.255.255.250 --control-at 10.255.255.251 --prefix 29 --public-ports 30000-32767 --public-ports 25565-25565\"\n"
    );
    let temp = TempDir::new().expect("a directory");
    let state = ClusterState::load_or_init(temp.path(), true).expect("a state");
    let rendered = render_all(&spec, &state).expect("rendered");
    assert_eq!(
        rendered.workers[0].worker_env,
        "VIRTAX_WORKER_ARGS=\"--outside eth0 --public-ports 30000-32767 --public-ports 25565-25565 --single-node-pins /sys/fs/bpf/virtax-single-node\"\n"
    );
    assert_eq!(
        rendered.ingress[0].ingress_env,
        "VIRTAX_INGRESS_ARGS=\"--edge vx-ing0 --pins /sys/fs/bpf/virtax-ingress --single-node-pins /sys/fs/bpf/virtax-single-node\"\n"
    );
}

#[test]
fn a_single_node_without_the_worker_s_card_is_refused() {
    let mut spec =
        ClusterSpec::parse(&SINGLE_NODE.replace("outside = \"eth0\"\n", "")).expect("valid alone");
    let refused = format!(
        "{:#}",
        place(
            &mut spec,
            OneHost {
                host: Ipv4Addr::new(192, 0, 2, 10),
                range: range("10.255.255.248/29"),
            },
        )
        .expect_err("refused")
    );
    assert!(
        refused.starts_with("a single node needs the worker's outside"),
        "{refused}"
    );
}

#[test]
fn spans_that_cover_the_host_s_whole_local_port_range_leave_it_no_port_of_its_own() {
    use crate::one_host::{leaves_local_ports, local_port_range, spans};
    assert_eq!(local_port_range("32768\t60999\n"), Some((32768, 60999)));
    assert_eq!(local_port_range("60999 32768"), None);
    assert!(leaves_local_ports((32768, 60999), &[(30000, 32767)]));
    assert!(leaves_local_ports((32768, 60999), &[(10000, 60998)]));
    assert!(!leaves_local_ports((32768, 60999), &[(10000, 65535)]));
    assert!(!leaves_local_ports((32768, 60999), &[(1, 65535)]));
    let spec = ClusterSpec::parse(SINGLE_NODE).expect("the starter");
    assert_eq!(spans(&spec, Ipv4Addr::new(192, 0, 2, 10)), [(30000, 32767)]);
    assert_eq!(spans(&spec, Ipv4Addr::new(192, 0, 2, 11)), []);
    let whole = SINGLE_NODE.replace("only = [{ from = 30000, to = 32767 }]\n", "");
    let spec = ClusterSpec::parse(&whole).expect("a range with no only");
    assert_eq!(spans(&spec, Ipv4Addr::new(192, 0, 2, 10)), [(1, 65535)]);
}

#[test]
fn a_range_is_not_picked_where_it_meets_a_range_of_the_cluster() {
    use crate::one_host::cluster_blocks;
    let spec = ClusterSpec::parse(&SINGLE_NODE.replace(
        "blocks = [\"192.0.2.10/32\"]\nonly",
        "blocks = [\"10.255.255.250/32\"]\nonly",
    ))
    .expect("valid");
    let empty = seen("");
    assert_eq!(
        pick(&empty, &cluster_blocks(&spec).expect("blocks")),
        Ok(range("172.31.255.248/29"))
    );
}
