use std::path::Path;
use std::process::Command;

use tempfile::TempDir;

const INSTALL_NODE: &str = include_str!("../node/install-node.sh");
const NOTHING_HELD: &str = "held\\t\\nregions\\t0\\ntaps\\t\\n";
const SOURCE: &str = "5ce5ce5ce5ce5ce5ce5ce5ce5ce5ce5ce5ce5ce5ce5ce5ce5ce5ce5ce5ce5ce5c";
const OTHER: &str = "07e707e707e707e707e707e707e707e707e707e707e707e707e707e707e707e7";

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

/// The loaded host module, as the host tells it: the file the kernel would
/// load (`modinfo -n`), whether that file is the one loaded (their
/// srcversions), the source the file says (`virtax_source`, none for a module
/// built ahead of time) and whether the installer recorded the file's source.
struct Loaded {
    bytes: &'static [u8],
    same_srcversion: bool,
    says: Option<&'static str>,
    recorded: Option<&'static str>,
}

/// What a run of `install_host_module` came to.
struct Ran {
    ok: bool,
    calls: Vec<String>,
    installed: Vec<u8>,
    record: String,
    said: String,
}

fn sha256(bytes: &[u8]) -> String {
    crate::up::sha256_hex(std::str::from_utf8(bytes).expect("a module of text"))
}

/// Runs install-node.sh's `install_host_module` for the release's module,
/// bytes `b"new"` built from `source`, over the module `loaded`, installed in
/// extra/ as `b"old"`; every command that changes the host only records that
/// it was called, and a loaded module that holds nothing can be swapped.
fn install(loaded: &Loaded, source: &str) -> Ran {
    install_beside(loaded, source, false)
}

/// As [`install`], with the package of the module's source installed on the
/// host or not.
fn install_beside(loaded: &Loaded, source: &str, package_installed: bool) -> Ran {
    let dir = TempDir::new().expect("temp dir");
    let path = |name: &str| dir.path().join(name);
    let bin = path("bin");
    std::fs::create_dir_all(&bin).expect("bin dir");
    std::fs::create_dir_all(path("programs")).expect("programs dir");
    std::fs::write(path("programs/virtax-worker"), "old").expect("the worker's program");
    std::fs::write(path("programs/virtax-worker.service"), "old").expect("the worker's unit");
    std::fs::write(path("installed.ko"), b"old").expect("the installed module");
    std::fs::write(path("new.ko"), b"new").expect("the release's module");
    std::fs::write(path("loaded.ko"), loaded.bytes).expect("the loaded module's file");
    std::fs::write(path("modules"), "virtax_host 1 0 - Live 0x0\n").expect("loaded modules");
    std::fs::write(path("srcversion"), "LOADEDSRCVERSION\n").expect("the loaded srcversion");
    if let Some(recorded) = loaded.recorded {
        std::fs::write(
            path("sources"),
            format!("{} {recorded} 6.17.0-42-generic\n", sha256(loaded.bytes)),
        )
        .expect("the record");
    }
    let calls = path("calls").display().to_string();
    let file_srcversion = if loaded.same_srcversion {
        "LOADEDSRCVERSION"
    } else {
        "ANOTHERSRCVERSION"
    };
    let modinfo = format!(
        "case \"$1 $2\" in\n\
         '-n virtax_host') echo {loaded_file} ;;\n\
         '-F vermagic') echo 6.17.0-42-generic ;;\n\
         '-F parm') ;;\n\
         '-F srcversion') echo {file_srcversion} ;;\n\
         '-F virtax_source') echo '{says}' ;;\n\
         *) exit 1 ;;\n\
         esac\n",
        loaded_file = path("loaded.ko").display(),
        says = loaded.says.unwrap_or(""),
    );
    for (name, body) in [
        ("modinfo", modinfo),
        ("uname", "echo 6.17.0-42-generic\n".to_owned()),
        ("systemctl", format!("echo \"systemctl $*\" >> {calls}\n")),
        ("depmod", format!("echo \"depmod $*\" >> {calls}\n")),
        (
            "dpkg",
            format!("exit {}\n", if package_installed { 0 } else { 1 }),
        ),
        ("apt-get", format!("echo \"apt-get $*\" >> {calls}\n")),
        (
            "rmmod",
            format!(
                "echo \"rmmod $*\" >> {calls}\n: > {}\n",
                path("modules").display()
            ),
        ),
        (
            "modprobe",
            format!(
                "echo \"modprobe $*\" >> {calls}\necho 'virtax_host 1 0 - Live 0x0' > {}\n",
                path("modules").display()
            ),
        ),
    ] {
        crate::stubs::executable(&bin.join(name), &format!("#!/bin/sh\n{body}"));
    }
    let here = |text: &str| {
        text.replace("/sbin/", "")
            .replace(
                "/lib/modules/$running/extra/virtax_host.ko",
                &path("installed.ko").display().to_string(),
            )
            .replace(
                "/lib/modules/$(uname -r)/extra/virtax_host.ko",
                &path("installed.ko").display().to_string(),
            )
            .replace("/proc/modules", &path("modules").display().to_string())
            .replace(
                "/sys/module/virtax_host/srcversion",
                &path("srcversion").display().to_string(),
            )
            .replace(
                "/etc/modules-load.d/virtax.conf",
                &path("virtax.conf").display().to_string(),
            )
    };
    let functions = [
        "holds_nothing",
        "end_spare_vmms",
        "keep_worker_programs",
        "put_back_worker_programs",
        "put_whole",
        "put_text",
        "modules_whole",
        "swap_put_back",
        "loaded_module_source",
        "module_kept_for_source",
        "note_module_source",
        "module_swap_holds",
        "module_swap_refused",
        "drop_module_package",
        "install_host_module",
    ]
    .map(|name| here(install_node_function(name)))
    .join("\n");
    let script = format!(
        "set -euo pipefail\nversion=r2\nscratch='{scratch}'\nmodule_sources='{sources}'\nrestart_storage=0\nrestart_worker=0\ndaemon_reload=0\nswap_armed=0\nswap_dest=''\nswap_before=''\nswap_old_file=''\nswap_new_loaded=0\nprograms_down=0\nsay() {{ echo \"$*\" >&2; }}\nworker_holds() {{ printf '{NOTHING_HELD}'; }}\nmodule_holds() {{ echo '0 0 0'; }}\nvmms_left() {{ return 1; }}\nworker_program_files() {{ printf '%s\\n' \"$scratch/programs/virtax-worker\" \"$scratch/programs/virtax-worker.service\"; }}\n{functions}\ntrap swap_put_back EXIT\ninstall_host_module '{module}' '{source}'\nswap_armed=0\nprograms_down=0\n",
        scratch = dir.path().display(),
        sources = path("sources").display(),
        module = path("new.ko").display(),
    );
    let output = Command::new("bash")
        .arg("-c")
        .arg(script)
        .env(
            "PATH",
            format!(
                "{}:{}",
                bin.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .output()
        .expect("bash runs");
    let read = |name: &str| std::fs::read_to_string(path(name)).unwrap_or_default();
    Ran {
        ok: output.status.success(),
        calls: read("calls").lines().map(str::to_owned).collect(),
        installed: std::fs::read(path("installed.ko")).expect("the installed module"),
        record: read("sources"),
        said: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn unloaded(calls: &[String]) -> bool {
    calls.iter().any(|call| call.starts_with("rmmod "))
}

fn recorded_new(record: &str) -> bool {
    record.contains(&format!("{} {SOURCE} 6.17.0-42-generic", sha256(b"new")))
}

#[test]
fn a_loaded_module_built_from_the_releases_source_stays_loaded_and_the_releases_file_is_put_for_its_next_load()
 {
    let ran = install(
        &Loaded {
            bytes: b"old",
            same_srcversion: true,
            says: None,
            recorded: Some(SOURCE),
        },
        SOURCE,
    );
    assert!(ran.ok, "{}", ran.said);
    assert!(
        !unloaded(&ran.calls),
        "nothing is unloaded: {:?}",
        ran.calls
    );
    assert!(
        !ran.calls.iter().any(|call| call.starts_with("systemctl ")),
        "no worker is stopped: {:?}",
        ran.calls
    );
    assert_eq!(ran.installed, b"new", "the release's file is in place");
    assert!(
        ran.calls.iter().any(|call| call.starts_with("depmod ")),
        "{:?}",
        ran.calls
    );
    assert!(recorded_new(&ran.record), "{}", ran.record);
}

#[test]
fn a_loaded_module_dkms_built_from_the_same_source_stays_loaded_for_the_releases_prebuilt_one() {
    let ran = install(
        &Loaded {
            bytes: b"built by dkms",
            same_srcversion: true,
            says: Some(SOURCE),
            recorded: None,
        },
        SOURCE,
    );
    assert!(ran.ok, "{}", ran.said);
    assert!(
        !unloaded(&ran.calls),
        "nothing is unloaded: {:?}",
        ran.calls
    );
    assert_eq!(
        ran.installed, b"new",
        "the release's file is in place for the next load"
    );
    assert!(recorded_new(&ran.record), "{}", ran.record);
}

#[test]
fn a_loaded_module_of_another_source_is_swapped() {
    for loaded in [
        Loaded {
            bytes: b"old",
            same_srcversion: true,
            says: None,
            recorded: Some(OTHER),
        },
        Loaded {
            bytes: b"built by dkms",
            same_srcversion: true,
            says: Some(OTHER),
            recorded: None,
        },
    ] {
        let ran = install(&loaded, SOURCE);
        assert!(ran.ok, "{}", ran.said);
        assert_eq!(
            ran.calls
                .iter()
                .filter(|call| !call.starts_with("depmod "))
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec![
                "systemctl stop virtax-worker.service virtax-storage.service",
                "systemctl kill --kill-who=all --signal=SIGTERM virtax-worker.service",
                "rmmod virtax_host",
                "modprobe virtax_host",
            ]
        );
        assert_eq!(ran.installed, b"new");
        assert!(recorded_new(&ran.record), "{}", ran.record);
    }
}

#[test]
fn a_loaded_module_whose_source_cannot_be_told_counts_as_another_and_is_swapped() {
    for loaded in [
        Loaded {
            bytes: b"old",
            same_srcversion: true,
            says: None,
            recorded: None,
        },
        Loaded {
            bytes: b"built by dkms",
            same_srcversion: false,
            says: Some(SOURCE),
            recorded: None,
        },
    ] {
        let ran = install(&loaded, SOURCE);
        assert!(ran.ok, "{}", ran.said);
        assert!(unloaded(&ran.calls), "it is swapped: {:?}", ran.calls);
        assert_eq!(ran.installed, b"new");
    }
    let ran = install(
        &Loaded {
            bytes: b"old",
            same_srcversion: true,
            says: None,
            recorded: Some(SOURCE),
        },
        "",
    );
    assert!(
        unloaded(&ran.calls),
        "a release that names no source swaps: {:?}",
        ran.calls
    );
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
    let dir = TempDir::new().expect("temp dir");
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).expect("bin dir");
    std::fs::write(
        dir.path().join("config"),
        format!(
            "CONFIG_CC_VERSION_TEXT=\"x86_64-linux-gnu-gcc-{gcc_major} (Ubuntu) {gcc_major}.2.0\"\nCONFIG_GCC_VERSION={gcc_major}0200\nCONFIG_CC_IS_GCC=y\n"
        ),
    )
    .expect("the kernel's configuration");
    let candidates = apt
        .iter()
        .map(|package| format!("'{package}') echo '  Candidate: 1.0' ;;"))
        .collect::<Vec<_>>()
        .join("\n");
    crate::stubs::executable(
        &bin.join("apt-cache"),
        &format!(
            "#!/bin/sh\ncase \"$2\" in\n{candidates}\n'dkms') echo '  Candidate: 3.2.2-1ubuntu1' ;;\n*) echo '  Candidate: (none)' ;;\nesac\n"
        ),
    );
    crate::stubs::executable(&bin.join("dpkg-query"), "#!/bin/sh\nexit 1\n");
    for (command, major) in here {
        crate::stubs::executable(
            &bin.join(command),
            &format!("#!/bin/sh\necho {major}.2.0\n"),
        );
    }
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

#[test]
fn the_releases_own_module_on_a_host_with_the_package_removes_the_package_once_its_file_is_in_place()
 {
    let kept = install_beside(
        &Loaded {
            bytes: b"built by dkms",
            same_srcversion: true,
            says: Some(SOURCE),
            recorded: None,
        },
        SOURCE,
        true,
    );
    assert!(kept.ok, "{}", kept.said);
    assert_eq!(kept.installed, b"new");
    assert!(!unloaded(&kept.calls), "{:?}", kept.calls);
    assert!(
        kept.calls
            .iter()
            .any(|call| call == "apt-get purge -y -qq virtax-host-dkms"),
        "{:?}",
        kept.calls
    );
    let swapped = install_beside(
        &Loaded {
            bytes: b"built by dkms",
            same_srcversion: true,
            says: Some(OTHER),
            recorded: None,
        },
        SOURCE,
        true,
    );
    assert!(swapped.ok, "{}", swapped.said);
    assert_eq!(
        swapped
            .calls
            .iter()
            .filter(|call| !call.starts_with("depmod ") && !call.starts_with("systemctl "))
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec![
            "rmmod virtax_host",
            "apt-get purge -y -qq virtax-host-dkms",
            "modprobe virtax_host",
        ],
        "the package goes after the release's file is in place and before the module is loaded, so that modprobe takes the release's"
    );
}

#[test]
fn without_the_package_nothing_is_removed() {
    let ran = install(
        &Loaded {
            bytes: b"old",
            same_srcversion: true,
            says: None,
            recorded: Some(OTHER),
        },
        SOURCE,
    );
    assert!(
        !ran.calls.iter().any(|call| call.starts_with("apt-get ")),
        "{:?}",
        ran.calls
    );
}

/// What a run of `install_package_module` came to: the calls that change the
/// host, and whether extra/'s module built ahead of time is still there.
struct Packaged {
    ok: bool,
    calls: Vec<String>,
    prebuilt_left: bool,
    said: String,
}

/// Runs install-node.sh's `install_package_module` for release `r2`'s package
/// of source `SOURCE`, already installed and built by DKMS for the running
/// kernel, on a host where extra/ holds a module built ahead of time by an
/// earlier release, loaded (`loaded_says` its source, as the record has it)
/// or not loaded.
fn install_package(loaded_says: Option<&str>) -> Packaged {
    let dir = TempDir::new().expect("temp dir");
    let path = |name: &str| dir.path().join(name);
    let bin = path("bin");
    std::fs::create_dir_all(&bin).expect("bin dir");
    std::fs::create_dir_all(path("programs")).expect("programs dir");
    std::fs::write(path("extra.ko"), b"prebuilt").expect("extra/'s module");
    std::fs::write(path("dkms.ko"), b"built by dkms").expect("DKMS's module");
    std::fs::write(path("auto.conf"), "CONFIG_CC_IS_GCC=y\n").expect("the headers");
    std::fs::write(
        path("modules"),
        if loaded_says.is_some() {
            "virtax_host 1 0 - Live 0x0\n"
        } else {
            ""
        },
    )
    .expect("loaded modules");
    std::fs::write(path("srcversion"), "S\n").expect("srcversion");
    if let Some(says) = loaded_says {
        std::fs::write(
            path("sources"),
            format!("{} {says} 6.17.0-42-generic\n", sha256(b"prebuilt")),
        )
        .expect("the record");
    }
    let calls = path("calls").display().to_string();
    let modinfo = format!(
        "case \"$*\" in\n\
         '-k 6.17.0-42-generic -n virtax_host') echo {dkms} ;;\n\
         '-n virtax_host') echo {extra} ;;\n\
         \"-F virtax_source {dkms}\") echo {SOURCE} ;;\n\
         '-F srcversion '*) echo S ;;\n\
         '-F parm '*) ;;\n\
         *) ;;\n\
         esac\n",
        dkms = path("dkms.ko").display(),
        extra = path("extra.ko").display(),
    );
    for (name, body) in [
        ("modinfo", modinfo),
        ("uname", "echo 6.17.0-42-generic\n".to_owned()),
        ("dpkg-query", "echo 0.2.0\n".to_owned()),
        ("dpkg-deb", "echo 0.2.0\n".to_owned()),
        ("apt-get", format!("echo \"apt-get $*\" >> {calls}\n")),
        ("systemctl", format!("echo \"systemctl $*\" >> {calls}\n")),
        ("depmod", format!("echo \"depmod $*\" >> {calls}\n")),
        (
            "rmmod",
            format!(
                "echo \"rmmod $*\" >> {calls}\n: > {}\n",
                path("modules").display()
            ),
        ),
        (
            "modprobe",
            format!(
                "echo \"modprobe $*\" >> {calls}\necho 'virtax_host 1 0 - Live 0x0' > {}\n",
                path("modules").display()
            ),
        ),
    ] {
        crate::stubs::executable(&bin.join(name), &format!("#!/bin/sh\n{body}"));
    }
    let here = |text: &str| {
        text.replace("/sbin/", "")
            .replace(
                "/lib/modules/$running/build/include/config/auto.conf",
                &path("auto.conf").display().to_string(),
            )
            .replace(
                "/lib/modules/$1/extra/virtax_host.ko",
                &path("extra.ko").display().to_string(),
            )
            .replace("/proc/modules", &path("modules").display().to_string())
            .replace(
                "/sys/module/virtax_host/srcversion",
                &path("srcversion").display().to_string(),
            )
            .replace(
                "/sys/module/virtax_host/parameters/abi",
                &path("srcversion").display().to_string(),
            )
            .replace(
                "/etc/modules-load.d/virtax.conf",
                &path("virtax.conf").display().to_string(),
            )
    };
    let functions = [
        "holds_nothing",
        "end_spare_vmms",
        "keep_worker_programs",
        "put_whole",
        "put_text",
        "loaded_module_source",
        "module_kept_for_source",
        "module_swap_holds",
        "module_swap_refused",
        "drop_prebuilt_module",
        "install_package_module",
    ]
    .map(|name| here(install_node_function(name)))
    .join("\n");
    let script = format!(
        "set -euo pipefail\nversion=r2\nscratch='{scratch}'\nmodule_sources='{sources}'\nrestart_storage=0\nrestart_worker=0\nswap_armed=0\nswap_old_file=''\nswap_new_loaded=0\nprograms_down=0\nsay() {{ echo \"$*\" >&2; }}\nfetch_verified() {{ : > \"$2\"; }}\nmodule_compiler_package() {{ :; }}\nworker_holds() {{ printf '{NOTHING_HELD}'; }}\nmodule_holds() {{ echo '0 0 0'; }}\nvmms_left() {{ return 1; }}\nworker_program_files() {{ :; }}\n{functions}\ninstall_package_module virtax-host-dkms_r2_all.deb {SOURCE}\n",
        scratch = dir.path().display(),
        sources = path("sources").display(),
    );
    let output = Command::new("bash")
        .arg("-c")
        .arg(script)
        .env(
            "PATH",
            format!(
                "{}:{}",
                bin.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .output()
        .expect("bash runs");
    Packaged {
        ok: output.status.success(),
        calls: std::fs::read_to_string(path("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect(),
        prebuilt_left: path("extra.ko").exists(),
        said: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

#[test]
fn dkms_s_module_from_the_releases_package_takes_the_place_of_a_module_built_ahead_of_time() {
    let kept = install_package(Some(SOURCE));
    assert!(kept.ok, "{}", kept.said);
    assert!(
        !kept.prebuilt_left,
        "extra/'s module is gone: {}",
        kept.said
    );
    assert!(
        !unloaded(&kept.calls),
        "the loaded module, of the same source, stays: {:?}",
        kept.calls
    );
    let loaded = install_package(None);
    assert!(loaded.ok, "{}", loaded.said);
    assert!(!loaded.prebuilt_left);
    assert_eq!(
        loaded
            .calls
            .iter()
            .filter(|call| !call.starts_with("depmod "))
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["modprobe virtax_host"],
        "with nothing loaded, DKMS's module is loaded, and extra/'s is gone before"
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
