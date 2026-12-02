use tempfile::TempDir;
use virtax_cluster::configuration::{Account, Issuer, MoveReader, MoveWay, PutAway, Seconds, Size};
use virtax_cluster::{Configuration, Overcommit};

use crate::render::render_all;
use crate::spec::ClusterSpec;
use crate::state::ClusterState;
use crate::write_starter_config;

const EXAMPLE: &str = include_str!("../cluster.example.toml");
const STORAGE_UNIT: &str = include_str!("../node/systemd/virtax-storage.service");

#[test]
fn example_cluster_spec_validates_and_renders_valid_virtax_configs() {
    let spec = ClusterSpec::parse(EXAMPLE).expect("example cluster.toml should be valid");
    let temp = TempDir::new().expect("temp dir");
    let state = ClusterState::load_or_init(temp.path(), spec.cluster.issuers.is_empty())
        .expect("init state");

    let rendered = render_all(&spec, &state).expect("render cluster");
    assert_eq!(rendered.controls.len(), 1);
    assert_eq!(rendered.workers.len(), 1);
    assert_eq!(rendered.ingress.len(), 1);

    let control_cfg: Configuration =
        toml::from_str(&rendered.controls[0].control_toml).expect("valid control.toml");
    assert_eq!(control_cfg.own.name.as_str(), "ctl-0");
    assert_eq!(control_cfg.common.controls.len(), 1);
    assert_eq!(control_cfg.common.issuers.len(), 1);
    assert_eq!(
        control_cfg
            .common
            .default_issuer
            .as_ref()
            .map(|i| i.as_str()),
        Some("default")
    );
    assert!(
        rendered.controls[0]
            .console_env
            .contains("VIRTAX_CONSOLE_LISTEN=10.20.63.10:7480")
    );
    assert!(
        rendered.controls[0]
            .console_env
            .contains("VIRTAX_CONSOLE_CONTROL=10.20.63.10")
    );

    let worker_cfg: Configuration =
        toml::from_str(&rendered.workers[0].worker_toml).expect("valid worker.toml");
    assert_eq!(worker_cfg.own.name.as_str(), "worker-0");
    assert_eq!(worker_cfg.own.spare, Some(2));
    assert!(
        rendered.workers[0]
            .storage_toml
            .contains("ce523a37-6d45-4c82-8c87-26be7a23ffe0")
    );
    assert!(rendered.workers[0].worker_env.contains("--outside eth0"));
    assert!(
        !rendered.workers[0].worker_env.contains("--stretch"),
        "starter example relies on dynamic pool allocation without static --stretch flags"
    );

    let ingress_cfg: Configuration =
        toml::from_str(&rendered.ingress[0].ingress_toml).expect("valid ingress.toml");
    assert_eq!(ingress_cfg.own.name.as_str(), "ingress-0");
    assert_eq!(ingress_cfg.own.addresses.len(), 2);
    assert!(ingress_cfg.own.dns.is_some());
}

#[test]
fn state_reuses_existing_secrets_across_runs() {
    let temp = TempDir::new().expect("temp dir");
    let mut first = ClusterState::load_or_init(temp.path(), true).expect("first init");
    first.save_api_key("vx_test_secret_key").expect("save key");

    let second = ClusterState::load_or_init(temp.path(), true).expect("second load");
    assert_eq!(first.kek, second.kek);
    assert_eq!(first.node_key, second.node_key);
    assert_eq!(first.ca_cert_pem, second.ca_cert_pem);
    assert_eq!(first.ca_key_pem, second.ca_key_pem);
    assert_eq!(second.api_key.as_deref(), Some("vx_test_secret_key"));
}

#[test]
fn rejects_invalid_control_count() {
    let two_controls = r#"
[release]
url = "https://storage.googleapis.com/example"

[[control]]
name = "ctl-0"
ssh = "ubuntu@10.0.0.1"
at = "10.0.0.1"

[[control]]
name = "ctl-1"
ssh = "ubuntu@10.0.0.2"
at = "10.0.0.2"
"#;
    let error = ClusterSpec::parse(two_controls).expect_err("2 controls should fail");
    assert!(error.to_string().contains("1 or 3"));
}

#[test]
fn rejects_stretch_referencing_unknown_pool() {
    let bad_stretch = r#"
[release]
url = "https://storage.googleapis.com/example"

[[control]]
name = "ctl-0"
ssh = "ubuntu@10.0.0.1"
at = "10.0.0.1"

[[worker]]
name = "worker-0"
ssh = "ubuntu@10.0.0.2"
at = "10.0.0.2"
outside = "eth0"
stretches = ["missing-pool:0..1MiB"]

[worker.storage.target]
paths = ["10.0.0.10:4420"]
subsystem = "nqn.2024-08.example:block"
host_nqn = "nqn.2014-08.example:worker-0"
host_id = "9927973b-576a-4b2a-a9dc-46476fbd21e1"

[worker.storage.pools.storage-1]
nguid = "ce523a37-6d45-4c82-8c87-26be7a23ffe0"
"#;
    let error = ClusterSpec::parse(bad_stretch).expect_err("unknown pool should fail");
    assert!(error.to_string().contains("unknown pool"));
}

#[test]
fn release_section_defaults_to_virtax_releases_bucket() {
    let minimal = r#"
[[control]]
name = "ctl-0"
ssh = "ubuntu@10.0.0.1"
at = "10.0.0.1"
"#;
    let spec = ClusterSpec::parse(minimal).expect("minimal cluster spec should be valid");
    assert_eq!(
        spec.release.url,
        "https://storage.googleapis.com/virtax-releases"
    );
    assert_eq!(spec.release.version, "latest");
}

#[test]
fn supports_human_readable_stretches_and_disjoint_multi_worker_slices() {
    let two_workers = r#"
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
name = "worker-1"
ssh = "ubuntu@10.0.0.3"
at = "10.0.0.3"
outside = "eth0"
stretches = ["storage-1:512GiB..1TiB"]

[worker.storage.target]
paths = ["10.0.0.10:4420"]
subsystem = "nqn.2024-08.example:block"
host_nqn = "nqn.2014-08.example:worker-1"
host_id = "419f308a-1a1b-424a-87bd-fec269a259ca"

[worker.storage.pools.storage-1]
nguid = "ce523a37-6d45-4c82-8c87-26be7a23ffe0"
"#;
    let spec = ClusterSpec::parse(two_workers).expect("disjoint slices should be valid");
    let temp = TempDir::new().expect("temp dir");
    let state = ClusterState::load_or_init(temp.path(), true).expect("init state");
    let rendered = render_all(&spec, &state).expect("render");
    assert!(
        rendered.workers[0]
            .worker_env
            .contains("--stretch storage-1:0:549755813888")
    );
    assert!(
        rendered.workers[1]
            .worker_env
            .contains("--stretch storage-1:549755813888:1099511627776")
    );
}

#[test]
fn rejects_overlapping_stretches_on_same_nvme_namespace() {
    let overlapping = r#"
[[control]]
name = "ctl-0"
ssh = "ubuntu@10.0.0.1"
at = "10.0.0.1"

[[worker]]
name = "worker-0"
ssh = "ubuntu@10.0.0.2"
at = "10.0.0.2"
outside = "eth0"
stretches = ["pool-a:0..512GiB"]

[worker.storage.target]
paths = ["10.0.0.10:4420"]
subsystem = "nqn.2024-08.example:block"
host_nqn = "nqn.2014-08.example:worker-0"
host_id = "9927973b-576a-4b2a-a9dc-46476fbd21e1"

[worker.storage.pools.pool-a]
nguid = "ce523a37-6d45-4c82-8c87-26be7a23ffe0"

[[worker]]
name = "worker-1"
ssh = "ubuntu@10.0.0.3"
at = "10.0.0.3"
outside = "eth0"
stretches = ["pool-b:256GiB..768GiB"]

[worker.storage.target]
paths = ["10.0.0.10:4420"]
subsystem = "nqn.2024-08.example:block"
host_nqn = "nqn.2014-08.example:worker-1"
host_id = "419f308a-1a1b-424a-87bd-fec269a259ca"

[worker.storage.pools.pool-b]
nguid = "CE523A376D454C828C8726BE7A23FFE0"
"#;
    let error = ClusterSpec::parse(overlapping).expect_err("overlapping stretches should fail");
    assert!(error.to_string().contains("overlapping worker stretches"));
}

#[test]
fn init_writes_valid_template_and_guards_existing_file() {
    let temp = TempDir::new().expect("temp dir");
    let path = temp.path().join("cluster.toml");

    write_starter_config(&path, false).expect("first init should succeed");
    ClusterSpec::load(&path).expect("generated starter config should validate");

    let error = write_starter_config(&path, false).expect_err("second init without force fails");
    assert!(error.to_string().contains("already exists"));

    write_starter_config(&path, true).expect("init with --force should overwrite");
}

#[test]
fn renders_cluster_telemetry_into_node_and_storage_configs_and_redacts_debug() {
    let input = r#"
[cluster.telemetry]
endpoint = "https://otel.example.com:4317"
protocol = "http"
headers = { Authorization = "Bearer super-secret-token" }
traces = true
metrics = true
logs = false
sample = 0.25
metrics_every = 15
resource = { "deployment.environment.name" = "staging" }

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

[[ingress]]
name = "ingress-0"
ssh = "ubuntu@10.0.0.3"
at = "10.0.0.3"
addresses = ["203.0.113.10"]
"#;
    let spec = ClusterSpec::parse(input).expect("valid telemetry spec");
    let debug = format!("{:?}", spec.cluster.telemetry);
    assert!(
        !debug.contains("super-secret-token"),
        "telemetry Debug output leaked secret header: {debug}"
    );
    let temp = TempDir::new().expect("temp dir");
    let state = ClusterState::load_or_init(temp.path(), true).expect("init state");
    let rendered = render_all(&spec, &state).expect("render with telemetry");

    assert!(
        rendered.controls[0]
            .control_toml
            .contains("[common.telemetry]")
    );
    assert!(
        rendered.controls[0]
            .control_toml
            .contains("https://otel.example.com:4317")
    );
    assert!(
        rendered.workers[0]
            .worker_toml
            .contains("[common.telemetry]")
    );
    assert!(
        rendered.ingress[0]
            .ingress_toml
            .contains("[common.telemetry]")
    );
    assert!(rendered.workers[0].storage_toml.contains("[telemetry]"));
    assert!(
        rendered.workers[0]
            .storage_toml
            .contains("https://otel.example.com:4317")
    );
    assert!(
        rendered.workers[0]
            .storage_toml
            .contains("metrics_every = 15")
    );
}

#[test]
fn rejects_invalid_cluster_telemetry() {
    let bad = r#"
[cluster.telemetry]
endpoint = "ftp://otel.example.com"

[[control]]
name = "ctl-0"
ssh = "ubuntu@10.0.0.1"
at = "10.0.0.1"
"#;
    let err = ClusterSpec::parse(bad).expect_err("ftp endpoint must be rejected");
    assert!(err.to_string().contains("http or https"));

    let bad_sample = r#"
[cluster.telemetry]
endpoint = "https://otel.example.com:4317"
sample = 1.5

[[control]]
name = "ctl-0"
ssh = "ubuntu@10.0.0.1"
at = "10.0.0.1"
"#;
    let err = ClusterSpec::parse(bad_sample).expect_err("sample > 1 must be rejected");
    assert!(err.to_string().contains("between 0 and 1"));
}

#[test]
fn renders_cluster_timing_acme_eab_and_services_into_node_configs() {
    let input = r#"
[cluster]
sessions_last = 86400
dead_after = 15
left_behind = 900
default_issuer = "zerossl"

[[cluster.issuers]]
kind = "acme"
name = "zerossl"
directory = "https://acme.zerossl.com/v2/DV90"
email = "ops@example.com"
challenges = ["dns-01"]
account = { file = "/etc/virtax/zerossl-eab.toml" }

[[cluster.issuers]]
kind = "acme"
name = "zerossl-inline"
directory = "https://acme.zerossl.com/v2/DV90"
challenges = ["http-01", "dns-01"]
account = { key_id = "kid-123", key = "secret-hmac-key" }

[[cluster.host_services]]
name = "metadata"
at = "10.64.0.10"
image = "ghcr.io/example/metadata:latest"

[[cluster.guest_services]]
name = "agent"
image = "ghcr.io/example/agent:latest"
command = ["/usr/local/bin/agent"]
hooks = ["before-capture", "after-wake"]

[[control]]
name = "ctl-0"
ssh = "ubuntu@10.0.0.1"
at = "10.0.0.1"
"#;
    let spec = ClusterSpec::parse(input).expect("valid cluster config");
    let temp = TempDir::new().expect("temp dir");
    let state = ClusterState::load_or_init(temp.path(), spec.cluster.issuers.is_empty())
        .expect("init state");
    let rendered = render_all(&spec, &state).expect("render cluster");

    let cfg: Configuration =
        toml::from_str(&rendered.controls[0].control_toml).expect("valid control.toml");
    assert_eq!(cfg.common.sessions_last, Seconds(86400));
    assert_eq!(cfg.common.dead_after, Seconds(15));
    assert_eq!(cfg.common.left_behind, Seconds(900));
    assert_eq!(cfg.common.issuers.len(), 2);
    match &cfg.common.issuers[0] {
        Issuer::Acme(acme) => match acme.account.as_ref().expect("file account") {
            Account::File(file) => {
                assert_eq!(file.file.to_str(), Some("/etc/virtax/zerossl-eab.toml"));
            }
            other => panic!("expected file account, got {other:?}"),
        },
        other => panic!("expected acme issuer, got {other:?}"),
    }
    match &cfg.common.issuers[1] {
        Issuer::Acme(acme) => match acme.account.as_ref().expect("inline account") {
            Account::Given(binding) => {
                assert_eq!(binding.key_id.expose(), "kid-123");
                assert_eq!(binding.key.expose(), "secret-hmac-key");
            }
            other => panic!("expected inline account, got {other:?}"),
        },
        other => panic!("expected acme issuer, got {other:?}"),
    }
    assert_eq!(cfg.common.host_services.len(), 1);
    assert_eq!(cfg.common.guest_services.len(), 1);
}

#[test]
fn renders_worker_memory_move_and_storage_options_without_stretches() {
    let input = r#"
[[control]]
name = "ctl-0"
ssh = "ubuntu@10.0.0.1"
at = "10.0.0.1"

[[worker]]
name = "worker-0"
ssh = "ubuntu@10.0.0.2"
at = "10.0.0.2"
overcommit = 3.5
put_away = { file = "/var/lib/virtax/put-away", size = "64GiB", keep = "96GiB" }
longest = 12
move_way = "pool"
move_reader = "mapping"
move_self_check = false
scratch = "/mnt/nvme/scratch"
vmm_assets = "/mnt/nvme/vmm-assets"

[worker.storage]
local = "/mnt/nvme/storage"
chunk = 8388608
queues = 8
push_before_stop_seconds = 60

[worker.storage.target]
paths = ["10.0.0.10:4420"]
subsystem = "nqn.2024-08.example:block"
host_nqn = "nqn.2014-08.example:worker-0"
host_id = "9927973b-576a-4b2a-a9dc-46476fbd21e1"
connections = 8
timeout_seconds = 45

[worker.storage.pools.storage-1]
nguid = "ce523a37-6d45-4c82-8c87-26be7a23ffe0"

[[worker]]
name = "worker-1"
ssh = "ubuntu@10.0.0.3"
at = "10.0.0.3"
outside = "ens3"
overcommit = "disabled"
move_way = "straight"

[worker.storage.pools.local-file]
file = "/var/lib/virtax/pool.img"
size = "32GiB"
"#;
    let spec = ClusterSpec::parse(input).expect("valid worker config");
    let temp = TempDir::new().expect("temp dir");
    let state = ClusterState::load_or_init(temp.path(), true).expect("init state");
    let rendered = render_all(&spec, &state).expect("render cluster");

    let w0_cfg: Configuration =
        toml::from_str(&rendered.workers[0].worker_toml).expect("valid worker-0.toml");
    assert_eq!(w0_cfg.own.overcommit, Overcommit::Times(3.5));
    assert_eq!(
        w0_cfg.own.put_away,
        Some(PutAway {
            file: "/var/lib/virtax/put-away".into(),
            size: Size(64 << 30),
            keep: Some(Size(96 << 30)),
        })
    );
    assert_eq!(w0_cfg.own.longest, Some(12));
    assert_eq!(w0_cfg.own.move_way, MoveWay::Pool);
    assert_eq!(w0_cfg.own.move_reader, MoveReader::Mapping);
    assert!(!w0_cfg.own.move_self_check);

    assert!(!rendered.workers[0].worker_env.contains("--outside"));
    assert!(!rendered.workers[0].worker_env.contains("--stretch"));
    assert!(
        rendered.workers[0]
            .worker_env
            .contains("--scratch /mnt/nvme/scratch")
    );
    assert!(
        rendered.workers[0]
            .worker_env
            .contains("--vmm-assets /mnt/nvme/vmm-assets")
    );

    assert!(
        rendered.workers[0]
            .storage_toml
            .contains("push_before_stop_seconds = 60")
    );
    assert!(rendered.workers[0].storage_toml.contains("connections = 8"));
    assert!(
        rendered.workers[0]
            .storage_toml
            .contains("timeout_seconds = 45")
    );
    assert!(rendered.workers[0].storage_toml.contains("queues = 8"));
    assert!(rendered.workers[0].storage_toml.contains("chunk = 8388608"));

    let w1_cfg: Configuration =
        toml::from_str(&rendered.workers[1].worker_toml).expect("valid worker-1.toml");
    assert_eq!(w1_cfg.own.overcommit, Overcommit::Disabled);
    assert_eq!(w1_cfg.own.move_way, MoveWay::Straight);
    assert!(rendered.workers[1].worker_env.contains("--outside ens3"));
    assert!(!rendered.workers[1].storage_toml.contains("[target]"));
    assert!(
        rendered.workers[1]
            .storage_toml
            .contains("file = \"/var/lib/virtax/pool.img\"")
    );
    assert!(
        rendered.workers[1]
            .storage_toml
            .contains(&format!("size = {}", 32u64 << 30))
    );
}

#[test]
fn rejects_invalid_worker_and_storage_settings() {
    let missing_target = r#"
[[control]]
name = "ctl-0"
ssh = "ubuntu@10.0.0.1"
at = "10.0.0.1"

[[worker]]
name = "worker-0"
ssh = "ubuntu@10.0.0.2"
at = "10.0.0.2"

[worker.storage.pools.storage-1]
nguid = "ce523a37-6d45-4c82-8c87-26be7a23ffe0"
"#;
    let err = ClusterSpec::parse(missing_target).expect_err("nguid pool without target must fail");
    assert!(err.to_string().contains("worker.storage.target"));

    let zero_connections = r#"
[[control]]
name = "ctl-0"
ssh = "ubuntu@10.0.0.1"
at = "10.0.0.1"

[[worker]]
name = "worker-0"
ssh = "ubuntu@10.0.0.2"
at = "10.0.0.2"

[worker.storage.target]
paths = ["10.0.0.10:4420"]
subsystem = "nqn.2024-08.example:block"
host_nqn = "nqn.2014-08.example:worker-0"
host_id = "9927973b-576a-4b2a-a9dc-46476fbd21e1"
connections = 0

[worker.storage.pools.storage-1]
nguid = "ce523a37-6d45-4c82-8c87-26be7a23ffe0"
"#;
    assert!(
        ClusterSpec::parse(zero_connections).is_err(),
        "connections = 0 must be rejected"
    );

    let bad_overcommit = r#"
[[control]]
name = "ctl-0"
ssh = "ubuntu@10.0.0.1"
at = "10.0.0.1"

[[worker]]
name = "worker-0"
ssh = "ubuntu@10.0.0.2"
at = "10.0.0.2"
overcommit = 0.5

[worker.storage.pools.local-file]
file = "/var/lib/virtax/pool.img"
size = "32GiB"
"#;
    assert!(
        ClusterSpec::parse(bad_overcommit).is_err(),
        "overcommit < 1 must be rejected"
    );

    let zero_put_away = r#"
[[control]]
name = "ctl-0"
ssh = "ubuntu@10.0.0.1"
at = "10.0.0.1"

[[worker]]
name = "worker-0"
ssh = "ubuntu@10.0.0.2"
at = "10.0.0.2"
put_away = { file = "/var/lib/virtax/put-away", size = 0 }

[worker.storage.pools.local-file]
file = "/var/lib/virtax/pool.img"
size = "32GiB"
"#;
    let err = ClusterSpec::parse(zero_put_away).expect_err("put_away.size = 0 must fail");
    assert!(err.to_string().contains("put_away.size"));

    let bad_header_name = r#"
[cluster.telemetry]
endpoint = "https://otel.example.com:4317"
headers = { "bad header name" = "value" }

[[control]]
name = "ctl-0"
ssh = "ubuntu@10.0.0.1"
at = "10.0.0.1"
"#;
    let spec = ClusterSpec::parse(bad_header_name).expect("parses telemetry spec");
    let temp = TempDir::new().expect("temp dir");
    let state = ClusterState::load_or_init(temp.path(), true).expect("init state");
    let err = render_all(&spec, &state)
        .err()
        .expect("invalid OTLP header name must fail Virtax telemetry validation");
    assert!(err.to_string().contains("telemetry"));
}

#[test]
fn storage_systemd_unit_timeout_covers_default_push_before_stop() {
    assert!(
        STORAGE_UNIT.contains("TimeoutStopSec=120s"),
        "virtax-storage.service TimeoutStopSec must exceed default push_before_stop_seconds (100s)"
    );
}

#[test]
fn rejects_missing_default_and_endpoint_issuers() {
    let missing_default_with_auto_ca = r#"
[cluster]
default_issuer = "letsencrypt"

[[control]]
name = "ctl-0"
ssh = "ubuntu@10.0.0.1"
at = "10.0.0.1"
"#;
    let spec = ClusterSpec::parse(missing_default_with_auto_ca).expect("parses spec");
    let temp = TempDir::new().expect("temp dir");
    let state = ClusterState::load_or_init(temp.path(), true).expect("init state");
    let err = render_all(&spec, &state)
        .err()
        .expect("missing default_issuer must fail render");
    assert!(
        err.to_string().contains("cluster.default_issuer"),
        "unexpected error: {err:#}"
    );

    let missing_default_with_custom_issuers = r#"
[cluster]
default_issuer = "missing"

[[cluster.issuers]]
kind = "acme"
name = "letsencrypt"
directory = "https://acme-v02.api.letsencrypt.org/directory"
challenges = ["http-01"]

[[control]]
name = "ctl-0"
ssh = "ubuntu@10.0.0.1"
at = "10.0.0.1"
"#;
    let spec = ClusterSpec::parse(missing_default_with_custom_issuers).expect("parses spec");
    let state = ClusterState::load_or_init(temp.path(), false).expect("init state");
    let err = render_all(&spec, &state)
        .err()
        .expect("missing default_issuer among custom issuers must fail render");
    assert!(
        err.to_string().contains("cluster.default_issuer"),
        "unexpected error: {err:#}"
    );

    let missing_api_issuer = r#"
[cluster.api]
hostname = "api.example.com"
issuer = "nonexistent"

[[control]]
name = "ctl-0"
ssh = "ubuntu@10.0.0.1"
at = "10.0.0.1"
"#;
    let spec = ClusterSpec::parse(missing_api_issuer).expect("parses spec");
    let state = ClusterState::load_or_init(temp.path(), true).expect("init state");
    let err = render_all(&spec, &state)
        .err()
        .expect("missing cluster.api.issuer must fail render");
    assert!(
        err.to_string().contains("cluster.api.issuer"),
        "unexpected error: {err:#}"
    );
}
