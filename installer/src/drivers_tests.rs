//! A worker's kernel is refused before anything on its host is changed when it
//! lacks a driver the worker uses, each named with what the worker does with
//! it: a driver is had when the kernel is built with it, or when modinfo finds
//! a module of that name for the kernel (one DKMS built included); a module the
//! kernel would load whose file is not there is not had. An ingress node's
//! kernel is asked, in the same words, for what the cluster's own network
//! needs on its host; a control node's is never asked.

use std::process::Command;

use tempfile::TempDir;

/// The lines of a kernel's configuration that build in everything a worker
/// uses of it, an endpoint's too.
pub(crate) const A_WORKER_S_KERNEL: &str = "CONFIG_DUMMY=y\nCONFIG_GENEVE=y\nCONFIG_TUN=y\nCONFIG_VHOST_NET=y\nCONFIG_NF_TABLES=y\nCONFIG_NFT_NAT=y\nCONFIG_NFT_MASQ=y\nCONFIG_NFT_SOCKET=y\nCONFIG_NF_SOCKET_IPV4=y\nCONFIG_VXLAN=y\nCONFIG_NFT_FIB_INET=y\nCONFIG_NF_TABLES_IPV4=y\nCONFIG_NF_TABLES_INET=y\nCONFIG_VETH=y\nCONFIG_BPF_SYSCALL=y\nCONFIG_NET_XGRESS=y\nCONFIG_NF_CT_NETLINK=y\n";

const RUNNING: &str = "6.18.0-boxd5";

/// What a worker on a kernel that cannot be asked to forget its tracking of connections is told before anything of
/// its host is changed (in the worker's own words for it at its start, worker:network's hostThatCannotForget), with what a person can do; `up` names the worker before it.
const UNFORGETTING: &str = "this worker's host cannot be asked to forget its tracking of a machine's connections: when an address goes to another machine, what the outside still sends to the machine that had it, and what the new one sends in a connection the old one opened, can pass for as long as the host still tracks that connection (a UDP flow while it keeps coming, an open TCP connection for up to five days), until the kernel is built with CONFIG_NF_CT_NETLINK or has its module installed; the install goes on";

/// A host whose worker has an endpoint in a fabric, or is a single node's, and whether its machines have a way out
/// (`outside`).
#[derive(Clone, Copy, Default)]
struct Has {
    fabric: bool,
    single: bool,
    outside: bool,
}

/// A worker whose machines have a way out, as most have.
const WORKER: Has = Has {
    fabric: false,
    single: false,
    outside: true,
};

/// What `worker_drivers` says of a kernel whose configuration in /boot is
/// `config` (none at all when `None`), for whose release modinfo finds the
/// modules `found`, on a host that `has`: whether it passed, what it said, and
/// how modinfo was asked.
fn judged(config: Option<&str>, found: &[&str], has: Has) -> (bool, String, String) {
    judged_with(None, config, found, has)
}

/// The host's own files the kernel's tracking over netlink is judged from (install-node.sh's `conntrack_netlink`, in
/// the worker's `lacking_at` rules), beside the kernel's configuration `judged` is given.
#[derive(Clone, Copy, Default)]
struct Root {
    /// A module of it is loaded already.
    loaded: bool,
    /// `modprobe nf_conntrack_netlink` loads it (or finds it built in).
    loads: bool,
    /// The kernel takes no modules: /proc is there without /proc/modules or /proc/sys/kernel/modprobe.
    takes_no_modules: bool,
    /// /proc shows pids alone (mounted with subset=pid): no modules, modprobe nor osrelease.
    pids_alone: bool,
    /// /proc/modules is gone and /proc/sys/kernel/modprobe is still there.
    modprobe_only: bool,
    /// /proc/sys/kernel/osrelease reads this, and not the running release.
    release: Option<&'static str>,
    /// Neither /proc/config.gz nor /boot/config-<release> is there.
    config_unread: bool,
    /// The configuration is /proc/config.gz, and /boot has none.
    config_gz: bool,
    /// A module file of it is under /lib/modules/<release>.
    module_file: bool,
}

/// As [`judged`], with the kernel's build directory's configuration `built`.
fn judged_with(
    built: Option<&str>,
    config: Option<&str>,
    found: &[&str],
    has: Has,
) -> (bool, String, String) {
    judged_at(built, config, found, has, Root::default())
}

/// As [`judged_with`], on a host whose own files are as `root` says.
fn judged_at(
    built: Option<&str>,
    config: Option<&str>,
    found: &[&str],
    has: Has,
    root: Root,
) -> (bool, String, String) {
    let dir = TempDir::new().expect("a directory");
    let host = dir.path().join("host");
    std::fs::create_dir_all(host.join("proc/self")).expect("/proc");
    if !root.pids_alone {
        std::fs::create_dir_all(host.join("proc/sys/kernel")).expect("/proc/sys");
        std::fs::write(
            host.join("proc/sys/kernel/osrelease"),
            format!("{}\n", root.release.unwrap_or(RUNNING)),
        )
        .expect("the release");
        if !root.takes_no_modules && !root.modprobe_only {
            std::fs::write(host.join("proc/modules"), "").expect("/proc/modules");
        }
        if !root.takes_no_modules {
            std::fs::write(host.join("proc/sys/kernel/modprobe"), "/sbin/modprobe\n")
                .expect("modprobe's path");
        }
    }
    if root.loaded {
        std::fs::create_dir_all(host.join("sys/module/nf_conntrack_netlink")).expect("/sys/module");
    }
    if root.module_file {
        let at = host.join(format!("lib/modules/{RUNNING}/kernel/net/netfilter"));
        std::fs::create_dir_all(&at).expect("/lib/modules");
        std::fs::write(at.join("nf_conntrack_netlink.ko.zst"), "").expect("the module");
    }
    if let (Some(config), false) = (config, root.config_unread) {
        if root.config_gz {
            let plain = host.join("proc/config");
            std::fs::write(&plain, config).expect("the configuration");
            assert!(
                Command::new("gzip")
                    .arg(&plain)
                    .status()
                    .expect("gzip runs")
                    .success(),
                "/proc/config.gz"
            );
        } else {
            std::fs::create_dir_all(host.join("boot")).expect("/boot");
            std::fs::write(host.join(format!("boot/config-{RUNNING}")), config)
                .expect("/boot's configuration");
        }
    }
    let modprobe = dir.path().join("modprobe");
    let file = dir.path().join("config");
    if let Some(config) = config {
        std::fs::write(&file, config).expect("the kernel's configuration");
    }
    let auto = dir.path().join("auto.conf");
    if let Some(built) = built {
        std::fs::write(&auto, built).expect("the build directory's configuration");
    }
    let asked = dir.path().join("asked");
    let modinfo = dir.path().join("modinfo");
    crate::stubs::executable(
        &modinfo,
        &format!(
            "#!/bin/sh\necho \"$*\" >> {}\ncase \"$3\" in\n{}) exit 0 ;;\nesac\necho \"modinfo: ERROR: Module $3 not found.\" >&2\nexit 1\n",
            asked.display(),
            if found.is_empty() {
                "-".to_owned()
            } else {
                found.join("|")
            }
        ),
    );
    crate::stubs::executable(
        &modprobe,
        &format!(
            "#!/bin/sh\necho \"modprobe $*\" >> {}\nexit {}\n",
            asked.display(),
            if root.loads { 0 } else { 1 }
        ),
    );
    let function = ["drivers_lacked", "conntrack_netlink", "worker_drivers"]
        .iter()
        .map(|name| {
            crate::up::install_node_function(name)
                .unwrap_or_else(|| panic!("install-node.sh's {name}"))
        })
        .collect::<String>()
        .replace(
            "/lib/modules/$running/build/include/config/auto.conf",
            &auto.display().to_string(),
        )
        .replace("/boot/config-$running", &file.display().to_string())
        .replace("/sbin/modinfo", &modinfo.display().to_string())
        .replace("ct_root=\"\"", &format!("ct_root={}", host.display()))
        .replace("sudo -n /sbin/modprobe", &modprobe.display().to_string());
    let output = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "set -eu\n{function}worker_drivers {RUNNING} {} {} {}",
            if has.fabric { "1" } else { "''" },
            if has.single { "1" } else { "''" },
            if has.outside { "1" } else { "''" }
        ))
        .output()
        .expect("sh runs");
    let said = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stderr).trim(),
        String::from_utf8_lossy(&output.stdout).trim()
    );
    (
        output.status.success(),
        said.trim().to_owned(),
        std::fs::read_to_string(&asked).unwrap_or_default(),
    )
}

fn without(symbols: &[&str]) -> String {
    A_WORKER_S_KERNEL
        .lines()
        .map(|line| {
            match symbols
                .iter()
                .find(|symbol| line.starts_with(&format!("CONFIG_{symbol}=")))
            {
                Some(symbol) => format!("# CONFIG_{symbol} is not set\n"),
                None => format!("{line}\n"),
            }
        })
        .collect()
}

#[cfg_attr(
    windows,
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
#[test]
fn a_kernel_with_everything_a_worker_uses_built_in_passes_without_a_word() {
    for has in [
        WORKER,
        Has {
            fabric: true,
            single: true,
            outside: true,
        },
    ] {
        let (passed, said, asked) = judged(Some(A_WORKER_S_KERNEL), &[], has);
        assert!(passed && said.is_empty(), "{said}");
        assert_eq!(
            asked, "",
            "a driver built in is never looked for as a module"
        );
    }
}

#[cfg_attr(
    windows,
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
#[test]
fn the_kernel_of_the_report_is_refused_naming_dummy_and_vhost_net_and_nothing_else() {
    let (passed, said, asked) = judged(Some(&without(&["DUMMY", "VHOST_NET"])), &[], WORKER);
    assert!(!passed);
    assert_eq!(
        said,
        "this host runs kernel 6.18.0-boxd5, which a worker cannot run on: it lacks the kernel's dummy driver, for the device its machines' gateway is on, which this kernel is built without (CONFIG_DUMMY) and no module of which is installed for it; the kernel's vhost_net driver, for the kernel's side of a machine's network card, which this kernel is built without (CONFIG_VHOST_NET) and no module of which is installed for it (a distribution's generic kernel has them all; a driver this kernel is built without may be added as a module DKMS builds for it)"
    );
    assert_eq!(
        asked, "-k 6.18.0-boxd5 dummy\n-k 6.18.0-boxd5 vhost_net\n",
        "modinfo is asked of the running kernel, by the module's name"
    );
}

#[cfg_attr(
    windows,
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
#[test]
fn a_driver_the_kernel_is_built_without_is_had_when_dkms_built_a_module_of_it() {
    let (passed, said, _) = judged(
        Some(&without(&["DUMMY", "VHOST_NET"])),
        &["dummy", "vhost_net"],
        WORKER,
    );
    assert!(passed && said.is_empty(), "{said}");
}

#[cfg_attr(
    windows,
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
#[test]
fn a_module_is_had_when_its_file_is_there_and_lacked_when_it_is_not() {
    let modular = A_WORKER_S_KERNEL
        .replace("CONFIG_GENEVE=y", "CONFIG_GENEVE=m")
        .replace("CONFIG_NFT_MASQ=y", "CONFIG_NFT_MASQ=m");
    let (passed, said, _) = judged(Some(&modular), &["geneve", "nft_masq"], WORKER);
    assert!(passed && said.is_empty(), "{said}");
    let (passed, said, _) = judged(Some(&modular), &["geneve"], WORKER);
    assert!(!passed);
    assert!(
        said.contains("it lacks the kernel's nft_masq driver, for the machines' way out, which this kernel is built to load as a module whose file is not installed for it (CONFIG_NFT_MASQ=m, and modinfo finds no nft_masq) ("),
        "{said}"
    );
    assert!(!said.contains("geneve"), "{said}");
}

#[cfg_attr(
    windows,
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
#[test]
fn what_only_an_endpoint_uses_is_asked_of_a_worker_with_one_alone() {
    let config = without(&["VXLAN", "NFT_FIB_INET", "NF_TABLES_INET"]);
    let (passed, said, _) = judged(Some(&config), &[], WORKER);
    assert!(passed && said.is_empty(), "{said}");
    let fabric = Has {
        fabric: true,
        single: false,
        outside: true,
    };
    let (passed, said, _) = judged(Some(&config), &[], fabric);
    assert!(!passed);
    assert!(
        said.contains("the kernel's vxlan driver, for the tunnel to the fabric,")
            && said.contains("the kernel's nft_fib_inet driver, for the fabric's boundary,")
            && said.contains(
                "a kernel built with CONFIG_NF_TABLES_INET, for the fabric's boundary, a table of nftables' inet family"
            ),
        "{said}"
    );
}

#[cfg_attr(
    windows,
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
#[test]
fn the_bpf_programs_and_their_links_are_the_kernel_s_own_or_not_at_all() {
    let (passed, said, asked) = judged(
        Some(&without(&["BPF_SYSCALL", "NET_XGRESS"])),
        &["-"],
        WORKER,
    );
    assert!(!passed);
    assert!(
        said.contains("it lacks a kernel built with CONFIG_BPF_SYSCALL, for the BPF programs of the worker's network; a kernel built with CONFIG_NET_XGRESS, for tc's links (tcx) the worker's programs are attached by ("),
        "{said}"
    );
    assert_eq!(asked, "", "no module is looked for: neither can be one");
}

#[cfg_attr(
    windows,
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
#[test]
fn with_no_configuration_to_read_nothing_is_said_here_as_the_module_s_check_refuses_the_host() {
    let (passed, said, asked) = judged(
        None,
        &[],
        Has {
            fabric: true,
            single: true,
            outside: true,
        },
    );
    assert!(passed && said.is_empty() && asked.is_empty(), "{said}");
}

#[test]
fn a_worker_s_preflight_asks_for_its_drivers_and_a_control_node_s_for_none() {
    let worker = crate::up::kernel_check("r2", true, false, false, false);
    assert!(worker.contains(
        "worker_drivers \"$running\" \"\" \"\" \"\" || lacks=1\nmodule_buildable \"$running\" || lacks=1\n"
    ));
    assert!(
        crate::up::kernel_check("r2", true, true, false, false)
            .contains("worker_drivers \"$running\" \"1\" \"\" \"\" || lacks=1")
    );
    assert!(
        crate::up::kernel_check("r2", true, false, false, true)
            .contains("worker_drivers \"$running\" \"\" \"\" \"1\" || lacks=1"),
        "a worker whose machines have a way out is asked for what forgets their flows"
    );
    let control = crate::up::host_check("r2", &[]) + &crate::up::packages_check("control");
    assert!(
        !control.contains("_drivers") && !control.contains("modinfo"),
        "{control}"
    );
}

#[test]
fn an_ingress_node_s_preflight_asks_its_kernel_for_the_cluster_s_network_alone() {
    let check = crate::up::ingress_kernel_check(false);
    assert!(
        crate::up::ingress_kernel_check(true)
            .ends_with("ingress_drivers \"$(uname -r)\" \"1\" || exit 1\n")
    );
    assert!(
        check.starts_with("drivers_lacked() {") && check.contains("\ningress_drivers() {"),
        "{check}"
    );
    assert!(
        check.ends_with("ingress_drivers \"$(uname -r)\" \"\" || exit 1\n"),
        "{check}"
    );
    assert!(
        !check.contains("worker_drivers") && !check.contains("module_buildable"),
        "{check}"
    );
}

/// What `ingress_drivers` says of a kernel whose configuration in /boot is
/// `config`, for whose release modinfo finds the modules `found`: whether it
/// passed, and what it said.
fn ingress_judged(config: &str, found: &[&str]) -> (bool, String) {
    ingress_judged_with(Some(config), found, false)
}

/// As [`ingress_judged`], with no configuration at all when `config` is
/// `None`, for an ingress node given an edge card when `edge`.
fn ingress_judged_with(config: Option<&str>, found: &[&str], edge: bool) -> (bool, String) {
    let dir = TempDir::new().expect("a directory");
    let file = dir.path().join("config");
    if let Some(config) = config {
        std::fs::write(&file, config).expect("the kernel's configuration");
    }
    let modinfo = dir.path().join("modinfo");
    crate::stubs::executable(
        &modinfo,
        &format!(
            "#!/bin/sh\ncase \"$3\" in\n{}) exit 0 ;;\nesac\nexit 1\n",
            if found.is_empty() {
                "-".to_owned()
            } else {
                found.join("|")
            }
        ),
    );
    let functions = ["drivers_lacked", "ingress_drivers"]
        .iter()
        .map(|name| {
            crate::up::install_node_function(name)
                .unwrap_or_else(|| panic!("install-node.sh's {name}"))
        })
        .collect::<String>()
        .replace(
            "/lib/modules/$running/build/include/config/auto.conf",
            &dir.path().join("none").display().to_string(),
        )
        .replace("/boot/config-$running", &file.display().to_string())
        .replace("/sbin/modinfo", &modinfo.display().to_string());
    let output = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "set -eu\n{functions}ingress_drivers {RUNNING} {}",
            if edge { "1" } else { "''" }
        ))
        .output()
        .expect("sh runs");
    let said = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stderr).trim(),
        String::from_utf8_lossy(&output.stdout).trim()
    );
    (output.status.success(), said.trim().to_owned())
}

#[cfg_attr(
    windows,
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
#[test]
fn an_ingress_node_s_kernel_is_refused_naming_what_its_network_lacks_in_the_worker_s_words() {
    let (passed, said) = ingress_judged(A_WORKER_S_KERNEL, &[]);
    assert!(passed && said.is_empty(), "{said}");
    let modular = A_WORKER_S_KERNEL.replace("CONFIG_GENEVE=y", "CONFIG_GENEVE=m");
    let (passed, said) = ingress_judged(&modular, &["geneve"]);
    assert!(passed && said.is_empty(), "a module of it is had: {said}");
    let (passed, said) = ingress_judged(
        &without(&["DUMMY"]).replace("CONFIG_GENEVE=y", "CONFIG_GENEVE=m"),
        &[],
    );
    assert!(!passed);
    assert_eq!(
        said,
        "this host runs kernel 6.18.0-boxd5, which an ingress node cannot run on: it lacks the kernel's dummy driver, for the device the cluster's network answers from on its host, which this kernel is built without (CONFIG_DUMMY) and no module of which is installed for it; the kernel's geneve driver, for the tunnel to the workers, which this kernel is built to load as a module whose file is not installed for it (CONFIG_GENEVE=m, and modinfo finds no geneve) (a distribution's generic kernel has them all; a driver this kernel is built without may be added as a module DKMS builds for it)"
    );
    let (passed, said) = ingress_judged(&without(&["BPF_SYSCALL", "NET_XGRESS"]), &["-"]);
    assert!(!passed);
    assert!(
        said.contains("it lacks a kernel built with CONFIG_BPF_SYSCALL, for the BPF programs of the cluster's network; a kernel built with CONFIG_NET_XGRESS, for tc's links (tcx) its programs are attached by ("),
        "{said}"
    );
    let (passed, said) = ingress_judged(
        &without(&[
            "TUN",
            "VHOST_NET",
            "NF_TABLES",
            "NFT_NAT",
            "NFT_MASQ",
            "NFT_SOCKET",
            "NF_SOCKET_IPV4",
            "NF_TABLES_IPV4",
            "VXLAN",
            "NFT_FIB_INET",
            "NF_TABLES_INET",
            "VETH",
        ]),
        &[],
    );
    assert!(
        passed && said.is_empty(),
        "what a worker alone uses is not asked of an ingress node: {said}"
    );
}

#[cfg_attr(
    windows,
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
#[test]
fn nftables_ip_family_is_asked_of_every_worker_and_veth_of_a_single_node_s_host_alone() {
    let (passed, said, _) = judged(Some(&without(&["NF_TABLES_IPV4"])), &[], WORKER);
    assert!(!passed);
    assert!(
        said.contains(
            "it lacks a kernel built with CONFIG_NF_TABLES_IPV4, for the machines' way out, a table of nftables' ip family ("
        ),
        "{said}"
    );
    let config = without(&["VETH"]);
    let (passed, said, _) = judged(Some(&config), &[], WORKER);
    assert!(
        passed && said.is_empty(),
        "a worker alone makes no veth: {said}"
    );
    let single = Has {
        fabric: false,
        single: true,
        outside: true,
    };
    let (passed, said, _) = judged(Some(&config), &[], single);
    assert!(!passed);
    assert!(
        said.contains(
            "the kernel's veth driver, for the single node's way between the host and its ingress node, which this kernel is built without (CONFIG_VETH)"
        ),
        "{said}"
    );
    assert!(
        judged(Some(&config), &["veth"], single).0,
        "a module of it is had"
    );
}

#[cfg_attr(
    windows,
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
#[test]
fn the_kernel_s_build_directory_s_configuration_is_read_before_the_one_in_boot() {
    let lacking = without(&["DUMMY"]);
    let (passed, said, _) = judged_with(Some(A_WORKER_S_KERNEL), Some(&lacking), &[], WORKER);
    assert!(
        passed && said.is_empty(),
        "the build directory's says dummy is built in: {said}"
    );
    let (passed, said, _) = judged_with(Some(&lacking), Some(A_WORKER_S_KERNEL), &[], WORKER);
    assert!(!passed && said.contains("(CONFIG_DUMMY)"), "{said}");
}

#[cfg_attr(
    windows,
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
#[test]
fn a_kernel_without_the_socket_match_is_warned_of_and_never_refused() {
    for (symbol, driver) in [
        ("NFT_SOCKET", "nft_socket"),
        ("NF_SOCKET_IPV4", "nf_socket_ipv4"),
    ] {
        let config = without(&[symbol]);
        let (passed, said, _) = judged(Some(&config), &[], WORKER);
        assert!(passed, "an install or an upgrade goes on: {said}");
        assert_eq!(
            said,
            format!(
                "warning: kernel {RUNNING} has no {driver} (CONFIG_{symbol}): the worker runs without the rule that keeps its host from answering a machine's connection to the outside, so the host may answer one with a reset after a boot"
            )
        );
        let (passed, said, _) = judged(Some(&config), &[driver], WORKER);
        assert!(
            passed && said.is_empty(),
            "a module of {driver} is had: {said}"
        );
    }
    let (passed, said, _) = judged(
        Some(&without(&["NFT_SOCKET", "NF_SOCKET_IPV4"])),
        &[],
        WORKER,
    );
    assert!(passed);
    assert!(
        said.contains(
            "has no nft_socket (CONFIG_NFT_SOCKET), nf_socket_ipv4 (CONFIG_NF_SOCKET_IPV4): "
        ),
        "{said}"
    );
    let (passed, said, _) = judged(Some(&without(&["NFT_SOCKET", "DUMMY"])), &[], WORKER);
    assert!(
        !passed,
        "what is needed is still refused, and the warning said beside it: {said}"
    );
    assert!(
        said.contains("warning: kernel") && said.contains("CONFIG_DUMMY"),
        "{said}"
    );
}

#[cfg_attr(
    windows,
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
#[test]
fn an_ingress_node_s_kernel_with_no_configuration_to_read_is_warned_of_and_taken() {
    for edge in [false, true] {
        let (passed, said) = ingress_judged_with(None, &[], edge);
        assert!(passed, "{said}");
        assert_eq!(
            said,
            format!(
                "warning: kernel {RUNNING}'s configuration is not on the host: the drivers the cluster's network needs (dummy, geneve, BPF, tcx) are not checked; the ingress node says at its start which it lacks"
            )
        );
    }
}

#[cfg_attr(
    windows,
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
#[test]
fn an_ingress_node_with_an_edge_card_is_warned_of_a_kernel_without_the_socket_match_and_taken() {
    let config = without(&["NFT_SOCKET", "NF_SOCKET_IPV4"]);
    let (passed, said) = ingress_judged_with(Some(&config), &[], false);
    assert!(
        passed && said.is_empty(),
        "without an edge card nothing is asked of it: {said}"
    );
    let (passed, said) = ingress_judged_with(Some(&config), &[], true);
    assert!(passed, "{said}");
    assert_eq!(
        said,
        format!(
            "warning: kernel {RUNNING} has no nft_socket (CONFIG_NFT_SOCKET), nf_socket_ipv4 (CONFIG_NF_SOCKET_IPV4): the ingress node runs without the rule that keeps its host from answering a caller's segment for a public port before its programs carry it"
        )
    );
    assert!(
        ingress_judged_with(Some(&config), &["nft_socket", "nf_socket_ipv4"], true)
            .1
            .is_empty(),
        "modules of them are had"
    );
    let (passed, said) = ingress_judged_with(Some(&without(&["NFT_SOCKET", "GENEVE"])), &[], true);
    assert!(
        !passed && said.contains("warning: kernel") && said.contains("(CONFIG_GENEVE)"),
        "{said}"
    );
}

/// What a worker whose kernel is in `config`, on a host as `root` says, is told of its kernel's tracking over netlink,
/// whether it passes, and what was asked of modinfo and modprobe.
fn tracking(config: &str, root: Root) -> (bool, String, String) {
    judged_at(None, Some(config), &[], WORKER, root)
}

/// The line said of a worker whose kernel is proven to lack the way to forget, for the proof `why`.
fn unforgetting(why: &str) -> String {
    format!("warning: kernel {RUNNING} has no nf_conntrack_netlink ({why}): {UNFORGETTING}")
}

/// The refusal of a worker whose kernel is not proven to lack the way to forget and does not answer, in the case `why`.
fn unanswering(why: &str) -> String {
    format!(
        "this host runs kernel {RUNNING}, which a worker cannot run on: it lacks the kernel's nf_conntrack_netlink driver answering, for forgetting the host's tracking of a machine's connections when its address goes to another machine: {why}: load it with `modprobe nf_conntrack_netlink`; where that fails, see whether kernel.modules_disabled is 1, the kernel is locked down or a security module refuses the load, or an upgrade removed the running kernel's modules (a reboot into the installed kernel brings them back) (a distribution's generic kernel has them all; a driver this kernel is built without may be added as a module DKMS builds for it)"
    )
}

const BUILT_WITHOUT: &str =
    "the kernel is built without CONFIG_NF_CT_NETLINK and has no module for it";

fn modular() -> String {
    A_WORKER_S_KERNEL.replace("CONFIG_NF_CT_NETLINK=y", "CONFIG_NF_CT_NETLINK=m")
}

#[cfg_attr(
    windows,
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
#[test]
fn a_worker_s_kernel_whose_tracking_answers_is_had_and_nothing_is_said() {
    for (config, root, what) in [
        (
            modular(),
            Root {
                loaded: true,
                ..Root::default()
            },
            "a module of it loaded",
        ),
        (
            modular(),
            Root {
                loads: true,
                ..Root::default()
            },
            "a module of it loaded now",
        ),
        (
            A_WORKER_S_KERNEL.to_owned(),
            Root::default(),
            "built in, though modprobe fails",
        ),
    ] {
        let (passed, said, _) = tracking(&config, root);
        assert!(passed && said.is_empty(), "{what}: {said}");
    }
    let (_, _, asked) = tracking(
        &modular(),
        Root {
            loads: true,
            ..Root::default()
        },
    );
    assert!(
        asked.contains("modprobe -q nf_conntrack_netlink"),
        "{asked}"
    );
}

#[cfg_attr(
    windows,
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
#[test]
fn a_worker_s_kernel_built_without_conntrack_s_netlink_and_no_module_of_it_is_said_and_the_worker_runs_on_it()
 {
    let out = without(&["NF_CT_NETLINK"]);
    for root in [
        Root::default(),
        Root {
            config_gz: true,
            ..Root::default()
        },
    ] {
        let (passed, said, _) = tracking(&out, root);
        assert!(passed, "an install or an upgrade goes on: {said}");
        assert_eq!(
            said,
            unforgetting(BUILT_WITHOUT),
            "said once, in these words"
        );
    }
    let (passed, said, _) = tracking(&without(&["NF_CT_NETLINK", "DUMMY"]), Root::default());
    assert!(
        !passed,
        "every other driver a worker uses is still refused: {said}"
    );
    assert!(
        said.contains(&unforgetting(BUILT_WITHOUT)),
        "and the line said beside it: {said}"
    );
    let refusal = said
        .lines()
        .find(|said| said.starts_with("this host runs kernel"))
        .unwrap_or_default();
    assert!(
        refusal.contains("dummy") && !refusal.contains("nf_conntrack_netlink"),
        "the refusal names what is refused alone: {refusal}"
    );
    let inside = Has {
        outside: false,
        ..WORKER
    };
    let (passed, said, asked) = judged(Some(&out), &[], inside);
    assert!(
        passed && said.is_empty() && !asked.contains("nf_conntrack_netlink"),
        "a worker whose machines have no way out tracks no flow of theirs to the outside: nothing is said, nor asked: {said}"
    );
}

#[cfg_attr(
    windows,
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
#[test]
fn a_worker_s_kernel_that_takes_no_modules_is_said_and_the_worker_runs_on_it() {
    let (passed, said, _) = tracking(
        &modular(),
        Root {
            takes_no_modules: true,
            ..Root::default()
        },
    );
    assert!(passed, "{said}");
    assert_eq!(
        said,
        unforgetting("the kernel takes no modules and has it not built in"),
        "whatever its configuration says of a module"
    );
}

#[cfg_attr(
    windows,
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
#[test]
fn a_worker_s_kernel_with_it_as_a_module_that_does_not_load_is_refused() {
    for root in [
        Root::default(),
        Root {
            module_file: true,
            ..Root::default()
        },
    ] {
        let (passed, said, _) = tracking(&modular(), root);
        assert!(!passed, "{said}");
        assert_eq!(
            said,
            unanswering("the kernel has it as a module, which is not loaded")
        );
    }
}

#[cfg_attr(
    windows,
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
#[test]
fn a_worker_s_kernel_built_without_it_with_a_module_of_it_that_does_not_load_is_refused() {
    let (passed, said, _) = tracking(
        &without(&["NF_CT_NETLINK"]),
        Root {
            module_file: true,
            ..Root::default()
        },
    );
    assert!(!passed, "{said}");
    assert_eq!(
        said,
        unanswering("a module for it is installed, which is not loaded")
    );
}

#[cfg_attr(
    windows,
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
#[test]
fn a_worker_s_kernel_whose_configuration_cannot_be_read_and_does_not_answer_is_refused() {
    let (passed, said, _) = tracking(
        &without(&["NF_CT_NETLINK"]),
        Root {
            config_unread: true,
            ..Root::default()
        },
    );
    assert!(!passed, "{said}");
    assert_eq!(
        said,
        unanswering(
            "neither /proc/config.gz nor /boot/config-<release> can be read, so it is not known to lack it"
        )
    );
}

#[cfg_attr(
    windows,
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
#[test]
fn a_proc_of_pids_alone_or_one_that_still_names_modprobe_is_no_proof_that_the_kernel_takes_no_modules()
 {
    let (passed, said, _) = tracking(
        &modular(),
        Root {
            pids_alone: true,
            ..Root::default()
        },
    );
    assert!(!passed, "{said}");
    assert_eq!(
        said,
        unanswering("the running kernel's release cannot be read, so it is not known to lack it"),
        "a /proc mounted with subset=pid"
    );
    // /proc/modules gone, /proc/sys/kernel/modprobe still there: (b) is asked.
    for (config, said_as) in [
        (without(&["NF_CT_NETLINK"]), Ok(unforgetting(BUILT_WITHOUT))),
        (
            modular(),
            Err(unanswering(
                "the kernel has it as a module, which is not loaded",
            )),
        ),
    ] {
        let (passed, said, _) = tracking_without_modules_but_modprobe(&config);
        match said_as {
            Ok(line) => assert!(passed && said == line, "{said}"),
            Err(line) => assert!(!passed && said == line, "{said}"),
        }
    }
}

/// As [`tracking`], on a host whose /proc has no /proc/modules and still has /proc/sys/kernel/modprobe.
fn tracking_without_modules_but_modprobe(config: &str) -> (bool, String, String) {
    judged_at(
        None,
        Some(config),
        &[],
        WORKER,
        Root {
            modprobe_only: true,
            ..Root::default()
        },
    )
}

#[cfg_attr(
    windows,
    ignore = "a Linux host's own script, run here by sh against stand-ins for its commands"
)]
#[test]
fn a_release_empty_or_with_a_slash_or_dots_is_unread_and_refused() {
    for release in ["", "../6.18.0-boxd5", "6.18/x"] {
        for root in [
            Root {
                release: Some(release),
                ..Root::default()
            },
            Root {
                release: Some(release),
                takes_no_modules: true,
                ..Root::default()
            },
        ] {
            let (passed, said, _) = tracking(&without(&["NF_CT_NETLINK"]), root);
            assert!(!passed, "{release:?}: {said}");
            assert_eq!(
                said,
                unanswering(
                    "the running kernel's release cannot be read, so it is not known to lack it"
                ),
                "{release:?}"
            );
        }
    }
}
