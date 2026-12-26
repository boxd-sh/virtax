use super::*;

fn machines() -> Block {
    Block::new(Ipv4Addr::new(10, 64, 0, 0), 10).expect("a block")
}

/// What `nft list ruleset` gives on a host with Docker, through iptables-nft,
/// with `extra` among the DOCKER-USER chain's rules.
fn docker(extra: &str) -> String {
    format!(
        "table ip filter {{
\tchain DOCKER {{
\t}}
\tchain DOCKER-USER {{
{extra}\t}}
\tchain FORWARD {{
\t\ttype filter hook forward priority filter; policy drop;
\t\tcounter packets 0 bytes 0 jump DOCKER-USER
\t\tcounter packets 0 bytes 0 jump DOCKER-FORWARD
\t}}
}}
table ip nat {{
\tchain POSTROUTING {{
\t\ttype nat hook postrouting priority srcnat; policy accept;
\t\tip saddr 172.17.0.0/16 oifname != \"docker0\" counter masquerade
\t}}
}}
table inet virtax-fabric {{
\tchain passed {{
\t\ttype filter hook forward priority filter - 10; policy accept;
\t}}
}}
"
    )
}

#[test]
fn a_forward_chain_that_drops_by_default_and_names_no_block_of_the_machines_drops_them() {
    assert_eq!(
        dropping(Some(&docker("")), None, machines()),
        Some(Dropping {
            chain: String::from("table ip filter, chain FORWARD"),
            into: "DOCKER-USER",
        })
    );
}

#[test]
fn a_rule_that_names_the_machines_block_or_a_wider_one_lets_them_through() {
    for named in [
        "\t\tip saddr 10.64.0.0/10 counter packets 0 bytes 0 accept\n",
        "\t\tip saddr 10.0.0.0/8 accept\n",
    ] {
        assert_eq!(
            dropping(Some(&docker(named)), None, machines()),
            None,
            "{named}"
        );
    }
    assert!(
        dropping(
            Some(&docker("\t\tip saddr 10.64.0.0/16 accept\n")),
            None,
            machines()
        )
        .is_some(),
        "a narrower block lets only part of them through"
    );
    assert!(
        dropping(
            Some(&docker("\t\tip saddr 172.17.0.0/16 accept\n")),
            None,
            machines()
        )
        .is_some(),
        "another block lets none of them"
    );
}

#[test]
fn a_forward_chain_that_accepts_by_default_and_the_workers_own_tables_drop_nothing() {
    let accepting = docker("").replace("policy drop", "policy accept");
    assert_eq!(dropping(Some(&accepting), None, machines()), None);
    let own = "table inet virtax-fabric {\n\tchain passed {\n\t\ttype filter hook forward priority filter - 10; policy drop;\n\t}\n}\n";
    assert_eq!(
        dropping(Some(own), None, machines()),
        None,
        "the worker's own tables are not the host's"
    );
    assert_eq!(
        dropping(None, None, machines()),
        None,
        "nothing read, nothing said"
    );
}

#[test]
fn iptables_legacy_rules_are_read_as_well() {
    let rules = "-P INPUT ACCEPT\n-P FORWARD DROP\n-P OUTPUT ACCEPT\n-N DOCKER-USER\n-A FORWARD -j DOCKER-USER\n";
    assert_eq!(
        dropping(Some(""), Some(rules), machines()),
        Some(Dropping {
            chain: String::from("iptables-legacy, chain FORWARD"),
            into: "DOCKER-USER",
        })
    );
    let let_through = format!("{rules}-A DOCKER-USER -s 10.64.0.0/10 -j ACCEPT\n");
    assert_eq!(dropping(None, Some(&let_through), machines()), None);
    let ufw = "-P FORWARD DROP\n-N ufw-before-forward\n-A FORWARD -j ufw-before-forward\n";
    assert_eq!(
        dropping(None, Some(ufw), machines()).map(|dropping| dropping.into),
        Some("FORWARD")
    );
}

#[test]
fn the_lines_let_the_machines_out_and_their_answers_in() {
    let dropping = dropping(Some(&docker("")), None, machines()).expect("drops");
    assert_eq!(
        lines(&dropping, machines()),
        "iptables -I DOCKER-USER -s 10.64.0.0/10 -j ACCEPT; iptables -I DOCKER-USER -d 10.64.0.0/10 -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT"
    );
}

#[test]
fn it_is_said_once_and_again_only_after_a_change() {
    let said = Said::new();
    assert!(
        !say(&said, None, machines()),
        "nothing to say of a host that drops nothing"
    );
    let drops = dropping(Some(&docker("")), None, machines());
    assert!(
        say(&said, drops.clone(), machines()),
        "said when first found"
    );
    assert!(
        !say(&said, drops.clone(), machines()),
        "not said again while it holds"
    );
    assert!(say(&said, None, machines()), "said once it no longer drops");
    assert!(!say(&said, None, machines()), "and not again");
    assert!(
        say(&said, drops, machines()),
        "said again once it drops again"
    );
}

#[test]
fn a_chain_is_judged_by_its_own_policy_not_one_after_it() {
    let ruleset = "table ip filter {
\tchain INPUT {
\t\ttype filter hook input priority filter; policy accept;
\t}
\tchain FORWARD {
\t\ttype filter hook forward priority filter; policy accept;
\t}
\tchain OUTPUT {
\t\ttype filter hook output priority filter; policy drop;
\t}
}
";
    assert_eq!(dropping(Some(ruleset), None, machines()), None);
    let dropping_one = ruleset.replace(
        "hook forward priority filter; policy accept",
        "hook forward priority filter; policy drop",
    );
    assert_eq!(
        dropping(Some(&dropping_one), None, machines()).map(|dropping| dropping.chain),
        Some(String::from("table ip filter, chain FORWARD"))
    );
}
