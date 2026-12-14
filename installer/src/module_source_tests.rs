use std::path::Path;
use std::process::Command;

use tempfile::TempDir;

const INSTALL_NODE: &str = include_str!("../node/install-node.sh");
const SOURCE: &str = "5ce5ce5ce5ce5ce5ce5ce5ce5ce5ce5ce5ce5ce5ce5ce5ce5ce5ce5ce5ce5ce5c";

fn install_node_function(name: &str) -> &'static str {
    let start = INSTALL_NODE
        .find(&format!("\n{name}() {{"))
        .unwrap_or_else(|| panic!("install-node.sh has {name}"))
        + 1;
    let end = start
        + INSTALL_NODE[start..]
            .find("\n}\n")
            .unwrap_or_else(|| panic!("{name} ends"))
        + 3;
    &INSTALL_NODE[start..end]
}

fn sha256(bytes: &[u8]) -> String {
    crate::up::sha256_hex(std::str::from_utf8(bytes).expect("a module of text"))
}

#[test]
fn the_record_of_modules_built_ahead_of_time_gets_each_line_once() {
    let note = |record: &Path, file: &Path| {
        let output = Command::new("bash")
            .arg("-c")
            .arg(format!(
                "set -euo pipefail\nmodule_sources='{}'\n{}\nnote_module_source '{}' {SOURCE} 6.17.0-42-generic\n",
                record.display(),
                install_node_function("note_module_source"),
                file.display()
            ))
            .output()
            .expect("bash runs");
        assert!(output.status.success(), "{output:?}");
    };
    let dir = TempDir::new().expect("temp dir");
    let record = dir.path().join("lib/sources");
    let file = dir.path().join("virtax_host.ko");
    std::fs::write(&file, b"new").expect("a module");
    note(&record, &file);
    note(&record, &file);
    assert_eq!(
        std::fs::read_to_string(&record).expect("the record"),
        format!("{} {SOURCE} 6.17.0-42-generic\n", sha256(b"new"))
    );
}

/// What the worker preflight says on a host that runs `running`, a kernel the
/// release `r2` has no module built for but whose package it carries: the
/// kernel's configuration says gcc `gcc_major` built it, apt can install the
/// packages in `apt`, and the host has the compilers in `here`, each of its
/// major version.
fn preflight_package(
    running: &str,
    gcc_major: u32,
    apt: &[&str],
    here: &[(&str, u32)],
) -> (bool, String) {
    preflight_package_with(
        running,
        &format!(
            "CONFIG_CC_VERSION_TEXT=\"x86_64-linux-gnu-gcc-{gcc_major} (Ubuntu) {gcc_major}.2.0\"\nCONFIG_GCC_VERSION={gcc_major}0200\nCONFIG_CC_IS_GCC=y\n"
        ),
        apt,
        here,
        None,
        "3.2.2-1ubuntu1",
    )
}

/// As [`preflight_package`], with the kernel's configuration `config`, dkms
/// installed at `dkms_installed` (none: not installed) and apt's candidate
/// for it `dkms_candidate`.
fn preflight_package_with(
    running: &str,
    config: &str,
    apt: &[&str],
    here: &[(&str, u32)],
    dkms_installed: Option<&str>,
    dkms_candidate: &str,
) -> (bool, String) {
    let (ok, said, _) = preflight_package_reaching(
        running,
        config,
        apt,
        here,
        dkms_installed,
        dkms_candidate,
        Archive::Answers,
    );
    (ok, said)
}

/// What apt says of the distribution's archive in a preflight run.
#[derive(Clone, Copy)]
enum Archive {
    /// apt prints where it would fetch from (two places), and both answer.
    Answers,
    /// No place answers apt's downloader.
    Silent,
    /// The first place answers; the second (security.…) does not.
    SecondSilent,
    /// apt cannot say where it would fetch from (a held lock).
    AptCannotSay,
    /// apt has everything in its cache, so it prints nothing.
    NothingToFetch,
}

/// As [`preflight_package_with`], with the distribution's archive as
/// `archive` says; also what apt's downloader was asked for.
fn preflight_package_reaching(
    running: &str,
    config: &str,
    apt: &[&str],
    here: &[(&str, u32)],
    dkms_installed: Option<&str>,
    dkms_candidate: &str,
    archive: Archive,
) -> (bool, String, Vec<String>) {
    let dir = TempDir::new().expect("temp dir");
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).expect("bin dir");
    std::fs::write(dir.path().join("config"), config).expect("the kernel's configuration");
    let candidates = apt
        .iter()
        .map(|package| format!("'{package}') echo '  Candidate: 1.0' ;;"))
        .collect::<Vec<_>>()
        .join("\n");
    crate::stubs::executable(
        &bin.join("apt-cache"),
        &format!(
            "#!/bin/sh\ncase \"$2\" in\n{candidates}\n'dkms') echo '  Candidate: {dkms_candidate}' ;;\n*) echo '  Candidate: (none)' ;;\nesac\n"
        ),
    );
    crate::stubs::executable(
        &bin.join("dpkg-query"),
        &dkms_installed.map_or("#!/bin/sh\nexit 1\n".to_owned(), |version| {
            format!("#!/bin/sh\necho {version}\n")
        }),
    );
    for (command, major) in here {
        crate::stubs::executable(
            &bin.join(command),
            &format!("#!/bin/sh\necho {major}.2.0\n"),
        );
    }
    let asked = dir.path().join("asked");
    let uris = "'http://archive.ubuntu.example/ubuntu/pool/main/g/gcc-15/gcc-15.deb' gcc-15.deb 20000000 SHA256:00\n'http://archive.ubuntu.example/ubuntu/pool/main/l/linux/linux-headers.deb' linux-headers.deb 3000000 SHA256:00\n'http://security.ubuntu.example/ubuntu/pool/main/d/dkms/dkms.deb' dkms.deb 90000 SHA256:00";
    let apt_get = match archive {
        Archive::AptCannotSay => "#!/bin/sh\necho 'E: Could not get lock /var/lib/dpkg/lock-frontend. It is held by process 4242 (apt-get)'\nexit 100\n".to_owned(),
        Archive::NothingToFetch => "#!/bin/sh\nexit 0\n".to_owned(),
        _ => {
            std::fs::write(dir.path().join("uris"), format!("{uris}\n")).expect("apt's lines");
            format!("#!/bin/sh\ncat {}\n", dir.path().join("uris").display())
        }
    };
    crate::stubs::executable(&bin.join("apt-get"), &apt_get);
    let refused = match archive {
        Archive::Silent => "*",
        Archive::SecondSilent => "http://security.*",
        _ => "nothing-is-refused",
    };
    crate::stubs::executable(
        &bin.join("apt-helper"),
        &format!(
            "#!/bin/sh\necho \"$2\" >> {asked}\ncase \"$2\" in\n{refused}) echo \"E: Failed to fetch $2  Could not connect to the archive\"; exit 100 ;;\nesac\n: > \"$3\"\n",
            asked = asked.display()
        ),
    );
    let script = crate::up::kernel_check(
        "r2",
        &["6.17.0-42-generic".to_owned()],
        &std::collections::BTreeMap::new(),
        true,
    )
    .replace(
        "/lib/modules/$running/build/include/config/auto.conf",
        &dir.path().join("no-headers").display().to_string(),
    )
    .replace(
        "/boot/config-$running",
        &dir.path().join("config").display().to_string(),
    )
    .replace(
        "/usr/lib/apt/apt-helper",
        &bin.join("apt-helper").display().to_string(),
    );
    let output = Command::new("sh")
        .arg("-c")
        .arg(format!("set -eu\nuname() {{ echo {running}; }}\n{script}"))
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .output()
        .expect("sh runs");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        std::fs::read_to_string(&asked)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect(),
    )
}

#[test]
fn a_kernel_the_module_can_be_built_for_passes_the_preflight() {
    let (ok, said) = preflight_package(
        "7.0.0-44-generic-other",
        15,
        &["linux-headers-7.0.0-44-generic-other", "gcc-15"],
        &[],
    );
    assert!(ok, "{said}");
}

#[test]
fn a_kernel_whose_headers_or_compiler_cannot_be_had_is_refused_in_words_that_name_them() {
    let (ok, said) = preflight_package("7.0.0-44-generic-other", 15, &["gcc-15"], &[]);
    assert!(!ok);
    assert_eq!(
        said,
        "this host runs kernel 7.0.0-44-generic-other, which release r2 has no host module built for, and the module cannot be built here: it lacks the kernel's headers (linux-headers-7.0.0-44-generic-other, which apt does not have)"
    );
    let (ok, said) = preflight_package(
        "7.0.0-44-generic-other",
        15,
        &["linux-headers-7.0.0-44-generic-other", "gcc-13"],
        &[("gcc", 13)],
    );
    assert!(!ok, "a gcc of another major version is never taken");
    assert!(
        said.ends_with("it lacks gcc 15, which built the kernel (gcc-15, which apt does not have)"),
        "{said}"
    );
    let (ok, _) = preflight_package(
        "7.0.0-44-generic-other",
        15,
        &["linux-headers-7.0.0-44-generic-other"],
        &[("gcc-15", 15)],
    );
    assert!(ok, "the kernel's own gcc here is enough");
}

#[test]
fn a_kernel_below_6_17_is_refused_though_the_release_carries_the_package() {
    let (ok, said) = preflight_package(
        "6.8.0-147-generic",
        13,
        &["linux-headers-6.8.0-147-generic"],
        &[],
    );
    assert!(!ok);
    assert_eq!(
        said,
        "this host runs kernel 6.8.0-147-generic, and the host module needs 6.17 or later"
    );
}

const GCC13: &str = "x86_64-linux-gnu-gcc-13 (Ubuntu 13.3.0-6ubuntu2~24.04.1) 13.3.0";
const GCC15: &str = "x86_64-linux-gnu-gcc (Ubuntu 15.2.0-16ubuntu1) 15.2.0";

/// What install-node.sh's `kernel_compiler` says of kernel `kernel` on a host
/// that runs 7.0.0-44-generic, with `/boot/config-<kernel>` holding `config`
/// (none: not there) and /proc/version saying `proc_version`.
fn kernel_compiler(kernel: &str, config: Option<&str>, proc_version: &str) -> String {
    let dir = TempDir::new().expect("temp dir");
    if let Some(config) = config {
        std::fs::write(dir.path().join(format!("config-{kernel}")), config).expect("a config");
    }
    std::fs::write(dir.path().join("version"), proc_version).expect("/proc/version");
    let function = install_node_function("kernel_compiler")
        .replace("/boot/", &format!("{}/", dir.path().display()))
        .replace(
            "/lib/modules/",
            &format!("{}/modules/", dir.path().display()),
        )
        .replace(
            "/proc/version",
            &dir.path().join("version").display().to_string(),
        );
    let output = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "set -eu\nuname() {{ echo 7.0.0-44-generic; }}\n{function}\nkernel_compiler {kernel}\n"
        ))
        .output()
        .expect("sh runs");
    assert!(output.status.success(), "{output:?}");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

#[test]
fn a_kernels_compiler_is_read_from_its_config_or_else_from_what_the_running_kernel_says() {
    let proc_version = format!(
        "Linux version 7.0.0-44-generic (buildd@lcy02-amd64-001) ({GCC15}, GNU ld (GNU Binutils for Ubuntu) 2.45) #44-Ubuntu SMP PREEMPT_DYNAMIC Thu Nov  5 2026\n"
    );
    assert_eq!(
        kernel_compiler(
            "7.0.0-44-generic",
            Some(&format!(
                "CONFIG_CC_IS_GCC=y\nCONFIG_CC_VERSION_TEXT=\"{GCC13}\"\n"
            )),
            &proc_version
        ),
        GCC13
    );
    assert_eq!(
        kernel_compiler("7.0.0-44-generic", None, &proc_version),
        GCC15
    );
    assert_eq!(
        kernel_compiler("6.17.0-42-generic", None, &proc_version),
        "",
        "another kernel than the running one without its config says nothing"
    );
}

/// What the worker preflight says on a host running Ubuntu's 7.0.0-44-generic
/// built by `host` when release `r2` carries a module for that name built
/// against a kernel built by `release`, with the module's package or without.
fn preflight_compiler(host: &str, release: &str, package: bool) -> (bool, String) {
    let dir = TempDir::new().expect("temp dir");
    std::fs::write(
        dir.path().join("config-7.0.0-44-generic"),
        format!("CONFIG_CC_VERSION_TEXT=\"{host}\"\nCONFIG_GCC_VERSION=150200\n"),
    )
    .expect("the host kernel's config");
    let compilers =
        std::collections::BTreeMap::from([("7.0.0-44-generic".to_owned(), release.to_owned())]);
    let script =
        crate::up::kernel_check("r2", &["7.0.0-44-generic".to_owned()], &compilers, package)
            .replace("/boot/", &format!("{}/", dir.path().display()))
            .replace(
                "/lib/modules/",
                &format!("{}/modules/", dir.path().display()),
            );
    let output = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "set -eu\nuname() {{ echo 7.0.0-44-generic; }}\napt_has() {{ return 1; }}\n{script}"
        ))
        .output()
        .expect("sh runs");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    )
}

#[test]
fn a_kernel_of_a_listed_name_built_by_the_same_compiler_takes_the_releases_module() {
    let (ok, said) = preflight_compiler(GCC13, GCC13, false);
    assert!(ok, "{said}");
}

#[test]
fn a_kernel_of_a_listed_name_built_by_another_compiler_is_not_given_the_releases_module() {
    let (ok, said) = preflight_compiler(GCC15, GCC13, false);
    assert!(!ok, "without the package it is refused");
    assert_eq!(
        said,
        format!(
            "this host runs kernel 7.0.0-44-generic built by {GCC15}, and release r2 has the host module for 7.0.0-44-generic only as built by {GCC13}"
        )
    );
    let (ok, said) = preflight_compiler(GCC15, GCC13, true);
    assert!(
        !ok,
        "with the package it must be buildable here, which it is not: {said}"
    );
    assert!(
        said.starts_with(
            "this host runs kernel 7.0.0-44-generic, which release r2 has no host module built for, and the module cannot be built here"
        ),
        "{said}"
    );
}

/// What install-node.sh's `prebuilt_compiler_fits` answers for kernel
/// 7.0.0-44-generic built by `host` when the release's manifest says
/// `compilers` (the JSON of `kernel_compilers`, or none).
fn prebuilt_fits(host: &str, compilers: Option<&str>) -> bool {
    let dir = TempDir::new().expect("temp dir");
    std::fs::write(
        dir.path().join("manifest.json"),
        format!(
            "{{\"version\": \"r2\"{}}}",
            compilers.map_or(String::new(), |json| format!(
                ", \"kernel_compilers\": {json}"
            ))
        ),
    )
    .expect("a manifest");
    std::fs::write(
        dir.path().join("config-7.0.0-44-generic"),
        format!("CONFIG_CC_VERSION_TEXT=\"{host}\"\n"),
    )
    .expect("a config");
    let functions = [
        "kernel_compiler",
        "release_kernel_compiler",
        "prebuilt_compiler_fits",
    ]
    .map(|name| {
        install_node_function(name).replace("/boot/", &format!("{}/", dir.path().display()))
    })
    .join("\n");
    Command::new("bash")
        .arg("-c")
        .arg(format!(
            "set -euo pipefail\nscratch='{}'\nuname() {{ echo 7.0.0-44-generic; }}\n{functions}\nprebuilt_compiler_fits 7.0.0-44-generic\n",
            dir.path().display()
        ))
        .status()
        .expect("bash runs")
        .success()
}

#[test]
fn the_installer_gives_the_releases_module_only_to_a_kernel_built_by_the_same_compiler() {
    let said = format!("{{\"7.0.0-44-generic\": \"{GCC13}\"}}");
    assert!(prebuilt_fits(GCC13, Some(&said)));
    assert!(
        !prebuilt_fits(GCC15, Some(&said)),
        "Ubuntu 26.04's kernel of 24.04's name"
    );
    assert!(
        prebuilt_fits(GCC15, None),
        "a release that names no compiler is taken at the kernel's name, as before"
    );
}

#[test]
fn dkms_counts_installed_or_from_apt_and_the_refusal_names_both() {
    let gcc15 = "CONFIG_CC_VERSION_TEXT=\"gcc-15 (Ubuntu) 15.2.0\"\nCONFIG_GCC_VERSION=150200\nCONFIG_CC_IS_GCC=y\n";
    let apt = ["linux-headers-7.0.0-44-generic-other", "gcc-15"];
    let (ok, said) = preflight_package_with(
        "7.0.0-44-generic-other",
        gcc15,
        &apt,
        &[],
        Some("3.0.6-1"),
        "3.2.2-1ubuntu1",
    );
    assert!(ok, "an older dkms installed and a newer one in apt: {said}");
    let (ok, said) = preflight_package_with(
        "7.0.0-44-generic-other",
        gcc15,
        &apt,
        &[],
        Some("3.0.6-1"),
        "3.0.6-1",
    );
    assert!(!ok);
    assert!(
        said.ends_with("it lacks dkms 3.0.11 or later (installed: 3.0.6-1; apt has: 3.0.6-1)"),
        "{said}"
    );
}

#[test]
fn a_kernel_built_by_clang_is_refused_until_the_package_is_tried_with_one() {
    let (ok, said) = preflight_package_with(
        "7.0.0-44-generic-other",
        "CONFIG_CC_VERSION_TEXT=\"clang version 21.1.0\"\nCONFIG_CC_IS_CLANG=y\nCONFIG_CLANG_VERSION=210100\n",
        &["linux-headers-7.0.0-44-generic-other", "clang-21"],
        &[],
        None,
        "3.2.2-1ubuntu1",
    );
    assert!(!ok);
    assert!(
        said.ends_with("it lacks a kernel built by gcc (this one was built by clang, which the host module's package is not yet tried with)"),
        "{said}"
    );
}

#[test]
fn a_host_whose_archive_does_not_answer_apt_is_refused_before_anything_is_changed() {
    let gcc15 = "CONFIG_CC_VERSION_TEXT=\"gcc-15 (Ubuntu) 15.2.0\"\nCONFIG_GCC_VERSION=150200\nCONFIG_CC_IS_GCC=y\n";
    let apt = ["linux-headers-7.0.0-44-generic-other", "gcc-15"];
    let run = |archive| {
        preflight_package_reaching(
            "7.0.0-44-generic-other",
            gcc15,
            &apt,
            &[],
            None,
            "3.2.2-1ubuntu1",
            archive,
        )
    };
    let lacks = "this host runs kernel 7.0.0-44-generic-other, which release r2 has no host module built for, and the module cannot be built here: it lacks ";
    let (ok, said, asked) = run(Archive::Answers);
    assert!(ok, "{said}");
    assert_eq!(
        asked,
        [
            "http://archive.ubuntu.example/ubuntu/pool/main/l/linux/linux-headers.deb",
            "http://security.ubuntu.example/ubuntu/pool/main/d/dkms/dkms.deb",
        ],
        "each place once (by place), for its smallest file"
    );
    let (ok, said, _) = run(Archive::Silent);
    assert!(!ok);
    assert_eq!(
        said,
        format!(
            "{lacks}its distribution's archive, which does not answer apt (http://archive.ubuntu.example/ubuntu: Failed to fetch http://archive.ubuntu.example/ubuntu/pool/main/l/linux/linux-headers.deb  Could not connect to the archive; http://security.ubuntu.example/ubuntu: Failed to fetch http://security.ubuntu.example/ubuntu/pool/main/d/dkms/dkms.deb  Could not connect to the archive), from which it would get linux-headers-7.0.0-44-generic-other gcc-15 dkms"
        )
    );
    let (ok, said, _) = run(Archive::SecondSilent);
    assert!(!ok, "a second place that does not answer is found too");
    assert!(
        said.contains(
            "does not answer apt (http://security.ubuntu.example/ubuntu: Failed to fetch"
        ) && !said.contains("(http://archive.ubuntu.example"),
        "{said}"
    );
    let (ok, said, _) = run(Archive::AptCannotSay);
    assert!(!ok);
    assert_eq!(
        said,
        format!(
            "{lacks}an apt that can say where it would get linux-headers-7.0.0-44-generic-other gcc-15 dkms (it says: Could not get lock /var/lib/dpkg/lock-frontend. It is held by process 4242 (apt-get))"
        )
    );
    let (ok, said, asked) = run(Archive::NothingToFetch);
    assert!(ok, "apt has it all already: {said}");
    assert!(asked.is_empty());
}
