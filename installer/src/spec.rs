use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::num::{NonZeroU16, NonZeroU64, NonZeroUsize};
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use virtax_cluster::Overcommit;
use virtax_cluster::configuration::{MoveReader, MoveWay, PutAway, Size};

pub const DEFAULT_RELEASE_URL: &str = "https://storage.googleapis.com/virtax-releases";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClusterSpec {
    #[serde(default)]
    pub release: ReleaseSpec,
    #[serde(default)]
    pub cluster: ClusterConfig,
    #[serde(default)]
    pub control: Vec<ControlNode>,
    #[serde(default)]
    pub worker: Vec<WorkerNode>,
    #[serde(default)]
    pub ingress: Vec<IngressNode>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseSpec {
    /// Base HTTPS URL of the GCS bucket/prefix hosting `releases/<version>/...`
    #[serde(default = "default_release_url")]
    pub url: String,
    /// Release version to install, or `"latest"` to follow `releases/latest`
    #[serde(default = "latest")]
    pub version: String,
}

impl Default for ReleaseSpec {
    fn default() -> Self {
        Self {
            url: default_release_url(),
            version: latest(),
        }
    }
}

fn default_release_url() -> String {
    DEFAULT_RELEASE_URL.to_owned()
}

fn latest() -> String {
    "latest".to_owned()
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClusterConfig {
    /// Overlay CIDR for machines (defaults to Virtax's 10.64.0.0/10)
    pub addresses: Option<String>,
    /// Upstream DNS servers for machines (e.g. ["1.1.1.1", "8.8.8.8"])
    #[serde(default = "default_name_servers")]
    pub name_servers: Vec<String>,
    /// Public address ranges for ports and hosts
    #[serde(default)]
    pub ranges: Vec<toml::Value>,
    /// Optional public API hostname config (`[cluster.api]`)
    pub api: Option<toml::Value>,
    /// Optional public console hostname config (`[cluster.console]`)
    pub console: Option<toml::Value>,
    /// Optional OIDC sign-in provider (`[cluster.sign_in]`)
    pub sign_in: Option<toml::Value>,
    /// How long browser/OIDC sessions remain valid in seconds (defaults to 30 days)
    pub sessions_last: Option<u64>,
    /// Optional certificate issuers (`[[cluster.issuers]]`); if omitted, a self-signed CA issuer `"default"` is generated
    #[serde(default)]
    pub issuers: Vec<toml::Value>,
    /// Name of the default certificate issuer (defaults to `"default"` when no custom issuers are supplied)
    pub default_issuer: Option<String>,
    /// Seconds without a heartbeat before a node is considered dead (defaults to 30)
    pub dead_after: Option<u64>,
    /// Seconds a moved machine's existing outbound connections keep forwarding via its old worker (defaults to 3600)
    pub left_behind: Option<u64>,
    /// Optional host services (`[[cluster.host_services]]`)
    #[serde(default)]
    pub host_services: Vec<toml::Value>,
    /// Optional guest services (`[[cluster.guest_services]]`)
    #[serde(default)]
    pub guest_services: Vec<toml::Value>,
    /// Optional OpenTelemetry configuration (`[cluster.telemetry]`)
    pub telemetry: Option<TelemetrySpec>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TelemetrySpec {
    pub endpoint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traces: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logs: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics_every: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub resource: BTreeMap<String, String>,
}

impl std::fmt::Debug for TelemetrySpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let headers: BTreeMap<&str, &str> = self
            .headers
            .keys()
            .map(|k| (k.as_str(), "<redacted>"))
            .collect();
        f.debug_struct("TelemetrySpec")
            .field("endpoint", &self.endpoint)
            .field("protocol", &self.protocol)
            .field("headers", &headers)
            .field("traces", &self.traces)
            .field("metrics", &self.metrics)
            .field("logs", &self.logs)
            .field("sample", &self.sample)
            .field("metrics_every", &self.metrics_every)
            .field("resource", &self.resource)
            .finish()
    }
}

impl TelemetrySpec {
    pub fn validate(&self) -> Result<()> {
        let parsed = reqwest::Url::parse(&self.endpoint).with_context(|| {
            format!(
                "cluster.telemetry.endpoint {:?} is not a valid URL",
                self.endpoint
            )
        })?;
        match parsed.scheme() {
            "http" | "https" => {}
            scheme => bail!(
                "cluster.telemetry.endpoint must use http or https, got {:?}",
                scheme
            ),
        }
        if parsed.host_str().is_none() {
            bail!(
                "cluster.telemetry.endpoint {:?} must include a host",
                self.endpoint
            );
        }
        if let Some(protocol) = &self.protocol
            && !matches!(protocol.as_str(), "grpc" | "http")
        {
            bail!(
                "cluster.telemetry.protocol must be 'grpc' or 'http', got {:?}",
                protocol
            );
        }
        if let Some(sample) = self.sample
            && (!sample.is_finite() || !(0.0..=1.0).contains(&sample))
        {
            bail!(
                "cluster.telemetry.sample must be between 0 and 1, got {}",
                sample
            );
        }
        if let Some(0) = self.metrics_every {
            bail!("cluster.telemetry.metrics_every must be positive");
        }
        for key in self.headers.keys() {
            if key.trim().is_empty() {
                bail!("cluster.telemetry.headers cannot have an empty header name");
            }
        }
        Ok(())
    }
}

fn default_name_servers() -> Vec<String> {
    vec!["1.1.1.1".to_owned(), "8.8.8.8".to_owned()]
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlNode {
    pub name: String,
    /// SSH target (e.g. "ubuntu@10.20.63.10" or an ~/.ssh/config alias)
    pub ssh: String,
    /// Cluster-reachable IP/address for this control node
    pub at: String,
    /// Listen IP for control plane ports (defaults to `at`)
    pub listen: Option<IpAddr>,
    /// Console HTTP listen socket (defaults to `<listen>:7480`)
    pub console_listen: Option<SocketAddr>,
}

impl ControlNode {
    pub fn listen_ip(&self) -> Result<IpAddr> {
        match self.listen {
            Some(ip) => Ok(ip),
            None => self.at.parse::<IpAddr>().with_context(|| {
                format!(
                    "control node '{}' must set `listen` when `at` ({:?}) is not an IP address",
                    self.name, self.at
                )
            }),
        }
    }

    pub fn console_listen_addr(&self) -> Result<SocketAddr> {
        match self.console_listen {
            Some(addr) => Ok(addr),
            None => Ok(SocketAddr::new(self.listen_ip()?, 7480)),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerNode {
    pub name: String,
    pub ssh: String,
    /// Underlay IPv4 address for this worker
    pub at: Ipv4Addr,
    /// Listen IP (defaults to `at`)
    pub listen: Option<IpAddr>,
    /// Outbound network interface for VM egress NAT (e.g. "eth0", "ens3")
    pub outside: Option<String>,
    /// Number of VMM processes started in advance on this worker (defaults to 2)
    pub spare: Option<u32>,
    /// Memory overcommit ratio (`>= 1.0`, or `"disabled"`; defaults to `2.0`)
    pub overcommit: Option<Overcommit>,
    /// Optional host-module swap file for cold guest memory pages (`{ file, size, keep? }`)
    pub put_away: Option<PutAway>,
    /// Maximum memory layer chain length per region before background merge (defaults to 8)
    pub longest: Option<u32>,
    /// How machines move away from this worker: `"straight"` (live rounds, default) or `"pool"`
    pub move_way: Option<MoveWay>,
    /// How a moving machine's memory is read: `"mapping"` (default) or `"module"`
    pub move_reader: Option<MoveReader>,
    /// Whether host-module move reads are cross-checked against a mapping (default false)
    pub move_self_check: Option<bool>,
    /// Optional directory for OCI image conversion scratch files (`--scratch`)
    pub scratch: Option<String>,
    /// Optional directory for VMM assets cache (`--vmm-assets`)
    pub vmm_assets: Option<String>,
    /// Optional initial byte slices of shared NVMe pools owned by this worker
    /// (e.g. ["storage-1:0..512GiB"] or ["storage-1:0:549755813888"]).
    /// Omit to let the cluster dynamically assign and reclaim 64 GiB pool pieces.
    #[serde(default)]
    pub stretches: Vec<String>,
    /// Storage configuration (NVMe-oF namespaces or file-backed pools)
    pub storage: WorkerStorageSpec,
}

impl WorkerNode {
    pub fn listen_ip(&self) -> IpAddr {
        self.listen.unwrap_or(IpAddr::V4(self.at))
    }

    pub fn resolved_stretches(&self) -> Result<Vec<ResolvedStretch>> {
        self.stretches
            .iter()
            .map(|stretch| parse_stretch(&self.name, stretch, &self.storage.pools))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedStretch {
    pub pool: String,
    pub from: u64,
    pub to: u64,
}

impl ResolvedStretch {
    pub fn to_flag_value(&self) -> String {
        format!("{}:{}:{}", self.pool, self.from, self.to)
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerStorageSpec {
    /// Local write cache directory on the worker (defaults to `/var/lib/virtax/storage`)
    #[serde(default = "default_storage_local")]
    pub local: String,
    pub chunk: Option<u64>,
    pub queues: Option<NonZeroU16>,
    /// Seconds the storage server keeps pushing unpushed writes to the pool on shutdown (defaults to 100)
    pub push_before_stop_seconds: Option<u64>,
    /// Shared NVMe-oF TCP target (required when any pool uses `nguid`)
    pub target: Option<NvmeTargetSpec>,
    pub pools: BTreeMap<String, StoragePoolSpec>,
}

fn default_storage_local() -> String {
    "/var/lib/virtax/storage".to_owned()
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NvmeTargetSpec {
    pub paths: Vec<SocketAddr>,
    pub subsystem: String,
    pub host_nqn: String,
    pub host_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connections: Option<NonZeroUsize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<NonZeroU64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum StoragePoolSpec {
    Namespace { nguid: String },
    File { file: String, size: Size },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IngressNode {
    pub name: String,
    pub ssh: String,
    pub at: String,
    pub listen: Option<IpAddr>,
    /// Outside addresses/CIDRs served by this ingress node
    pub addresses: Vec<String>,
    /// Optional authoritative DNS listener on this ingress node
    pub dns: Option<IngressDnsSpec>,
    /// Optional network interfaces to attach edge eBPF programs to (`--edge`)
    #[serde(default)]
    pub edge: Vec<String>,
}

impl IngressNode {
    pub fn listen_ip(&self) -> Result<IpAddr> {
        match self.listen {
            Some(ip) => Ok(ip),
            None => self.at.parse::<IpAddr>().with_context(|| {
                format!(
                    "ingress node '{}' must set `listen` when `at` ({:?}) is not an IP address",
                    self.name, self.at
                )
            }),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IngressDnsSpec {
    pub address: String,
    pub name: String,
}

impl ClusterSpec {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("invalid cluster spec in {}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Self> {
        let spec: Self = toml::from_str(text).context("failed to parse TOML")?;
        spec.validate()?;
        Ok(spec)
    }

    pub fn validate(&self) -> Result<()> {
        let url = self.release.url.trim();
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            bail!(
                "release.url must be an http:// or https:// URL (got {:?})",
                self.release.url
            );
        }
        if self.release.version.trim().is_empty() {
            bail!("release.version cannot be empty");
        }

        if let Some(telemetry) = &self.cluster.telemetry {
            telemetry.validate()?;
        }

        if self.control.len() != 1 && self.control.len() != 3 {
            bail!(
                "cluster must define 1 or 3 [[control]] nodes (got {})",
                self.control.len()
            );
        }

        let mut names = BTreeSet::new();
        for node in &self.control {
            check_unique_name(&mut names, &node.name, "control")?;
            check_non_empty(&node.ssh, "control.ssh", &node.name)?;
            check_non_empty(&node.at, "control.at", &node.name)?;
            node.console_listen_addr()?;
        }

        // Track (from, to, worker_name, pool_name) per normalized NVMe namespace NGUID so no two
        // workers accidentally allocate from overlapping ranges of the same shared namespace.
        let mut by_nguid: BTreeMap<String, Vec<(u64, u64, String, String)>> = BTreeMap::new();

        for node in &self.worker {
            check_unique_name(&mut names, &node.name, "worker")?;
            check_non_empty(&node.ssh, "worker.ssh", &node.name)?;
            if let Some(outside) = &node.outside {
                check_non_empty(outside, "worker.outside", &node.name)?;
                if outside.chars().any(char::is_whitespace) {
                    bail!(
                        "worker '{}' outside interface {:?} cannot contain whitespace",
                        node.name,
                        outside
                    );
                }
            }
            if let Some(scratch) = &node.scratch {
                check_non_empty(scratch, "worker.scratch", &node.name)?;
                if scratch.chars().any(char::is_whitespace) {
                    bail!(
                        "worker '{}' scratch path {:?} cannot contain whitespace",
                        node.name,
                        scratch
                    );
                }
            }
            if let Some(vmm_assets) = &node.vmm_assets {
                check_non_empty(vmm_assets, "worker.vmm_assets", &node.name)?;
                if vmm_assets.chars().any(char::is_whitespace) {
                    bail!(
                        "worker '{}' vmm_assets path {:?} cannot contain whitespace",
                        node.name,
                        vmm_assets
                    );
                }
            }
            if let Some(put_away) = &node.put_away {
                let file = put_away.file.to_str().ok_or_else(|| {
                    anyhow::anyhow!("worker '{}' put_away.file must be valid UTF-8", node.name)
                })?;
                check_non_empty(file, "worker.put_away.file", &node.name)?;
                if put_away.size.0 == 0 {
                    bail!(
                        "worker '{}' put_away.size must be greater than zero",
                        node.name
                    );
                }
            }
            if let Some(target) = &node.storage.target {
                if target.paths.is_empty() {
                    bail!(
                        "worker '{}' storage.target.paths must contain at least one NVMe-oF endpoint",
                        node.name
                    );
                }
                check_non_empty(&target.subsystem, "storage.target.subsystem", &node.name)?;
                check_non_empty(&target.host_nqn, "storage.target.host_nqn", &node.name)?;
                normalize_uuid_hex(&target.host_id, "storage.target.host_id", &node.name)?;
            }
            if let Some(chunk) = node.storage.chunk
                && (chunk == 0 || !chunk.is_multiple_of(4096))
            {
                bail!(
                    "worker '{}' storage.chunk ({chunk}) must be a non-zero multiple of 4096",
                    node.name
                );
            }
            if node.storage.pools.is_empty() {
                bail!(
                    "worker '{}' must configure at least one pool under storage.pools",
                    node.name
                );
            }

            let mut pool_nguids = BTreeMap::new();
            for (pool_name, pool) in &node.storage.pools {
                match pool {
                    StoragePoolSpec::Namespace { nguid } => {
                        if node.storage.target.is_none() {
                            bail!(
                                "worker '{}' storage pool '{pool_name}' uses an NVMe namespace, so [worker.storage.target] is required",
                                node.name
                            );
                        }
                        let normalized = normalize_uuid_hex(
                            nguid,
                            &format!("storage.pools.{pool_name}.nguid"),
                            &node.name,
                        )?;
                        pool_nguids.insert(pool_name.as_str(), normalized);
                    }
                    StoragePoolSpec::File { file, size } => {
                        check_non_empty(
                            file,
                            &format!("storage.pools.{pool_name}.file"),
                            &node.name,
                        )?;
                        if size.0 == 0 {
                            bail!(
                                "worker '{}' storage.pools.{pool_name}.size must be greater than zero",
                                node.name
                            );
                        }
                    }
                }
            }

            for stretch in node.resolved_stretches()? {
                if let Some(nguid) = pool_nguids.get(stretch.pool.as_str()) {
                    by_nguid.entry(nguid.clone()).or_default().push((
                        stretch.from,
                        stretch.to,
                        node.name.clone(),
                        stretch.pool,
                    ));
                }
            }
        }

        for (nguid, mut spans) in by_nguid {
            spans.sort_by_key(|(from, to, _, _)| (*from, *to));
            for pair in spans.windows(2) {
                let (a_from, a_to, a_worker, a_pool) = &pair[0];
                let (b_from, b_to, b_worker, b_pool) = &pair[1];
                if b_from < a_to {
                    bail!(
                        "overlapping worker stretches on NVMe namespace {nguid}: worker '{a_worker}' ({a_pool}:{a_from}..{a_to}) overlaps worker '{b_worker}' ({b_pool}:{b_from}..{b_to}); each worker must own a disjoint byte range of a shared namespace"
                    );
                }
            }
        }

        for node in &self.ingress {
            check_unique_name(&mut names, &node.name, "ingress")?;
            check_non_empty(&node.ssh, "ingress.ssh", &node.name)?;
            check_non_empty(&node.at, "ingress.at", &node.name)?;
            node.listen_ip()?;
            if node.addresses.is_empty() {
                bail!(
                    "ingress '{}' must list at least one outside address in `addresses`",
                    node.name
                );
            }
            for card in &node.edge {
                if card.is_empty() || card.chars().any(char::is_whitespace) {
                    bail!(
                        "ingress '{}' edge interface {:?} must be non-empty without whitespace",
                        node.name,
                        card
                    );
                }
            }
        }

        Ok(())
    }
}

fn check_unique_name(names: &mut BTreeSet<String>, name: &str, role: &str) -> Result<()> {
    if name.trim().is_empty() {
        bail!("{role} node name cannot be empty");
    }
    if name.chars().any(char::is_whitespace) {
        bail!("{role} node name {name:?} cannot contain whitespace");
    }
    if !names.insert(name.to_owned()) {
        bail!("duplicate node name {name:?}");
    }
    Ok(())
}

fn check_non_empty(value: &str, field: &str, node: &str) -> Result<()> {
    if value.trim().is_empty() {
        bail!("{field} for node '{node}' cannot be empty");
    }
    Ok(())
}

fn normalize_uuid_hex(value: &str, field: &str, node: &str) -> Result<String> {
    let hex: String = value
        .chars()
        .filter(|c| *c != '-')
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!(
            "{field} for worker '{node}' must be 32 hex digits (with or without dashes), got {value:?}"
        );
    }
    Ok(hex)
}

pub fn parse_stretch(
    node: &str,
    stretch: &str,
    pools: &BTreeMap<String, StoragePoolSpec>,
) -> Result<ResolvedStretch> {
    if stretch.chars().any(char::is_whitespace) {
        bail!("worker '{node}' stretch {stretch:?} cannot contain whitespace");
    }
    let Some((pool, rest)) = stretch.split_once(':') else {
        bail!(
            "worker '{node}' stretch {stretch:?} must have format POOL:FROM..TO (e.g. storage-1:0..512GiB) or POOL:FROM:TO"
        );
    };
    let (from_raw, to_raw) = if let Some((from, to)) = rest.split_once("..") {
        if to.contains("..") || to.contains(':') {
            bail!(
                "worker '{node}' stretch {stretch:?} must have format POOL:FROM..TO or POOL:FROM:TO"
            );
        }
        (from, to)
    } else if let Some((from, to)) = rest.split_once(':') {
        if to.contains(':') {
            bail!(
                "worker '{node}' stretch {stretch:?} must have format POOL:FROM..TO or POOL:FROM:TO"
            );
        }
        (from, to)
    } else {
        bail!(
            "worker '{node}' stretch {stretch:?} must have format POOL:FROM..TO (e.g. storage-1:0..512GiB) or POOL:FROM:TO"
        );
    };

    if !pools.contains_key(pool) {
        bail!("worker '{node}' stretch {stretch:?} references unknown pool {pool:?}");
    }
    let from = parse_bytes(from_raw)
        .with_context(|| format!("worker '{node}' stretch {stretch:?} has invalid start offset"))?;
    let to = parse_bytes(to_raw)
        .with_context(|| format!("worker '{node}' stretch {stretch:?} has invalid end offset"))?;
    if to <= from {
        bail!("worker '{node}' stretch {stretch:?} must have end > start");
    }
    Ok(ResolvedStretch {
        pool: pool.to_owned(),
        from,
        to,
    })
}

fn parse_bytes(text: &str) -> Result<u64> {
    if text.is_empty() {
        bail!("byte size cannot be empty");
    }
    let split = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let (digits, unit) = text.split_at(split);
    if digits.is_empty() {
        bail!("invalid byte size {text:?}");
    }
    let value: u64 = digits
        .parse()
        .with_context(|| format!("invalid byte size {text:?}"))?;
    let multiplier: u64 = match unit.to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "kib" | "k" => 1 << 10,
        "mib" | "m" => 1 << 20,
        "gib" | "g" => 1 << 30,
        "tib" | "t" => 1 << 40,
        "kb" => 1_000,
        "mb" => 1_000_000,
        "gb" => 1_000_000_000,
        "tb" => 1_000_000_000_000,
        _ => bail!(
            "unknown size unit {unit:?} in {text:?} (use B, KiB, MiB, GiB, TiB, KB, MB, GB, TB)"
        ),
    };
    value
        .checked_mul(multiplier)
        .ok_or_else(|| anyhow::anyhow!("byte size {text:?} overflows u64"))
}
