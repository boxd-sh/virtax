//! An ingress node is refused before any host is touched when an address it
//! answers at lies in none of the cluster's ranges, as the ingress itself
//! refuses to start then; and `up` says an ingress node joined only once it
//! listens where the cluster reaches it.

use std::process::Command;

use tempfile::TempDir;

use crate::render::render_all;
use crate::spec::ClusterSpec;
use crate::state::ClusterState;
use crate::up::Look;

fn rendered(ranges: &str, addresses: &str) -> anyhow::Result<()> {
    let text = format!(
        "{ranges}\n[[control]]\nname = \"ctl-0\"\nssh = \"c\"\nat = \"10.0.0.1\"\n\n[[ingress]]\nname = \"ingress-0\"\nssh = \"i\"\nat = \"10.0.0.3\"\naddresses = {addresses}\n"
    );
    let spec = ClusterSpec::parse(&text)?;
    let temp = TempDir::new().expect("a directory");
    let state = ClusterState::load_or_init(temp.path(), spec.cluster.issuers.is_empty())?;
    render_all(&spec, &state).map(drop)
}

const RANGES: &str = "[[cluster.ranges]]\nname = \"ports\"\nuse = \"ports\"\nblocks = [\"198.51.100.7/32\"]\nonly = [{ from = 30000, to = 32767 }]\n\n[[cluster.ranges]]\nname = \"hosts\"\nuse = \"hosts\"\nblocks = [\"203.0.113.0/28\", \"2001:db8::/64\"]\n";

#[test]
fn an_ingress_address_in_no_range_is_refused_naming_it_and_every_range() {
    let refused = rendered(RANGES, "[\"10.35.160.58\"]").expect_err("refused");
    assert_eq!(
        format!("{refused:#}"),
        "ingress 'ingress-0' answers at 10.35.160.58/32, which lies in none of the cluster's ranges (ports: 198.51.100.7/32; hosts: 203.0.113.0/28, 2001:db8::/64): each address of an ingress node is one the cluster gives out from a range, so it must lie within a block of one of [[cluster.ranges]], and the ingress refuses to start otherwise"
    );
    let none = rendered("", "[\"203.0.113.1\"]").expect_err("refused");
    assert!(
        format!("{none:#}").contains(
            "203.0.113.1/32, which lies in none of the cluster's ranges (the cluster has no [[cluster.ranges]])"
        ),
        "{none:#}"
    );
}

#[test]
fn an_ingress_address_within_a_range_s_block_is_taken_of_either_family() {
    for addresses in [
        "[\"203.0.113.10\"]",
        "[\"203.0.113.8/29\"]",
        "[\"198.51.100.7\", \"2001:db8::10\"]",
        "[\"2001:db8::/64\"]",
    ] {
        rendered(RANGES, addresses).unwrap_or_else(|error| panic!("{addresses}: {error:#}"));
    }
}

#[test]
fn a_block_wider_than_its_range_or_of_the_other_family_is_refused() {
    for (addresses, wanted) in [
        ("[\"203.0.113.0/27\"]", "203.0.113.0/27, which lies in none"),
        (
            "[\"2001:db8:1::1\"]",
            "2001:db8:1::1/128, which lies in none",
        ),
        (
            "[\"203.0.113.3/30\"]",
            "\"203.0.113.3/30\" is not an address block",
        ),
    ] {
        let refused = rendered(RANGES, addresses).expect_err(addresses);
        assert!(
            format!("{refused:#}").contains(wanted),
            "{addresses}: {refused:#}"
        );
    }
}

/// The host's look for a listener, run here against a stand-in `ss` that says
/// `host` of the host's own network and `inside` of the network namespace
/// vx-ingress (and `sudo`, which runs what it is given): whether it ended 0.
fn listens_in(host_said: &str, inside: &str, address: &str, port: u16, look: Look<'_>) -> bool {
    let dir = TempDir::new().expect("a directory");
    std::fs::write(dir.path().join("host"), host_said).expect("the host's sockets");
    std::fs::write(dir.path().join("inside"), inside).expect("the namespace's sockets");
    crate::stubs::executable(
        &dir.path().join("ss"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = -N ]; then\n    [ \"$2\" = vx-ingress ] || exit 1\n    exec cat {}\nfi\nexec cat {}\n",
            dir.path().join("inside").display(),
            dir.path().join("host").display()
        ),
    );
    crate::stubs::executable(
        &dir.path().join("sudo"),
        "#!/bin/sh\n[ \"$1\" = -n ] && shift\nexec \"$@\"\n",
    );
    Command::new("sh")
        .arg("-c")
        .arg(crate::up::listens_command(address, port, 2, look))
        .env(
            "PATH",
            format!(
                "{}:{}",
                dir.path().display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .status()
        .expect("sh runs")
        .success()
}

/// [`listens_in`] of a host with nothing in a namespace, for the program
/// `program` (any, when `None`) in the host's own network.
fn listens(said: &str, host: &str, port: u16, program: Option<&str>) -> bool {
    let look = match program {
        None => Look::Any,
        Some(name) => Look::Program {
            name,
            namespace: None,
        },
    };
    listens_in(said, "", host, port, look)
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
fn the_wait_ends_once_the_ingress_s_own_program_listens_at_its_address_and_not_before() {
    let replica = virtax_cluster::ports::REPLICA;
    let ingress = Some("virtax-ingress");
    let own =
        "LISTEN 0 128 10.35.160.58:7402 0.0.0.0:* users:((\"virtax-ingress\",pid=1270,fd=11))\n";
    assert!(listens(own, "10.35.160.58", replica, ingress));
    assert!(
        listens(own, "10.35.160.58", replica, None),
        "a worker's wait asks for no program"
    );
    let another = "LISTEN 0 5 10.35.160.58:7402 0.0.0.0:* users:((\"python3\",pid=812,fd=3))\n";
    assert!(
        !listens(another, "10.35.160.58", replica, ingress),
        "another program on the port is not the ingress"
    );
    let every = "LISTEN 0 128 0.0.0.0:7402 0.0.0.0:* users:((\"virtax-ingress\",pid=1270,fd=11))\n";
    assert!(listens(every, "10.35.160.58", replica, ingress));
    let elsewhere = "LISTEN 0 1024 10.35.160.58:443 0.0.0.0:* users:((\"virtax-ingress\",pid=1270,fd=9))\nLISTEN 0 128 10.35.160.59:7402 0.0.0.0:* users:((\"virtax-ingress\",pid=1270,fd=11))\n";
    assert!(!listens(elsewhere, "10.35.160.58", replica, ingress));
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
fn on_a_single_node_the_ingress_is_looked_for_in_its_own_network_namespace() {
    let replica = virtax_cluster::ports::REPLICA;
    let inside =
        "LISTEN 0 128 10.255.255.250:7402 0.0.0.0:* users:((\"virtax-ingress\",pid=1270,fd=11))\n";
    let single = Look::Program {
        name: "virtax-ingress",
        namespace: Some(crate::one_host::INGRESS_NAMESPACE),
    };
    assert!(listens_in("", inside, "10.255.255.250", replica, single));
    assert!(
        !listens_in(
            "",
            inside,
            "10.255.255.250",
            replica,
            Look::Program {
                name: "virtax-ingress",
                namespace: None,
            }
        ),
        "the host's own network shows nothing of the namespace's"
    );
    assert!(
        !listens_in(inside, "", "10.255.255.250", replica, single),
        "a single node's ingress is looked for in its namespace alone"
    );
    let script = crate::up::listens_command("10.255.255.250", replica, 240, single);
    assert!(
        script.ends_with(" _ '10.255.255.250' 7402 240 'virtax-ingress' 'vx-ingress'"),
        "{script}"
    );
}

#[test]
fn the_namespace_looked_in_is_the_one_install_node_sh_runs_the_ingress_in() {
    assert!(include_str!("../node/install-node.sh").contains(&format!(
        "NetworkNamespacePath=/run/netns/{}",
        crate::one_host::INGRESS_NAMESPACE
    )));
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
fn a_dot_of_the_address_is_a_dot() {
    let said = "LISTEN 0 128 10a35b160c58:7402 0.0.0.0:* users:((\"virtax-ingress\",pid=1,fd=3))\n";
    assert!(!listens(
        said,
        "10.35.160.58",
        virtax_cluster::ports::REPLICA,
        Some("virtax-ingress")
    ));
}
