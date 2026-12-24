//! An ingress node is refused before any host is touched when an address it
//! answers at lies in none of the cluster's ranges, as the ingress itself
//! refuses to start then; and `up` says an ingress node joined only once it
//! listens where the cluster reaches it.

use std::process::Command;

use tempfile::TempDir;

use crate::render::render_all;
use crate::spec::ClusterSpec;
use crate::state::ClusterState;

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
/// what listens (and `sudo`, which runs what it is given): whether it ended 0.
fn listens(said: &str, host: &str, port: u16, program: Option<&str>) -> bool {
    let dir = TempDir::new().expect("a directory");
    crate::stubs::executable(
        &dir.path().join("ss"),
        &format!("#!/bin/sh\ncat <<'SAID'\n{said}SAID\n"),
    );
    crate::stubs::executable(
        &dir.path().join("sudo"),
        "#!/bin/sh\n[ \"$1\" = -n ] && shift\nexec \"$@\"\n",
    );
    Command::new("sh")
        .arg("-c")
        .arg(crate::up::listens_command(host, port, 2, program))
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

#[test]
#[cfg_attr(
    windows,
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
