use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};
use serde::Serialize;
use virtax_cluster::configuration::{MoveReader, MoveWay};
use virtax_cluster::{Configuration, Overcommit};

use crate::spec::{
    ClusterSpec, ControlNode, IngressNode, NvmeTargetSpec, StoragePoolSpec, TelemetrySpec,
    WorkerNode,
};
use crate::state::ClusterState;

pub struct RenderedCluster {
    pub controls: Vec<RenderedControl>,
    pub workers: Vec<RenderedWorker>,
    pub ingress: Vec<RenderedIngress>,
}

pub struct RenderedControl {
    pub control_toml: String,
    pub console_env: String,
}

pub struct RenderedWorker {
    pub worker_toml: String,
    pub storage_toml: String,
    pub worker_env: String,
}

pub struct RenderedIngress {
    pub ingress_toml: String,
    pub ingress_env: String,
}

pub fn render_all(spec: &ClusterSpec, state: &ClusterState) -> Result<RenderedCluster> {
    let common = build_common_table(spec, state)?;

    let mut controls = Vec::with_capacity(spec.control.len());
    for node in &spec.control {
        let control_toml = render_node_toml(&common, own_for_control(node)?)?;
        validate_virtax_config(&node.name, &control_toml)?;
        let console_listen = node.console_listen_addr()?;
        let console_env = format!(
            "VIRTAX_CONSOLE_LISTEN={console_listen}\nVIRTAX_CONSOLE_CONTROL={}\n",
            node.at
        );
        controls.push(RenderedControl {
            control_toml,
            console_env,
        });
    }

    let mut workers = Vec::with_capacity(spec.worker.len());
    for node in &spec.worker {
        let worker_toml = render_node_toml(&common, own_for_worker(node)?)?;
        validate_virtax_config(&node.name, &worker_toml)?;
        let storage_toml = render_storage_toml(node, spec.cluster.telemetry.as_ref())?;
        let worker_env = render_worker_env(node)?;
        workers.push(RenderedWorker {
            worker_toml,
            storage_toml,
            worker_env,
        });
    }

    let mut ingress = Vec::with_capacity(spec.ingress.len());
    for node in &spec.ingress {
        let ingress_toml = render_node_toml(&common, own_for_ingress(node)?)?;
        validate_virtax_config(&node.name, &ingress_toml)?;
        let ingress_env = render_ingress_env(node);
        ingress.push(RenderedIngress {
            ingress_toml,
            ingress_env,
        });
    }

    Ok(RenderedCluster {
        controls,
        workers,
        ingress,
    })
}

fn build_common_table(
    spec: &ClusterSpec,
    state: &ClusterState,
) -> Result<toml::map::Map<String, toml::Value>> {
    let mut common = toml::map::Map::new();

    let controls: Vec<toml::Value> = spec
        .control
        .iter()
        .map(|node| {
            let mut table = toml::map::Map::new();
            table.insert("name".to_owned(), toml::Value::String(node.name.clone()));
            table.insert("at".to_owned(), toml::Value::String(node.at.clone()));
            toml::Value::Table(table)
        })
        .collect();
    common.insert("controls".to_owned(), toml::Value::Array(controls));
    common.insert("kek".to_owned(), toml::Value::String(state.kek.clone()));
    common.insert(
        "node_key".to_owned(),
        toml::Value::String(state.node_key.clone()),
    );

    if let Some(addresses) = &spec.cluster.addresses {
        common.insert(
            "addresses".to_owned(),
            toml::Value::String(addresses.clone()),
        );
    }
    if !spec.cluster.name_servers.is_empty() {
        common.insert(
            "name_servers".to_owned(),
            toml::Value::Array(
                spec.cluster
                    .name_servers
                    .iter()
                    .cloned()
                    .map(toml::Value::String)
                    .collect(),
            ),
        );
    }
    if !spec.cluster.ranges.is_empty() {
        common.insert(
            "ranges".to_owned(),
            toml::Value::Array(spec.cluster.ranges.clone()),
        );
    }
    if let Some(api) = &spec.cluster.api {
        common.insert("api".to_owned(), api.clone());
    }
    if let Some(console) = &spec.cluster.console {
        common.insert("console".to_owned(), console.clone());
    }
    if let Some(sign_in) = &spec.cluster.sign_in {
        common.insert("sign_in".to_owned(), sign_in.clone());
    }
    if let Some(sessions_last) = spec.cluster.sessions_last {
        common.insert(
            "sessions_last".to_owned(),
            toml::Value::Integer(
                i64::try_from(sessions_last)
                    .context("cluster.sessions_last exceeds TOML integer range")?,
            ),
        );
    }
    if let Some(dead_after) = spec.cluster.dead_after {
        common.insert(
            "dead_after".to_owned(),
            toml::Value::Integer(
                i64::try_from(dead_after)
                    .context("cluster.dead_after exceeds TOML integer range")?,
            ),
        );
    }
    if let Some(left_behind) = spec.cluster.left_behind {
        common.insert(
            "left_behind".to_owned(),
            toml::Value::Integer(
                i64::try_from(left_behind)
                    .context("cluster.left_behind exceeds TOML integer range")?,
            ),
        );
    }
    if !spec.cluster.host_services.is_empty() {
        common.insert(
            "host_services".to_owned(),
            toml::Value::Array(spec.cluster.host_services.clone()),
        );
    }
    if !spec.cluster.guest_services.is_empty() {
        common.insert(
            "guest_services".to_owned(),
            toml::Value::Array(spec.cluster.guest_services.clone()),
        );
    }
    if let Some(telemetry) = &spec.cluster.telemetry {
        common.insert("telemetry".to_owned(), toml::Value::try_from(telemetry)?);
    }

    if spec.cluster.issuers.is_empty() {
        let Some(cert) = &state.ca_cert_pem else {
            bail!("default CA certificate was not initialized");
        };
        let Some(key) = &state.ca_key_pem else {
            bail!("default CA key was not initialized");
        };
        let mut ca = toml::map::Map::new();
        ca.insert("kind".to_owned(), toml::Value::String("ca".to_owned()));
        ca.insert("name".to_owned(), toml::Value::String("default".to_owned()));
        ca.insert("certificate".to_owned(), toml::Value::String(cert.clone()));
        ca.insert("key".to_owned(), toml::Value::String(key.clone()));
        common.insert(
            "issuers".to_owned(),
            toml::Value::Array(vec![toml::Value::Table(ca)]),
        );
        let default_issuer = spec
            .cluster
            .default_issuer
            .clone()
            .unwrap_or_else(|| "default".to_owned());
        common.insert(
            "default_issuer".to_owned(),
            toml::Value::String(default_issuer),
        );
    } else {
        common.insert(
            "issuers".to_owned(),
            toml::Value::Array(spec.cluster.issuers.clone()),
        );
        if let Some(default_issuer) = &spec.cluster.default_issuer {
            common.insert(
                "default_issuer".to_owned(),
                toml::Value::String(default_issuer.clone()),
            );
        }
    }

    Ok(common)
}

fn own_for_control(node: &ControlNode) -> Result<toml::map::Map<String, toml::Value>> {
    let mut own = toml::map::Map::new();
    own.insert("name".to_owned(), toml::Value::String(node.name.clone()));
    own.insert("at".to_owned(), toml::Value::String(node.at.clone()));
    own.insert(
        "listen".to_owned(),
        toml::Value::String(node.listen_ip()?.to_string()),
    );
    own.insert(
        "keep".to_owned(),
        toml::Value::String("/var/lib/virtax".to_owned()),
    );
    Ok(own)
}

fn own_for_worker(node: &WorkerNode) -> Result<toml::map::Map<String, toml::Value>> {
    let mut own = toml::map::Map::new();
    own.insert("name".to_owned(), toml::Value::String(node.name.clone()));
    own.insert("at".to_owned(), toml::Value::String(node.at.to_string()));
    own.insert(
        "listen".to_owned(),
        toml::Value::String(node.listen_ip().to_string()),
    );
    if let Some(spare) = node.spare {
        own.insert("spare".to_owned(), toml::Value::Integer(i64::from(spare)));
    }
    if let Some(overcommit) = node.overcommit {
        let value = match overcommit {
            Overcommit::Times(times) => toml::Value::Float(times),
            Overcommit::Disabled => toml::Value::String("disabled".to_owned()),
        };
        own.insert("overcommit".to_owned(), value);
    }
    if let Some(put_away) = &node.put_away {
        let file = put_away
            .file
            .to_str()
            .with_context(|| format!("worker '{}' put_away.file must be valid UTF-8", node.name))?;
        let mut table = toml::map::Map::new();
        table.insert("file".to_owned(), toml::Value::String(file.to_owned()));
        table.insert(
            "size".to_owned(),
            toml::Value::Integer(i64::try_from(put_away.size.0).with_context(|| {
                format!(
                    "worker '{}' put_away.size exceeds TOML integer range",
                    node.name
                )
            })?),
        );
        if let Some(keep) = put_away.keep {
            table.insert(
                "keep".to_owned(),
                toml::Value::Integer(i64::try_from(keep.0).with_context(|| {
                    format!(
                        "worker '{}' put_away.keep exceeds TOML integer range",
                        node.name
                    )
                })?),
            );
        }
        own.insert("put_away".to_owned(), toml::Value::Table(table));
    }
    if let Some(longest) = node.longest {
        own.insert(
            "longest".to_owned(),
            toml::Value::Integer(i64::from(longest)),
        );
    }
    if let Some(move_way) = node.move_way {
        let way = match move_way {
            MoveWay::Straight => "straight",
            MoveWay::Pool => "pool",
        };
        own.insert("move_way".to_owned(), toml::Value::String(way.to_owned()));
    }
    if let Some(move_reader) = node.move_reader {
        let reader = match move_reader {
            MoveReader::Mapping => "mapping",
            MoveReader::Module => "module",
        };
        own.insert(
            "move_reader".to_owned(),
            toml::Value::String(reader.to_owned()),
        );
    }
    if let Some(move_self_check) = node.move_self_check {
        own.insert(
            "move_self_check".to_owned(),
            toml::Value::Boolean(move_self_check),
        );
    }
    own.insert(
        "keep".to_owned(),
        toml::Value::String("/var/lib/virtax".to_owned()),
    );
    Ok(own)
}

fn own_for_ingress(node: &IngressNode) -> Result<toml::map::Map<String, toml::Value>> {
    let mut own = toml::map::Map::new();
    own.insert("name".to_owned(), toml::Value::String(node.name.clone()));
    own.insert("at".to_owned(), toml::Value::String(node.at.clone()));
    own.insert(
        "listen".to_owned(),
        toml::Value::String(node.listen_ip()?.to_string()),
    );
    own.insert(
        "addresses".to_owned(),
        toml::Value::Array(
            node.addresses
                .iter()
                .cloned()
                .map(toml::Value::String)
                .collect(),
        ),
    );
    if let Some(dns) = &node.dns {
        own.insert("dns".to_owned(), toml::Value::try_from(dns)?);
    }
    own.insert(
        "keep".to_owned(),
        toml::Value::String("/var/lib/virtax".to_owned()),
    );
    Ok(own)
}

fn render_node_toml(
    common: &toml::map::Map<String, toml::Value>,
    own: toml::map::Map<String, toml::Value>,
) -> Result<String> {
    let mut doc = toml::map::Map::new();
    doc.insert("common".to_owned(), toml::Value::Table(common.clone()));
    doc.insert("own".to_owned(), toml::Value::Table(own));
    toml::to_string_pretty(&toml::Value::Table(doc)).context("failed to serialize node TOML")
}

fn validate_virtax_config(node: &str, text: &str) -> Result<()> {
    let parsed: Configuration = toml::from_str(text).with_context(|| {
        format!("rendered configuration for node '{node}' is not valid for Virtax")
    })?;
    if let Some(telemetry) = &parsed.common.telemetry {
        virtax_program::telemetry::config::validate_config(telemetry).with_context(|| {
            format!("rendered telemetry configuration for node '{node}' is not valid for Virtax")
        })?;
    }
    validate_issuers(&parsed.common)?;
    parsed.check().with_context(|| {
        format!("rendered configuration for node '{node}' failed Virtax checks")
    })?;
    Ok(())
}

fn validate_issuers(common: &virtax_cluster::Common) -> Result<()> {
    let names: Vec<&str> = common
        .issuers
        .iter()
        .map(|issuer| issuer.name().as_str())
        .collect();
    let check_ref = |field: &str, wanted: &str| -> Result<()> {
        if !names.contains(&wanted) {
            bail!(
                "{field} {wanted:?} does not match any configured issuer (configured: {})",
                names.join(", ")
            );
        }
        Ok(())
    };
    if let Some(default_issuer) = &common.default_issuer {
        check_ref("cluster.default_issuer", default_issuer.as_str())?;
    }
    if let Some(issuer) = common.api.as_ref().and_then(|api| api.issuer.as_ref()) {
        check_ref("cluster.api.issuer", issuer.as_str())?;
    }
    if let Some(issuer) = common
        .console
        .as_ref()
        .and_then(|console| console.issuer.as_ref())
    {
        check_ref("cluster.console.issuer", issuer.as_str())?;
    }
    Ok(())
}

#[derive(Serialize)]
struct StorageToml<'a> {
    node: &'a str,
    local: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    chunk: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    queues: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    push_before_stop_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    telemetry: Option<&'a TelemetrySpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<&'a NvmeTargetSpec>,
    pools: BTreeMap<&'a str, RenderedStoragePool<'a>>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum RenderedStoragePool<'a> {
    Namespace { nguid: &'a str },
    File { file: &'a str, size: u64 },
}

fn render_storage_toml(node: &WorkerNode, telemetry: Option<&TelemetrySpec>) -> Result<String> {
    let pools = node
        .storage
        .pools
        .iter()
        .map(|(name, pool)| {
            let rendered = match pool {
                StoragePoolSpec::Namespace { nguid } => RenderedStoragePool::Namespace { nguid },
                StoragePoolSpec::File { file, size } => {
                    RenderedStoragePool::File { file, size: size.0 }
                }
            };
            (name.as_str(), rendered)
        })
        .collect();
    let storage = StorageToml {
        node: &node.name,
        local: &node.storage.local,
        chunk: node.storage.chunk,
        queues: node.storage.queues.map(std::num::NonZero::get),
        push_before_stop_seconds: node.storage.push_before_stop_seconds,
        telemetry,
        target: node.storage.target.as_ref(),
        pools,
    };
    toml::to_string_pretty(&storage).with_context(|| {
        format!(
            "failed to serialize storage.toml for worker '{}'",
            node.name
        )
    })
}

fn render_worker_env(node: &WorkerNode) -> Result<String> {
    let mut args = Vec::new();
    if let Some(outside) = &node.outside {
        args.push("--outside".to_owned());
        args.push(outside.clone());
    }
    for stretch in node.resolved_stretches()? {
        args.push("--stretch".to_owned());
        args.push(stretch.to_flag_value());
    }
    if let Some(scratch) = &node.scratch {
        args.push("--scratch".to_owned());
        args.push(scratch.clone());
    }
    if let Some(vmm_assets) = &node.vmm_assets {
        args.push("--vmm-assets".to_owned());
        args.push(vmm_assets.clone());
    }
    Ok(format!("VIRTAX_WORKER_ARGS=\"{}\"\n", args.join(" ")))
}

fn render_ingress_env(node: &IngressNode) -> String {
    if node.edge.is_empty() {
        return "VIRTAX_INGRESS_ARGS=\"\"\n".to_owned();
    }
    let mut args = Vec::new();
    for card in &node.edge {
        args.push("--edge".to_owned());
        args.push(card.clone());
    }
    format!("VIRTAX_INGRESS_ARGS=\"{}\"\n", args.join(" "))
}
