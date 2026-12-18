use std::net::Ipv4Addr;
use std::process::Command;

use tempfile::TempDir;

use crate::one_host::{ingress_own_ports, listening, taken_own_ports};
use crate::spec::{ClusterSpec, kept_for_examples};
use crate::stubs::executable;
use crate::up::outside_check;

const SINGLE_NODE: &str = include_str!("../single-node.example.toml");

/// Runs the worker's check of its card to the outside on a host whose cards are `cards`, its default route by
/// `leaves` (none when empty): what it said on stderr, and whether it passed.
fn outside(card: &str, cards: &[&str], leaves: &str) -> (bool, String) {
    outside_named(card, cards, leaves, &[])
}

/// As [`outside`], on a host whose cards also go by other names: each (other name, the card's own).
fn outside_named(
    card: &str,
    cards: &[&str],
    leaves: &str,
    altnames: &[(&str, &str)],
) -> (bool, String) {
    let dir = TempDir::new().expect("a directory");
    let net = dir.path().join("net");
    std::fs::create_dir_all(&net).expect("net");
    for card in cards {
        std::fs::create_dir_all(net.join(card)).expect("a card");
    }
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).expect("bin");
    let route = match leaves.is_empty() {
        true => String::new(),
        false => format!("default via 192.0.2.1 dev {leaves} proto dhcp src 192.0.2.10 metric 100"),
    };
    let links: String = altnames
        .iter()
        .map(|(other, own)| {
            format!(
                "[ \"$5\" = {other} ] && {{ echo '2: {own}: <BROADCAST,MULTICAST,UP,LOWER_UP> mtu 1500 qdisc fq_codel state UP mode DEFAULT group default qlen 1000\\    link/ether 52:54:00:12:34:56 brd ff:ff:ff:ff:ff:ff\\    altname {other}'; exit 0; }}\n"
            )
        })
        .collect();
    executable(
        &bin.join("ip"),
        &format!("#!/bin/sh\nif [ \"$1\" = -o ]; then\n{links}exit 1\nfi\necho '{route}'\n"),
    );
    let output = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "set -eu\nexport PATH={}:$PATH sysnet={}\n{}",
            bin.display(),
            net.display(),
            outside_check("worker-0", card)
        ))
        .output()
        .expect("sh runs");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    )
}

#[test]
fn a_worker_s_card_to_the_outside_that_the_host_does_not_have_is_refused_with_the_ones_it_has() {
    let cards = [
        "lo",
        "enp3s0",
        "wlp2s0",
        "virtax-net0",
        "virtax-net-tun",
        "vx-ing",
    ];
    assert_eq!(outside("enp3s0", &cards, "enp3s0"), (true, String::new()));
    assert_eq!(
        outside("eth0", &cards, "enp3s0"),
        (
            false,
            "worker 'worker-0' says outside = \"eth0\", and the host has no such card: it has enp3s0, wlp2s0; its own traffic leaves by enp3s0".to_owned()
        )
    );
    assert_eq!(
        outside_named("enp0s3", &cards, "enp3s0", &[("enp0s3", "enp3s0")]),
        (
            false,
            "worker 'worker-0' says outside = \"enp0s3\", another name of the card enp3s0: write enp3s0, the name the worker's rules match the card by".to_owned()
        )
    );
    assert_eq!(
        outside("eth0", &["lo", "enp3s0"], ""),
        (
            false,
            "worker 'worker-0' says outside = \"eth0\", and the host has no such card: it has enp3s0; its own traffic leaves by no card (it has no default route)".to_owned()
        )
    );
}

#[test]
fn names_kept_for_examples_are_told_from_names_of_one_s_own() {
    for (name, kept) in [
        ("api.example.com", Some("example.com")),
        ("EXAMPLE.ORG.", Some("example.org")),
        ("console.example.net", Some("example.net")),
        ("ns1.lab.example", Some(".example")),
        ("api.cluster.test", Some(".test")),
        ("x.invalid", Some(".invalid")),
        ("api.virtax-example.com", None),
        ("example.com.au", None),
        ("api.cluster.internal", None),
    ] {
        assert_eq!(kept_for_examples(name), kept, "{name}");
    }
}

#[test]
fn a_name_kept_for_examples_is_refused_for_the_api_and_the_consoles_and_said_for_dns() {
    let refused = |text: &str| format!("{:#}", ClusterSpec::parse(text).expect_err("refused"));
    let with =
        |line: &str| SINGLE_NODE.replacen("[[control]]", &format!("{line}\n\n[[control]]"), 1);
    assert!(
        refused(&with("[cluster.api]\nhostname = \"api.example.com\"")).contains(
            "[cluster.api] hostname is \"api.example.com\", a name kept for examples (example.com) that no cluster is reached at"
        )
    );
    assert!(
        refused(&with(
            "[cluster.console]\nhostname = \"console.example.com\""
        ))
        .contains("[cluster.console] hostname is \"console.example.com\"")
    );
    assert!(
        refused(&with(
            "[cluster.sign_in]\nissuer = \"https://accounts.google.com\"\nclient = \"c\"\nsecret = \"s\"\nconsole = \"https://console.lab.test/\""
        ))
        .contains("[cluster.sign_in] console is \"console.lab.test\", a name kept for examples (.test)")
    );
    let dns = SINGLE_NODE.replace(
        "# dns = { address = \"192.0.2.10\", name = \"ns1.example.com\" }",
        "dns = { address = \"192.0.2.10\", name = \"ns1.example.com\" }",
    );
    assert_ne!(dns, SINGLE_NODE);
    assert_eq!(
        ClusterSpec::parse(&dns)
            .expect("an example name for DNS is said, not refused")
            .example_name_warnings(),
        [
            "ingress 'ingress-0' answers DNS as \"ns1.example.com\", a name kept for examples: the zones the cluster answers name a server nobody reaches; give the name that is delegated to this address"
        ]
    );
    assert!(
        ClusterSpec::parse(SINGLE_NODE)
            .expect("the starter's commented lines keep their example names")
            .example_name_warnings()
            .is_empty()
    );
    ClusterSpec::parse(&with("[cluster.api]\nhostname = \"api.cluster.internal\""))
        .expect("a name of one's own");
}

/// What `ss -Htlnp`, `---`, `ss -Hulnp` said on a host with a web server and a resolver of its own.
const SOCKETS: &str = r#"LISTEN 0      511          0.0.0.0:80        0.0.0.0:* users:(("nginx",pid=812,fd=6))
LISTEN 0      4096   127.0.0.53%lo:53        0.0.0.0:* users:(("systemd-resolve",pid=520,fd=15))
LISTEN 0      32     192.168.100.10:53       0.0.0.0:* users:(("dnsmasq",pid=901,fd=5))
LISTEN 0      4096         0.0.0.0:22        0.0.0.0:* users:(("sshd",pid=1464,fd=3))
LISTEN 0      511             [::]:443          [::]:* users:(("nginx",pid=812,fd=8))
---
UNCONN 0      0      192.168.100.10:53       0.0.0.0:* users:(("dnsmasq",pid=901,fd=4))
UNCONN 0      0      127.0.0.53%lo:53        0.0.0.0:* users:(("systemd-resolve",pid=520,fd=14))
"#;

#[test]
fn a_port_the_ingress_node_takes_for_itself_where_the_host_listens_already_is_named_with_its_program()
 {
    let host = Ipv4Addr::new(192, 168, 100, 10);
    let starter = SINGLE_NODE.replace("192.0.2.10", "192.168.100.10");
    let spec = ClusterSpec::parse(&starter).expect("the starter");
    let own = ingress_own_ports(&spec, host);
    assert_eq!(
        own,
        [(80, "tcp", "hosts"), (443, "tcp", "hosts")],
        "no DNS asked"
    );
    assert_eq!(
        taken_own_ports(&listening(SOCKETS), &own, host),
        ["nginx on 0.0.0.0:80/tcp"]
    );
    let with_dns = starter.replace(
        "# dns = { address = \"192.168.100.10\", name = \"ns1.example.com\" }",
        "dns = { address = \"192.168.100.10\", name = \"ns1.cluster.internal\" }",
    );
    let spec = ClusterSpec::parse(&with_dns).expect("with DNS");
    let own = ingress_own_ports(&spec, host);
    assert_eq!(own.len(), 4);
    assert_eq!(
        taken_own_ports(&listening(SOCKETS), &own, host),
        [
            "nginx on 0.0.0.0:80/tcp",
            "dnsmasq on 192.168.100.10:53/tcp",
            "dnsmasq on 192.168.100.10:53/udp"
        ],
        "the host's resolver on its loopback is not the host address's"
    );
}

/// Runs the preflight's check of the host's distribution on a host whose /etc/os-release is `said` (none when empty),
/// with apt-get and dpkg when `apt` says so: whether it passed, and what it said.
fn distribution(said: &str, apt: bool) -> (bool, String) {
    let dir = TempDir::new().expect("a directory");
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).expect("bin");
    let awk = Command::new("sh")
        .args(["-c", "command -v awk"])
        .output()
        .expect("sh runs");
    let awk = String::from_utf8_lossy(&awk.stdout).trim().to_owned();
    std::os::unix::fs::symlink(&awk, bin.join("awk")).expect("awk");
    if apt {
        for tool in ["apt-get", "dpkg"] {
            executable(&bin.join(tool), "#!/bin/sh\nexit 0\n");
        }
    }
    let release = dir.path().join("os-release");
    if !said.is_empty() {
        std::fs::write(&release, said).expect("os-release");
    }
    let output = Command::new("/bin/sh")
        .arg("-c")
        .arg(format!(
            "set -eu\nPATH={}\nosrelease={}\n{}",
            bin.display(),
            release.display(),
            crate::up::DISTRIBUTION_CHECK
        ))
        .output()
        .expect("sh runs");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    )
}

#[test]
fn a_host_of_debian_s_family_is_known_by_what_it_says_of_itself_and_another_is_named() {
    for known in [
        "PRETTY_NAME=\"Ubuntu 24.04.3 LTS\"\nID=ubuntu\nID_LIKE=debian\n",
        "PRETTY_NAME=\"Debian GNU/Linux 13 (trixie)\"\nID=debian\n",
        "PRETTY_NAME=\"Kali GNU/Linux Rolling\"\nID=kali\nID_LIKE=debian\n",
        "NAME=\"Linux Mint\"\nID=linuxmint\nID_LIKE=\"ubuntu debian\"\n",
        "NAME=\"Pop!_OS\"\nID=pop\nID_LIKE=\"ubuntu debian\"\n",
    ] {
        assert_eq!(distribution(known, true), (true, String::new()), "{known}");
    }
    let knows = "it knows Debian's family (Ubuntu, Debian and what is built on them)";
    assert_eq!(
        distribution("NAME=\"Fedora Linux\"\nID=fedora\n", true),
        (
            false,
            format!("this host is fedora, which the installer does not know yet: {knows}")
        )
    );
    assert_eq!(
        distribution(
            "NAME=\"Rocky Linux\"\nID=\"rocky\"\nID_LIKE=\"rhel centos fedora\"\n",
            true
        ),
        (
            false,
            format!(
                "this host is rocky, of the family of rhel, centos and fedora, which the installer does not know yet: {knows}"
            )
        )
    );
    assert_eq!(
        distribution(
            "NAME=\"openSUSE Tumbleweed\"\nID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\"\n",
            true
        )
        .1,
        format!(
            "this host is opensuse-tumbleweed, of the family of opensuse and suse, which the installer does not know yet: {knows}"
        )
    );
    assert_eq!(
        distribution("ID=debian\n", false),
        (
            false,
            "this host is debian, of Debian's family, and has no apt-get: the installer installs packages with apt and dpkg".to_owned()
        )
    );
    let (passed, said) = distribution("", true);
    assert!(!passed);
    assert!(
        said.starts_with("there is no /etc/os-release on this host (nor /usr/lib/os-release)"),
        "{said}"
    );
    let (passed, said) = distribution("NAME=\"Something\"\n", true);
    assert!(!passed);
    assert!(
        said.starts_with("this host does not say which distribution it is ("),
        "{said}"
    );
}

/// Runs the preflight's check of the host's C library, the release needing `needed`, on a host whose getconf says
/// `said` (none when empty): whether it passed, and what it said.
fn glibc(needed: Option<&str>, said: &str) -> (bool, String) {
    let dir = TempDir::new().expect("a directory");
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).expect("bin");
    executable(
        &bin.join("getconf"),
        &format!("#!/bin/sh\n[ -n '{said}' ] && echo 'glibc {said}'\n"),
    );
    let output = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "set -eu\nexport PATH={}:$PATH\n{}",
            bin.display(),
            crate::up::glibc_check(needed)
        ))
        .output()
        .expect("sh runs");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    )
}

#[test]
fn a_host_whose_c_library_is_older_than_the_programs_need_is_refused_in_words() {
    assert_eq!(
        glibc(Some("2.34"), "2.41"),
        (true, String::new()),
        "Debian 13"
    );
    assert_eq!(glibc(Some("2.34"), "2.34"), (true, String::new()));
    assert_eq!(
        glibc(Some("2.34"), "2.31"),
        (
            false,
            "this host has glibc 2.31, and virtax's programs need 2.34 or later".to_owned()
        ),
        "Debian 11"
    );
    assert!(
        glibc(Some("2.9"), "2.10").0,
        "versions are compared as versions, not as words"
    );
    assert!(
        glibc(Some("2.34"), "")
            .1
            .starts_with("this host has no GNU C library that getconf can tell")
    );
    assert_eq!(
        glibc(None, "2.17"),
        (true, String::new()),
        "a release that does not say asks nothing"
    );
}

/// Runs the preflight's check of the host's architecture for the release `manifest`, on a host whose uname -m says
/// `machine` and whose getconf says glibc `glibc`: whether it passed, and what it said.
fn kind(manifest: &str, machine: &str, glibc: &str) -> (bool, String) {
    let manifest: crate::up::ReleaseManifest = serde_json::from_str(manifest).expect("a manifest");
    let dir = TempDir::new().expect("a directory");
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).expect("bin");
    executable(&bin.join("uname"), &format!("#!/bin/sh\necho {machine}\n"));
    executable(
        &bin.join("getconf"),
        &format!("#!/bin/sh\necho 'glibc {glibc}'\n"),
    );
    let output = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "set -eu\nexport PATH={}:$PATH\n{}",
            bin.display(),
            crate::up::host_check(&manifest.version, &manifest.carried())
        ))
        .output()
        .expect("sh runs");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    )
}

#[test]
fn a_host_of_an_architecture_the_release_does_not_carry_is_refused_in_words() {
    let before = r#"{"version":"0.1.15","guest_library":"g","glibc":"2.34"}"#;
    assert_eq!(kind(before, "x86_64", "2.39"), (true, String::new()));
    assert_eq!(
        kind(before, "aarch64", "2.39"),
        (
            false,
            "this host is aarch64, and release 0.1.15 carries virtax's programs for x86-64 alone: install a release that carries this host's architecture".to_owned()
        ),
        "a release that says no architectures carries x86-64's alone"
    );
    let both = r#"{"version":"0.1.16","guest_library":"g","glibc":"2.34",
        "architectures":{"x86-64":{"glibc":"2.34"},"arm64":{"glibc":"2.35"},"riscv64":{"glibc":"2.40"}}}"#;
    assert_eq!(kind(both, "aarch64", "2.39"), (true, String::new()));
    assert_eq!(
        kind(both, "aarch64", "2.34"),
        (
            false,
            "this host has glibc 2.34, and virtax's programs need 2.35 or later".to_owned()
        ),
        "each architecture's own floor"
    );
    assert_eq!(kind(both, "x86_64", "2.34"), (true, String::new()));
    assert_eq!(
        kind(both, "riscv64", "2.41").1,
        "this host is riscv64, and release 0.1.16 carries virtax's programs for x86-64 and arm64 alone: install a release that carries this host's architecture",
        "an architecture this installer does not know is none the release carries for it"
    );
}
