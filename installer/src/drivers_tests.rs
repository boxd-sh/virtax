//! A worker's kernel is refused before anything on its host is changed when it
//! lacks a driver the worker uses, each named with what the worker does with
//! it: a driver is had when the kernel is built with it, or when modinfo finds
//! a module of that name for the kernel (one DKMS built included); a module the
//! kernel would load whose file is not there is not had. A control node and an
//! ingress node are never asked.

use std::process::Command;

use tempfile::TempDir;

/// The lines of a kernel's configuration that build in everything a worker
/// uses of it, an endpoint's too.
pub(crate) const A_WORKER_S_KERNEL: &str = "CONFIG_DUMMY=y\nCONFIG_GENEVE=y\nCONFIG_TUN=y\nCONFIG_VHOST_NET=y\nCONFIG_NF_TABLES=y\nCONFIG_NFT_NAT=y\nCONFIG_NFT_MASQ=y\nCONFIG_VXLAN=y\nCONFIG_NFT_FIB_INET=y\nCONFIG_BPF_SYSCALL=y\nCONFIG_NET_XGRESS=y\n";

const RUNNING: &str = "6.18.0-boxd5";

/// What `worker_drivers` says of a kernel whose configuration is `config`
/// (none at all when `None`), for whose release modinfo finds the modules
/// `found`, with an endpoint in a fabric when `fabric`: whether it passed, what
/// it said, and how modinfo was asked.
fn judged(config: Option<&str>, found: &[&str], fabric: bool) -> (bool, String, String) {
    let dir = TempDir::new().expect("a directory");
    let file = dir.path().join("config");
    if let Some(config) = config {
        std::fs::write(&file, config).expect("the kernel's configuration");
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
    let function = crate::up::install_node_function("worker_drivers")
        .expect("install-node.sh's worker_drivers")
        .replace(
            "/lib/modules/$running/build/include/config/auto.conf",
            &dir.path().join("no-build-directory").display().to_string(),
        )
        .replace("/boot/config-$running", &file.display().to_string())
        .replace("/sbin/modinfo", &modinfo.display().to_string());
    let output = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "set -eu\n{function}worker_drivers {RUNNING} {}",
            if fabric { "1" } else { "''" }
        ))
        .output()
        .expect("sh runs");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).trim().to_owned(),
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

#[test]
fn a_kernel_with_everything_a_worker_uses_built_in_passes_without_a_word() {
    for fabric in [false, true] {
        let (passed, said, asked) = judged(Some(A_WORKER_S_KERNEL), &[], fabric);
        assert!(passed && said.is_empty(), "{said}");
        assert_eq!(
            asked, "",
            "a driver built in is never looked for as a module"
        );
    }
}

#[test]
fn the_kernel_of_the_report_is_refused_naming_dummy_and_vhost_net_and_nothing_else() {
    let (passed, said, asked) = judged(Some(&without(&["DUMMY", "VHOST_NET"])), &[], false);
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

#[test]
fn a_driver_the_kernel_is_built_without_is_had_when_dkms_built_a_module_of_it() {
    let (passed, said, _) = judged(
        Some(&without(&["DUMMY", "VHOST_NET"])),
        &["dummy", "vhost_net"],
        false,
    );
    assert!(passed && said.is_empty(), "{said}");
}

#[test]
fn a_module_is_had_when_its_file_is_there_and_lacked_when_it_is_not() {
    let modular = A_WORKER_S_KERNEL
        .replace("CONFIG_GENEVE=y", "CONFIG_GENEVE=m")
        .replace("CONFIG_NFT_MASQ=y", "CONFIG_NFT_MASQ=m");
    let (passed, said, _) = judged(Some(&modular), &["geneve", "nft_masq"], false);
    assert!(passed && said.is_empty(), "{said}");
    let (passed, said, _) = judged(Some(&modular), &["geneve"], false);
    assert!(!passed);
    assert!(
        said.contains("it lacks the kernel's nft_masq driver, for the machines' way out, which this kernel is built to load as a module whose file is not installed for it (CONFIG_NFT_MASQ=m, and modinfo finds no nft_masq) ("),
        "{said}"
    );
    assert!(!said.contains("geneve"), "{said}");
}

#[test]
fn what_only_an_endpoint_uses_is_asked_of_a_worker_with_one_alone() {
    let config = without(&["VXLAN", "NFT_FIB_INET"]);
    let (passed, said, _) = judged(Some(&config), &[], false);
    assert!(passed && said.is_empty(), "{said}");
    let (passed, said, _) = judged(Some(&config), &[], true);
    assert!(!passed);
    assert!(
        said.contains("the kernel's vxlan driver, for the tunnel to the fabric,")
            && said.contains("the kernel's nft_fib_inet driver, for the fabric's boundary,"),
        "{said}"
    );
}

#[test]
fn the_bpf_programs_and_their_links_are_the_kernel_s_own_or_not_at_all() {
    let (passed, said, asked) = judged(
        Some(&without(&["BPF_SYSCALL", "NET_XGRESS"])),
        &["-"],
        false,
    );
    assert!(!passed);
    assert!(
        said.contains("it lacks a kernel built with CONFIG_BPF_SYSCALL, for the BPF programs of the worker's network; a kernel built with CONFIG_NET_XGRESS, for tc's links (tcx) the worker's programs are attached by ("),
        "{said}"
    );
    assert_eq!(asked, "", "no module is looked for: neither can be one");
}

#[test]
fn with_no_configuration_to_read_nothing_is_said_here_as_the_module_s_check_refuses_the_host() {
    let (passed, said, asked) = judged(None, &[], true);
    assert!(passed && said.is_empty() && asked.is_empty(), "{said}");
}

#[test]
fn only_a_worker_s_preflight_asks_for_the_drivers_and_with_the_module_s_check_beside_it() {
    let worker = crate::up::kernel_check("r2", true, false);
    assert!(worker.contains(
        "worker_drivers \"$running\" \"\" || lacks=1\nmodule_buildable \"$running\" || lacks=1\n"
    ));
    assert!(
        crate::up::kernel_check("r2", true, true)
            .contains("worker_drivers \"$running\" \"1\" || lacks=1")
    );
    for role in ["control", "ingress"] {
        let check = crate::up::host_check("r2", &[]) + &crate::up::packages_check(role);
        assert!(
            !check.contains("worker_drivers") && !check.contains("modinfo"),
            "{role}: {check}"
        );
    }
}
