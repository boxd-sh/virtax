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
        "install_host_module",
    ]
    .map(|name| here(install_node_function(name)))
    .join("\n");
    let script = format!(
        "set -euo pipefail\nscratch='{scratch}'\nmodule_sources='{sources}'\nrestart_storage=0\nrestart_worker=0\ndaemon_reload=0\nswap_armed=0\nswap_dest=''\nswap_before=''\nswap_old_file=''\nswap_new_loaded=0\nprograms_down=0\nsay() {{ echo \"$*\" >&2; }}\nworker_holds() {{ printf '{NOTHING_HELD}'; }}\nmodule_holds() {{ echo '0 0 0'; }}\nvmms_left() {{ return 1; }}\nworker_program_files() {{ printf '%s\\n' \"$scratch/programs/virtax-worker\" \"$scratch/programs/virtax-worker.service\"; }}\n{functions}\ntrap swap_put_back EXIT\ninstall_host_module '{module}' '{source}'\nswap_armed=0\nprograms_down=0\n",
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
    let script = crate::up::kernel_check("r2", &["6.17.0-42-generic".to_owned()], true)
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
