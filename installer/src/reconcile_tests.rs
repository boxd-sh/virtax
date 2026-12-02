use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use tempfile::TempDir;
use virtax_cluster::proto::{
    Health, Ingress, Learner, Member, Membership, Placement, Worker, learner,
};

use crate::control_api::check_can_drain_worker;
use crate::render::render_all;
use crate::spec::ClusterSpec;
use crate::state::ClusterState;
use crate::up::{
    ReconcilePlan, control_probe_script, ingress_probe_script, parse_probe_output, plan_reconcile,
    sha256_hex, worker_probe_script,
};

const INSTALL_NODE: &str = include_str!("../node/install-node.sh");
const WORKER_UNIT: &str = include_str!("../node/systemd/virtax-worker.service");

fn worker_member(
    name: &str,
    membership: Membership,
    placement: Placement,
    health: Health,
) -> Member {
    Member {
        node: Some(Learner {
            kind: Some(learner::Kind::Worker(Worker {
                name: name.to_owned(),
                at: "10.0.0.1".to_owned(),
            })),
        }),
        membership: membership as i32,
        placement: Some(placement as i32),
        health: health as i32,
        ..Default::default()
    }
}

fn ingress_member(name: &str) -> Member {
    Member {
        node: Some(Learner {
            kind: Some(learner::Kind::Ingress(Ingress {
                name: name.to_owned(),
                at: "10.0.0.20".to_owned(),
            })),
        }),
        membership: Membership::Serving as i32,
        placement: None,
        health: Health::Alive as i32,
        ..Default::default()
    }
}

fn sample_spec() -> ClusterSpec {
    let toml = r#"
[[control]]
name = "ctl-0"
ssh = "ubuntu@10.0.0.1"
at = "10.0.0.1"

[[worker]]
name = "worker-0"
ssh = "ubuntu@10.0.0.2"
at = "10.0.0.2"
outside = "eth0"
stretches = ["storage-1:0..512GiB"]

[worker.storage.target]
paths = ["10.0.0.10:4420"]
subsystem = "nqn.2024-08.example:block"
host_nqn = "nqn.2014-08.example:worker-0"
host_id = "9927973b-576a-4b2a-a9dc-46476fbd21e1"

[worker.storage.pools.storage-1]
nguid = "ce523a37-6d45-4c82-8c87-26be7a23ffe0"

[[worker]]
name = "worker-2"
ssh = "ubuntu@10.0.0.4"
at = "10.0.0.4"
outside = "eth0"
stretches = ["storage-1:512GiB..1TiB"]

[worker.storage.target]
paths = ["10.0.0.10:4420"]
subsystem = "nqn.2024-08.example:block"
host_nqn = "nqn.2014-08.example:worker-2"
host_id = "419f308a-1a1b-424a-87bd-fec269a259ca"

[worker.storage.pools.storage-1]
nguid = "ce523a37-6d45-4c82-8c87-26be7a23ffe0"

[[ingress]]
name = "ingress-0"
ssh = "ubuntu@10.0.0.20"
at = "10.0.0.20"
addresses = ["203.0.113.10"]

[[ingress]]
name = "ingress-2"
ssh = "ubuntu@10.0.0.22"
at = "10.0.0.22"
addresses = ["203.0.113.12"]
"#;
    ClusterSpec::parse(toml).expect("valid sample spec")
}

#[test]
fn plan_reconcile_classifies_added_existing_and_removed_workers_and_ingress() {
    let spec = sample_spec();
    let members = vec![
        worker_member(
            "worker-0",
            Membership::Serving,
            Placement::Included,
            Health::Alive,
        ),
        worker_member(
            "worker-1",
            Membership::Serving,
            Placement::Included,
            Health::Alive,
        ),
        ingress_member("ingress-0"),
        ingress_member("ingress-1"),
    ];

    let plan = plan_reconcile(&spec, &members);
    assert_eq!(
        plan,
        ReconcilePlan {
            workers_to_add: vec!["worker-2".to_owned()],
            workers_existing: vec!["worker-0".to_owned()],
            workers_to_remove: vec!["worker-1".to_owned()],
            ingress_to_add: vec!["ingress-2".to_owned()],
            ingress_existing: vec!["ingress-0".to_owned()],
            ingress_to_remove: vec!["ingress-1".to_owned()],
        }
    );
}

#[test]
fn plan_reconcile_on_fresh_cluster_marks_all_nodes_to_add() {
    let spec = sample_spec();
    let plan = plan_reconcile(&spec, &[]);
    assert_eq!(plan.workers_to_add, vec!["worker-0", "worker-2"]);
    assert!(plan.workers_existing.is_empty());
    assert!(plan.workers_to_remove.is_empty());
    assert_eq!(plan.ingress_to_add, vec!["ingress-0", "ingress-2"]);
    assert!(plan.ingress_existing.is_empty());
    assert!(plan.ingress_to_remove.is_empty());
}

#[test]
fn check_can_drain_allows_empty_worker_even_when_sole_or_dead() {
    let solo = vec![worker_member(
        "worker-0",
        Membership::Serving,
        Placement::Included,
        Health::Alive,
    )];
    check_can_drain_worker("worker-0", &solo, &[]).expect("empty solo worker can drain");

    let dead = vec![worker_member(
        "worker-0",
        Membership::Serving,
        Placement::Included,
        Health::Dead,
    )];
    check_can_drain_worker("worker-0", &dead, &[]).expect("empty dead worker can drain");
}

#[test]
fn check_can_drain_refuses_busy_worker_without_other_available_worker() {
    let machines = vec!["mch_1".to_owned(), "mch_2".to_owned()];

    let solo = vec![worker_member(
        "worker-0",
        Membership::Serving,
        Placement::Included,
        Health::Alive,
    )];
    let err = check_can_drain_worker("worker-0", &solo, &machines)
        .expect_err("solo busy worker cannot drain");
    assert!(
        err.to_string().contains("mch_1, mch_2")
            && err
                .to_string()
                .contains("no other serving, included, alive worker"),
        "{err:#}"
    );

    // Other worker is excluded, draining, or dead -> still cannot receive VMs.
    for other in [
        worker_member(
            "worker-1",
            Membership::Serving,
            Placement::Excluded,
            Health::Alive,
        ),
        worker_member(
            "worker-1",
            Membership::Draining,
            Placement::Included,
            Health::Alive,
        ),
        worker_member(
            "worker-1",
            Membership::Serving,
            Placement::Included,
            Health::Dead,
        ),
    ] {
        let members = vec![
            worker_member(
                "worker-0",
                Membership::Serving,
                Placement::Included,
                Health::Alive,
            ),
            other,
        ];
        assert!(check_can_drain_worker("worker-0", &members, &machines).is_err());
    }
}

#[test]
fn check_can_drain_refuses_dead_worker_with_machines_even_when_peer_exists() {
    let members = vec![
        worker_member(
            "worker-0",
            Membership::Serving,
            Placement::Included,
            Health::Dead,
        ),
        worker_member(
            "worker-1",
            Membership::Serving,
            Placement::Included,
            Health::Alive,
        ),
    ];
    let err = check_can_drain_worker("worker-0", &members, &["mch_1".to_owned()])
        .expect_err("dead busy worker cannot drain");
    assert!(
        err.to_string().contains("dead worker 'worker-0'"),
        "{err:#}"
    );
}

#[test]
fn check_can_drain_allows_busy_worker_when_healthy_peer_exists() {
    let members = vec![
        worker_member(
            "worker-0",
            Membership::Serving,
            Placement::Included,
            Health::Alive,
        ),
        worker_member(
            "worker-1",
            Membership::Serving,
            Placement::Included,
            Health::Alive,
        ),
    ];
    check_can_drain_worker("worker-0", &members, &["mch_1".to_owned()])
        .expect("busy worker can drain to healthy peer");
}

#[test]
fn probe_output_distinguishes_up_to_date_start_only_and_drain_needed() {
    let clean = parse_probe_output("");
    assert!(clean.is_up_to_date());
    assert!(!clean.needs_drain());

    let start_only = parse_probe_output("start:virtax-worker.service inactive\n");
    assert!(!start_only.is_up_to_date());
    assert!(!start_only.needs_drain());
    assert_eq!(start_only.summary(), "virtax-worker.service inactive");

    let needs_drain = parse_probe_output(
        "drain:server release 0.1.0 -> 0.2.0\ndrain:worker.toml changed\nstart:virtax-worker.service inactive\n",
    );
    assert!(!needs_drain.is_up_to_date());
    assert!(needs_drain.needs_drain());
    assert_eq!(
        needs_drain.summary(),
        "server release 0.1.0 -> 0.2.0, worker.toml changed, virtax-worker.service inactive"
    );
}

#[test]
fn probe_scripts_use_sha256_digests_without_leaking_config_contents() {
    let spec = sample_spec();
    let temp = TempDir::new().expect("temp dir");
    let state = ClusterState::load_or_init(temp.path(), true).expect("init state");
    let rendered = render_all(&spec, &state).expect("render");

    let worker_script = worker_probe_script("0.2.0", &rendered.workers[0]);
    assert!(worker_script.contains(&sha256_hex(&rendered.workers[0].worker_toml)));
    assert!(worker_script.contains(&sha256_hex(&rendered.workers[0].storage_toml)));
    assert!(worker_script.contains(&sha256_hex(&rendered.workers[0].worker_env)));
    assert!(worker_script.contains("virtax_host"));
    assert!(!worker_script.contains(&state.kek));
    assert!(!worker_script.contains(&state.node_key));

    let control_script = control_probe_script("0.2.0", &rendered.controls[0]);
    assert!(control_script.contains(&sha256_hex(&rendered.controls[0].control_toml)));
    assert!(!control_script.contains(&state.kek));

    let ingress_script = ingress_probe_script("0.2.0", &rendered.ingress[0]);
    assert!(ingress_script.contains(&sha256_hex(&rendered.ingress[0].ingress_toml)));
    assert!(!ingress_script.contains(&state.node_key));
}

/// Runs the service-convergence tail of `install-node.sh` with a stub `systemctl` to verify
/// that unchanged services are never restarted and worker/storage restarts occur cleanly.
fn run_service_convergence(
    role: &str,
    active_units: &[&str],
    restart_flags: &[&str],
    daemon_reload: bool,
) -> (bool, Vec<String>) {
    run_service_convergence_with_vmm(
        role,
        active_units,
        restart_flags,
        daemon_reload,
        false,
        false,
    )
}

fn run_service_convergence_with_vmm(
    role: &str,
    active_units: &[&str],
    restart_flags: &[&str],
    daemon_reload: bool,
    drained: bool,
    vmm_changed: bool,
) -> (bool, Vec<String>) {
    let mark_start = INSTALL_NODE
        .find("mark_restart() {")
        .expect("install-node.sh has mark_restart");
    let mark_end = mark_start
        + INSTALL_NODE[mark_start..]
            .find("\n}\n")
            .expect("mark_restart ends")
        + 3;
    let tail_start = INSTALL_NODE
        .find("if [ \"$daemon_reload\" -eq 1 ]; then")
        .expect("install-node.sh has daemon_reload check");

    let dir = TempDir::new().expect("temp dir");
    let bin = dir.path().join("bin");
    let log = dir.path().join("systemctl.log");
    std::fs::create_dir_all(&bin).expect("bin dir");

    let active_case = if active_units.is_empty() {
        String::from("exit 3")
    } else {
        format!(
            "case \"$3\" in {}) exit 0 ;; *) exit 3 ;; esac",
            active_units.join("|")
        )
    };
    let systemctl = bin.join("systemctl");
    std::fs::write(
        &systemctl,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"is-active\" ]; then\n    {active_case}\nfi\necho \"$*\" >> {}\nexit 0\n",
            log.display()
        ),
    )
    .expect("write stub systemctl");
    std::fs::set_permissions(&systemctl, std::fs::Permissions::from_mode(0o755))
        .expect("chmod stub systemctl");

    let mut restart_invocations = String::new();
    for flag in restart_flags {
        restart_invocations.push_str(&format!("mark_restart '{flag}'\n"));
    }

    let script = format!(
        "set -euo pipefail\nrole='{role}'\ndrained={}\nvmm_changed={}\nrestart_control=0\nrestart_console=0\nrestart_storage=0\nrestart_worker=0\nrestart_ingress=0\ndaemon_reload={}\nsay() {{ :; }}\n{}\n{}\n{}",
        usize::from(drained),
        usize::from(vmm_changed),
        usize::from(daemon_reload),
        &INSTALL_NODE[mark_start..mark_end],
        restart_invocations,
        &INSTALL_NODE[tail_start..],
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

    let calls = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect();
    (output.status.success(), calls)
}

#[test]
fn install_node_does_not_restart_active_unchanged_worker_services() {
    let (ok, calls) = run_service_convergence(
        "worker",
        &["virtax-storage.service", "virtax-worker.service"],
        &[],
        false,
    );
    assert!(ok);
    assert!(
        !calls
            .iter()
            .any(|c| c.starts_with("restart ") || c.starts_with("stop ") || c == "daemon-reload"),
        "unexpected disruptive systemctl calls: {calls:?}"
    );
}

#[test]
fn install_node_restarts_only_worker_when_storage_is_unchanged() {
    let (ok, calls) = run_service_convergence(
        "worker",
        &["virtax-storage.service", "virtax-worker.service"],
        &["virtax-worker.service"],
        false,
    );
    assert!(ok);
    assert!(calls.iter().any(|c| c == "restart virtax-worker.service"));
    assert!(
        !calls
            .iter()
            .any(|c| c == "restart virtax-storage.service" || c == "stop virtax-storage.service"),
        "storage should not be restarted: {calls:?}"
    );
}

#[test]
fn install_node_stops_worker_before_restarting_storage_without_double_restart() {
    let (ok, calls) = run_service_convergence(
        "worker",
        &["virtax-storage.service", "virtax-worker.service"],
        &["virtax-storage.service"],
        true,
    );
    assert!(ok);
    let ops: Vec<&str> = calls
        .iter()
        .filter(|c| !c.starts_with("enable "))
        .map(String::as_str)
        .collect();
    assert_eq!(
        ops,
        vec![
            "daemon-reload",
            "stop virtax-worker.service",
            "restart virtax-storage.service",
            "start virtax-worker.service",
        ]
    );
}

#[test]
fn install_node_starts_inactive_services_on_fresh_install() {
    let (ok, calls) = run_service_convergence("worker", &[], &["virtax-storage.service"], true);
    assert!(ok);
    let ops: Vec<&str> = calls
        .iter()
        .filter(|c| !c.starts_with("enable "))
        .map(String::as_str)
        .collect();
    assert_eq!(
        ops,
        vec![
            "daemon-reload",
            "start virtax-storage.service",
            "start virtax-worker.service",
        ]
    );
}

#[test]
fn install_node_does_not_restart_active_unchanged_control_or_ingress_services() {
    let (ok, calls) = run_service_convergence(
        "control",
        &["virtax-control.service", "virtax-console.service"],
        &[],
        false,
    );
    assert!(ok);
    assert!(
        !calls.iter().any(|c| c.starts_with("restart ")),
        "{calls:?}"
    );

    let (ok, calls) = run_service_convergence("ingress", &["virtax-ingress.service"], &[], false);
    assert!(ok);
    assert!(
        !calls.iter().any(|c| c.starts_with("restart ")),
        "{calls:?}"
    );
}

#[test]
fn worker_systemd_unit_preserves_running_vmms_across_worker_restarts() {
    assert!(
        WORKER_UNIT
            .lines()
            .any(|line| line.trim() == "KillMode=process"),
        "virtax-worker.service must set KillMode=process"
    );
    assert!(
        WORKER_UNIT
            .lines()
            .any(|line| line.trim() == "RuntimeDirectoryPreserve=yes"),
        "virtax-worker.service must preserve /run/virtax/vmm sockets"
    );
}

#[test]
fn install_node_refreshes_spare_vmms_only_when_drained_and_vmm_changed() {
    // Undrained worker with vmm_changed=1 must NEVER kill VMMs.
    let (ok, calls) = run_service_convergence_with_vmm(
        "worker",
        &["virtax-storage.service", "virtax-worker.service"],
        &["virtax-worker.service"],
        false,
        false,
        true,
    );
    assert!(ok);
    assert!(
        !calls.iter().any(|c| c.starts_with("kill ")),
        "undrained worker must not kill VMMs: {calls:?}"
    );

    // Drained worker with vmm_changed=1 stops worker, signals idle spare VMMs, then starts worker.
    let (ok, calls) = run_service_convergence_with_vmm(
        "worker",
        &["virtax-storage.service", "virtax-worker.service"],
        &["virtax-storage.service"],
        false,
        true,
        true,
    );
    assert!(ok);
    let ops: Vec<&str> = calls
        .iter()
        .filter(|c| !c.starts_with("enable "))
        .map(String::as_str)
        .collect();
    assert_eq!(
        ops,
        vec![
            "stop virtax-worker.service",
            "kill --kill-who=all --signal=SIGTERM virtax-worker.service",
            "restart virtax-storage.service",
            "start virtax-worker.service",
        ]
    );
}
