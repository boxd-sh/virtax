use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use tempfile::TempDir;

use crate::stubs::executable;

const INSTALL_NODE: &str = include_str!("../node/install-node.sh");

fn function(name: &str) -> &'static str {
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

fn line(name: &str) -> &'static str {
    INSTALL_NODE
        .lines()
        .find(|line| line.starts_with(&format!("{name}=")))
        .unwrap_or_else(|| panic!("install-node.sh sets {name}"))
}

fn sh(script: &str) -> String {
    let output = Command::new("bash")
        .arg("-c")
        .arg(script)
        .output()
        .expect("bash runs");
    assert!(
        output.status.success(),
        "{script}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn functions() -> String {
    [
        "put_whole",
        "put_text",
        "single_node_unit",
        "single_node_dropin",
        "single_node_put",
        "ensure_single_node",
        "take_back_single_node",
    ]
    .iter()
    .map(|name| function(name))
    .chain([line("single_node_units")])
    .collect::<Vec<_>>()
    .join("\n")
}

/// What a node's unit checks before it starts on a single node: the network is made, or it says where to look.
const NOT_MADE: &str = "ExecStartPre=/bin/sh -c 'systemctl is-active --quiet virtax-single-node.service || { echo \"the network of this single node is not made, so this node has no address of its own to listen at: systemctl status virtax-single-node.service says why\" >&2; exit 1; }'";

#[test]
fn the_single_node_s_network_runs_its_set_up_after_the_host_s_network_and_takes_it_off_when_stopped()
 {
    let unit = sh(&format!(
        "{}\nsingle_node_unit",
        function("single_node_unit")
    ));
    for line in [
        "Wants=network-online.target",
        "After=network-online.target",
        "Type=oneshot",
        "RemainAfterExit=yes",
        "EnvironmentFile=/etc/virtax/single-node.env",
        "ExecStart=/usr/local/bin/virtax-ingress single-node up $VIRTAX_SINGLE_NODE_ARGS",
        "ExecStop=/usr/local/bin/virtax-ingress single-node down $VIRTAX_SINGLE_NODE_ARGS",
        "Before=docker.service",
        "WantedBy=multi-user.target",
    ] {
        assert!(unit.lines().any(|said| said == line), "{line}\n{unit}");
    }
    let dropins = format!("{}\n", function("single_node_dropin"));
    let wants = "[Unit]\nWants=virtax-single-node.service\nAfter=virtax-single-node.service\n";
    assert_eq!(
        sh(&format!(
            "{dropins}single_node_dropin virtax-storage.service"
        )),
        wants,
        "the storage server listens at no address"
    );
    for unit in [
        "virtax-control.service",
        "virtax-console.service",
        "virtax-worker.service",
    ] {
        assert_eq!(
            sh(&format!("{dropins}single_node_dropin {unit}")),
            format!("{wants}\n[Service]\n{NOT_MADE}\n")
        );
    }
    assert_eq!(
        sh(&format!(
            "{dropins}single_node_dropin virtax-ingress.service"
        )),
        format!("{wants}\n[Service]\n{NOT_MADE}\nNetworkNamespacePath=/run/netns/vx-ingress\n")
    );
    assert!(!INSTALL_NODE.contains("Requires=virtax-single-node"));
}

/// The host as a directory, with stand-ins for systemctl that log what they are asked and say whether the unit is
/// active as the test sets it.
fn host() -> (TempDir, String) {
    let root = TempDir::new().expect("a directory");
    let bin = root.path().join("bin");
    std::fs::create_dir_all(&bin).expect("bin");
    std::fs::create_dir_all(root.path().join("etc/virtax")).expect("etc");
    std::fs::create_dir_all(root.path().join("var/lib/virtax")).expect("var");
    executable(
        &bin.join("systemctl"),
        &format!(
            "#!/bin/sh\necho \"$*\" >> {log}\ncase \"$1\" in is-active) [ -e {root}/active ] ;; restart) touch {root}/active ;; disable) rm -f {root}/active ;; esac\n",
            log = root.path().join("calls").display(),
            root = root.path().display()
        ),
    );
    let prefix = format!(
        "export PATH={}:$PATH VIRTAX_SINGLE_NODE_ROOT={}\nsay() {{ echo \"$*\"; }}\n{}\nsingle_node_root=$VIRTAX_SINGLE_NODE_ROOT\n",
        bin.display(),
        root.path().display(),
        functions()
    );
    (root, prefix)
}

fn calls(root: &Path) -> String {
    let calls = std::fs::read_to_string(root.join("calls")).unwrap_or_default();
    drop(std::fs::remove_file(root.join("calls")));
    calls
}

#[test]
fn the_network_is_made_once_made_again_when_what_it_is_given_changes_and_taken_off_whole() {
    let (root, prefix) = host();
    let env = root.path().join("etc/virtax/single-node.env");
    std::fs::write(&env, "VIRTAX_SINGLE_NODE_ARGS=\"--card eth0\"\n").expect("env");
    assert_eq!(
        sh(&format!("{prefix}ensure_single_node")),
        "the single node's network is made\n"
    );
    assert_eq!(
        calls(root.path()),
        "daemon-reload\nenable virtax-single-node.service\nis-active --quiet virtax-single-node.service\nrestart virtax-single-node.service\n"
    );
    let units = root.path().join("etc/systemd/system");
    assert!(units.join("virtax-single-node.service").exists());
    for unit in ["control", "console", "storage", "worker", "ingress"] {
        assert!(
            units
                .join(format!(
                    "virtax-{unit}.service.d/50-virtax-single-node.conf"
                ))
                .exists(),
            "{unit}"
        );
    }

    assert_eq!(
        sh(&format!("{prefix}ensure_single_node")),
        "the single node's network is already up to date\n"
    );
    assert_eq!(
        calls(root.path()),
        "enable virtax-single-node.service\nis-active --quiet virtax-single-node.service\n",
        "a run again changes nothing"
    );

    std::fs::write(&env, "VIRTAX_SINGLE_NODE_ARGS=\"--card eth1\"\n").expect("env");
    assert_eq!(
        sh(&format!("{prefix}ensure_single_node")),
        "the single node's network is made\n"
    );
    assert!(calls(root.path()).ends_with("restart virtax-single-node.service\n"));

    assert_eq!(
        sh(&format!("{prefix}take_back_single_node")),
        "the single node's network is taken off the host\n"
    );
    assert_eq!(
        calls(root.path()),
        "disable --now virtax-single-node.service\ndaemon-reload\n"
    );
    let left: Vec<_> = walk(&units);
    assert!(left.is_empty(), "nothing of it is left: {left:?}");
    assert!(
        !root
            .path()
            .join("var/lib/virtax/single-node.applied")
            .exists()
    );
    assert_eq!(
        sh(&format!("{prefix}take_back_single_node")),
        "",
        "a host with none is left alone"
    );
    assert_eq!(calls(root.path()), "");
}

fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .flat_map(|entry| {
            let path = entry.path();
            match path.is_dir() {
                true => walk(&path),
                false => vec![path],
            }
        })
        .collect()
}

/// The unit and a node's drop-in as install-node.sh writes them, under this machine's own systemd, named for this
/// test alone, with stand-ins: the network takes two seconds to make, or fails when told to. A node started is
/// started after the network is made (After=, nothing more); a restart or a stop of the network is not carried to it
/// (Wants=, never Requires=); and a node whose network was not made does not start, its drop-in saying why. Skipped,
/// and said, without systemd.
#[test]
#[ignore = "needs root and a machine systemd manages: ./check runs it with sudo"]
fn as_root_a_node_starts_once_the_single_node_s_network_is_made_and_outlives_its_restart() {
    let test =
        "as_root_a_node_starts_once_the_single_node_s_network_is_made_and_outlives_its_restart";
    if !Path::new("/run/systemd/system").is_dir() {
        let line = format!("SKIPPED {test}: no systemd manages this machine");
        eprintln!("{line}");
        if let Ok(file) = std::env::var("VIRTAX_CHECK_SKIPPED") {
            use std::io::Write as _;
            if let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(file) {
                drop(writeln!(file, "{line}"));
            }
        }
        return;
    }
    let units = Path::new("/run/systemd/system");
    let own = format!("vxsingle-{}", std::process::id());
    let dir = TempDir::new().expect("a directory");
    let mark = dir.path().join("made");
    let fail = dir.path().join("fail");
    let network = sh(&format!(
        "{}\nsingle_node_unit",
        function("single_node_unit")
    ))
    .lines()
    .filter(|line| !line.starts_with("EnvironmentFile=") && !line.starts_with("Before="))
    .map(|line| match line {
        l if l.starts_with("ExecStart=") => {
            format!(
                "ExecStart=/bin/sh -c '[ ! -e {} ] && sleep 2 && touch {}'",
                fail.display(),
                mark.display()
            )
        }
        l if l.starts_with("ExecStop=") => format!("ExecStop=/bin/rm -f {}", mark.display()),
        l => l.to_owned(),
    })
    .collect::<Vec<_>>()
    .join("\n");
    let dropin = sh(&format!(
        "{}\nsingle_node_dropin virtax-control.service",
        function("single_node_dropin")
    ))
    .replace(
        "virtax-single-node.service",
        &format!("{own}-network.service"),
    );
    let node = "[Service]\nExecStart=/bin/sleep infinity\n".to_owned();
    let dropin_dir = units.join(format!("{own}-node.service.d"));
    std::fs::create_dir_all(&dropin_dir).expect("drop-in directory");
    let written = [
        (units.join(format!("{own}-network.service")), network),
        (units.join(format!("{own}-node.service")), node),
        (dropin_dir.join("50-virtax-single-node.conf"), dropin),
    ];
    for (path, text) in &written {
        std::fs::write(path, text).expect("a unit");
    }
    let manager = |what: &str| sh(&format!("systemctl {what}"));
    let state = |unit: &str| {
        Command::new("systemctl")
            .args(["is-active", &format!("{own}-{unit}.service")])
            .output()
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
            .unwrap_or_default()
    };
    let pid = || {
        manager(&format!("show -p MainPID --value {own}-node.service"))
            .trim()
            .to_owned()
    };
    let outcome = std::panic::catch_unwind(|| {
        manager("daemon-reload");
        let began = Instant::now();
        manager(&format!("start {own}-node.service"));
        assert!(
            began.elapsed() >= Duration::from_secs(2),
            "the node waited for the network"
        );
        assert_eq!(state("network"), "active");
        assert_eq!(state("node"), "active", "started once the network was made");
        let running = pid();
        manager(&format!("restart {own}-network.service"));
        assert_eq!(
            pid(),
            running,
            "a restart of the network is not carried to the node"
        );
        manager(&format!("stop {own}-network.service"));
        assert_eq!(state("node"), "active", "nor a stop");
        assert_eq!(pid(), running);

        manager(&format!("stop {own}-node.service"));
        std::fs::write(&fail, "").expect("the network is told to fail");
        drop(
            Command::new("systemctl")
                .args(["start", &format!("{own}-node.service")])
                .output(),
        );
        assert_ne!(state("network"), "active");
        assert_ne!(
            state("node"),
            "active",
            "a node whose network was not made does not start"
        );
    });
    drop(
        Command::new("systemctl")
            .args([
                "stop",
                &format!("{own}-node.service"),
                &format!("{own}-network.service"),
            ])
            .output(),
    );
    for (path, _) in &written {
        drop(std::fs::remove_file(path));
    }
    drop(std::fs::remove_dir(&dropin_dir));
    drop(Command::new("systemctl").arg("daemon-reload").output());
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}
