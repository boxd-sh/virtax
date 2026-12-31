use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use serde::Deserialize;
use url::Url;

pub const DEFAULT_METRICS_INTERVAL_MS: u64 = 30_000;

pub const RESERVED_RESOURCE_KEYS: [&str; 4] = [
    "service.name",
    "service.version",
    "service.instance.id",
    "virtax.node.name",
];

#[derive(Clone, PartialEq, Eq)]
pub struct SecretValue(String);

impl<'de> Deserialize<'de> for SecretValue {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Text;
        impl serde::de::Visitor<'_> for Text {
            type Value = SecretValue;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a header value as a string")
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<SecretValue, E> {
                Ok(SecretValue(value.to_owned()))
            }

            fn visit_string<E: serde::de::Error>(self, value: String) -> Result<SecretValue, E> {
                Ok(SecretValue(value))
            }
        }
        deserializer
            .deserialize_string(Text)
            .map_err(|_| serde::de::Error::custom("a header value must be a string"))
    }
}

impl SecretValue {
    pub fn new(value: String) -> Self {
        Self(value)
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretValue(..)")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    #[default]
    Grpc,
    Http,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SampleRatio(f64);

impl Eq for SampleRatio {}

impl SampleRatio {
    pub fn new(value: f64) -> Result<Self, ConfigError> {
        validate_ratio(value)?;
        Ok(Self(value))
    }

    pub const fn get(self) -> f64 {
        self.0
    }
}

impl<'de> Deserialize<'de> for SampleRatio {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = f64::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TelemetryConfig {
    pub endpoint: String,
    pub protocol: Option<Protocol>,
    #[serde(default)]
    pub headers: BTreeMap<String, SecretValue>,
    pub traces: Option<bool>,
    pub metrics: Option<bool>,
    pub logs: Option<bool>,
    pub sample: Option<SampleRatio>,
    pub metrics_every: Option<std::num::NonZeroU64>,
    #[serde(default)]
    pub resource: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SamplerChoice {
    AlwaysOn,
    AlwaysOff,
    TraceIdRatio(f64),
    ParentBasedAlwaysOn,
    ParentBasedAlwaysOff,
    ParentBasedTraceIdRatio(f64),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExportSettings {
    pub endpoint: Url,
    pub protocol: Protocol,
    pub headers: BTreeMap<String, SecretValue>,
    pub traces: bool,
    pub metrics: bool,
    pub logs: bool,
    pub sampler: SamplerChoice,
    pub metrics_interval: Duration,
    pub resource: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Resolved {
    Disabled,
    Enabled(ExportSettings),
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("invalid telemetry endpoint {value:?}: {why}")]
    Endpoint { value: String, why: String },
    #[error("invalid telemetry protocol {0:?}: expected grpc or http/protobuf")]
    Protocol(String),
    #[error("invalid telemetry sample ratio {0}: must be between 0 and 1 inclusive")]
    Sample(f64),
    #[error("invalid {variable}: {why}")]
    Env { variable: &'static str, why: String },
    #[error("invalid {at}: {problem}")]
    Header { at: HeadersFrom, problem: Unusable },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeadersFrom {
    Config,
    Environment,
}

impl fmt::Display for HeadersFrom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Config => "telemetry headers",
            Self::Environment => "OTEL_EXPORTER_OTLP_HEADERS",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Unusable {
    #[error("an item is not a key=value pair")]
    NotAPair,
    #[error("an item has an empty key")]
    EmptyKey,
    #[error("the value of {0:?} has an incomplete or invalid percent escape")]
    Escape(String),
    #[error("the value of {0:?} is not UTF-8 once decoded")]
    NotUtf8(String),
    #[error("{0:?} is not a valid header name")]
    Name(String),
    #[error("the value of {0:?} is not a valid header value")]
    Value(String),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message} at line {line}")]
pub struct Unparsed {
    message: String,
    line: usize,
}

impl Unparsed {
    pub fn new(message: &str, span: Option<std::ops::Range<usize>>, text: &str) -> Self {
        let line = span.map_or(0, |span| {
            text.get(..span.start)
                .map_or(0, |before| before.matches('\n').count() + 1)
        });
        Self {
            message: message.trim_end().to_owned(),
            line,
        }
    }
}

pub fn resolve(config: Option<&TelemetryConfig>) -> Result<Resolved, ConfigError> {
    resolve_with(config, |name| std::env::var(name).ok())
}

pub fn resolve_with(
    config: Option<&TelemetryConfig>,
    env: impl Fn(&str) -> Option<String>,
) -> Result<Resolved, ConfigError> {
    if let Some(config) = config {
        validate_config(config)?;
    }
    // A variable set to nothing is read as one not set, as OpenTelemetry's
    // specification of them says: an environment file that names one with no
    // value starts the program as if it did not name it. Spaces are a value.
    let env = |name: &str| env(name).filter(|value| !value.is_empty());

    let disabled = parse_disabled(env("OTEL_SDK_DISABLED").as_deref())?;
    let env_endpoint = env("OTEL_EXPORTER_OTLP_ENDPOINT");
    let env_protocol = parse_env_protocol(env("OTEL_EXPORTER_OTLP_PROTOCOL").as_deref())?;
    let env_headers = parse_pairs(env("OTEL_EXPORTER_OTLP_HEADERS").as_deref())
        .and_then(|pairs| {
            pairs
                .iter()
                .try_for_each(|(key, value)| validate_header(key, value))
                .map(|()| pairs)
        })
        .map_err(|problem| ConfigError::Header {
            at: HeadersFrom::Environment,
            problem,
        })?;
    let env_traces = parse_exporter_toggle(
        "OTEL_TRACES_EXPORTER",
        env("OTEL_TRACES_EXPORTER").as_deref(),
    )?;
    let env_metrics = parse_exporter_toggle(
        "OTEL_METRICS_EXPORTER",
        env("OTEL_METRICS_EXPORTER").as_deref(),
    )?;
    let env_logs =
        parse_exporter_toggle("OTEL_LOGS_EXPORTER", env("OTEL_LOGS_EXPORTER").as_deref())?;
    let env_sampler = parse_env_sampler(
        env("OTEL_TRACES_SAMPLER").as_deref(),
        env("OTEL_TRACES_SAMPLER_ARG").as_deref(),
    )?;
    let env_interval = parse_env_interval(env("OTEL_METRIC_EXPORT_INTERVAL").as_deref())?;
    let env_resource =
        parse_pairs(env("OTEL_RESOURCE_ATTRIBUTES").as_deref()).map_err(|problem| {
            ConfigError::Env {
                variable: "OTEL_RESOURCE_ATTRIBUTES",
                why: problem.to_string(),
            }
        })?;

    let endpoint_str = match env_endpoint.as_deref() {
        Some(value) => Some(value),
        None => config.map(|c| c.endpoint.as_str()),
    };

    let endpoint = match endpoint_str {
        Some(value) => Some(parse_endpoint(value)?),
        None => None,
    };

    if disabled {
        return Ok(Resolved::Disabled);
    }

    let Some(endpoint) = endpoint else {
        return Ok(Resolved::Disabled);
    };

    let protocol = env_protocol
        .or_else(|| config.and_then(|c| c.protocol))
        .unwrap_or(Protocol::Grpc);

    let traces = env_traces
        .or_else(|| config.and_then(|c| c.traces))
        .unwrap_or(true);
    let metrics = env_metrics
        .or_else(|| config.and_then(|c| c.metrics))
        .unwrap_or(true);
    let logs = env_logs
        .or_else(|| config.and_then(|c| c.logs))
        .unwrap_or(true);

    if !traces && !metrics && !logs {
        return Ok(Resolved::Disabled);
    }

    let mut headers = config.map(|c| c.headers.clone()).unwrap_or_default();
    for (key, value) in env_headers {
        headers.insert(key, SecretValue::new(value));
    }

    let sampler = match env_sampler {
        Some(sampler) => sampler,
        None => match config.and_then(|c| c.sample) {
            Some(ratio) => SamplerChoice::ParentBasedTraceIdRatio(ratio.get()),
            None => SamplerChoice::ParentBasedTraceIdRatio(1.0),
        },
    };

    let metrics_interval = match env_interval {
        Some(interval) => interval,
        None => match config.and_then(|c| c.metrics_every) {
            Some(seconds) => Duration::from_secs(seconds.get()),
            None => Duration::from_millis(DEFAULT_METRICS_INTERVAL_MS),
        },
    };

    let mut resource = config.map(|c| c.resource.clone()).unwrap_or_default();
    for (key, value) in env_resource {
        resource.insert(key, value);
    }
    for reserved in RESERVED_RESOURCE_KEYS {
        resource.remove(reserved);
    }

    Ok(Resolved::Enabled(ExportSettings {
        endpoint,
        protocol,
        headers,
        traces,
        metrics,
        logs,
        sampler,
        metrics_interval,
        resource,
    }))
}

pub fn validate_config(config: &TelemetryConfig) -> Result<(), ConfigError> {
    parse_endpoint(&config.endpoint)?;
    if let Some(sample) = config.sample {
        validate_ratio(sample.get())?;
    }
    for (key, value) in &config.headers {
        validate_header(key, value.expose()).map_err(|problem| ConfigError::Header {
            at: HeadersFrom::Config,
            problem,
        })?;
    }
    Ok(())
}

fn validate_header(key: &str, value: &str) -> Result<(), Unusable> {
    let lowered = key.to_ascii_lowercase();
    http::HeaderName::from_bytes(lowered.as_bytes()).map_err(|_| Unusable::Name(key.to_owned()))?;
    http::HeaderValue::from_str(value).map_err(|_| Unusable::Value(key.to_owned()))?;
    Ok(())
}

fn parse_endpoint(raw: &str) -> Result<Url, ConfigError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ConfigError::Endpoint {
            value: raw.to_owned(),
            why: "endpoint cannot be empty".to_owned(),
        });
    }
    let parsed = Url::parse(trimmed).map_err(|error| ConfigError::Endpoint {
        value: raw.to_owned(),
        why: error.to_string(),
    })?;
    match parsed.scheme() {
        "http" | "https" if parsed.has_host() => Ok(parsed),
        "http" | "https" => Err(ConfigError::Endpoint {
            value: raw.to_owned(),
            why: "endpoint must name a host".to_owned(),
        }),
        scheme => Err(ConfigError::Endpoint {
            value: raw.to_owned(),
            why: format!("unsupported scheme {scheme:?}; expected http or https"),
        }),
    }
}

fn validate_ratio(ratio: f64) -> Result<(), ConfigError> {
    if !ratio.is_finite() || !(0.0..=1.0).contains(&ratio) {
        return Err(ConfigError::Sample(ratio));
    }
    Ok(())
}

fn parse_disabled(raw: Option<&str>) -> Result<bool, ConfigError> {
    match raw {
        None => Ok(false),
        Some("true") => Ok(true),
        Some("false") => Ok(false),
        Some(other) => Err(ConfigError::Env {
            variable: "OTEL_SDK_DISABLED",
            why: format!("expected true or false, got {other:?}"),
        }),
    }
}

fn parse_env_protocol(raw: Option<&str>) -> Result<Option<Protocol>, ConfigError> {
    match raw {
        None => Ok(None),
        Some("grpc") => Ok(Some(Protocol::Grpc)),
        Some("http/protobuf") => Ok(Some(Protocol::Http)),
        Some(other) => Err(ConfigError::Protocol(other.to_owned())),
    }
}

fn parse_exporter_toggle(
    variable: &'static str,
    raw: Option<&str>,
) -> Result<Option<bool>, ConfigError> {
    match raw {
        None => Ok(None),
        Some("otlp") => Ok(Some(true)),
        Some("none") => Ok(Some(false)),
        Some(other) => Err(ConfigError::Env {
            variable,
            why: format!("expected otlp or none, got {other:?}"),
        }),
    }
}

fn parse_env_sampler(
    sampler: Option<&str>,
    arg: Option<&str>,
) -> Result<Option<SamplerChoice>, ConfigError> {
    let parse_ratio_arg = |arg: Option<&str>| -> Result<f64, ConfigError> {
        let raw = arg.ok_or(ConfigError::Env {
            variable: "OTEL_TRACES_SAMPLER_ARG",
            why: "required for traceidratio sampler".to_owned(),
        })?;
        let parsed: f64 = raw.trim().parse().map_err(|_| ConfigError::Env {
            variable: "OTEL_TRACES_SAMPLER_ARG",
            why: format!("not a number: {raw:?}"),
        })?;
        validate_ratio(parsed).map_err(|_| ConfigError::Env {
            variable: "OTEL_TRACES_SAMPLER_ARG",
            why: format!("ratio {parsed} must be between 0 and 1 inclusive"),
        })?;
        Ok(parsed)
    };

    match sampler {
        None => {
            if let Some(raw) = arg {
                let ratio = parse_ratio_arg(Some(raw))?;
                return Ok(Some(SamplerChoice::ParentBasedTraceIdRatio(ratio)));
            }
            Ok(None)
        }
        Some("always_on") => Ok(Some(SamplerChoice::AlwaysOn)),
        Some("always_off") => Ok(Some(SamplerChoice::AlwaysOff)),
        Some("traceidratio") => Ok(Some(SamplerChoice::TraceIdRatio(parse_ratio_arg(arg)?))),
        Some("parentbased_always_on") => Ok(Some(SamplerChoice::ParentBasedAlwaysOn)),
        Some("parentbased_always_off") => Ok(Some(SamplerChoice::ParentBasedAlwaysOff)),
        Some("parentbased_traceidratio") => Ok(Some(SamplerChoice::ParentBasedTraceIdRatio(
            parse_ratio_arg(arg)?,
        ))),
        Some(other) => Err(ConfigError::Env {
            variable: "OTEL_TRACES_SAMPLER",
            why: format!("unknown sampler {other:?}"),
        }),
    }
}

fn parse_env_interval(raw: Option<&str>) -> Result<Option<Duration>, ConfigError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let millis: u64 = raw.trim().parse().map_err(|_| ConfigError::Env {
        variable: "OTEL_METRIC_EXPORT_INTERVAL",
        why: format!("expected positive integer milliseconds, got {raw:?}"),
    })?;
    if millis == 0 {
        return Err(ConfigError::Env {
            variable: "OTEL_METRIC_EXPORT_INTERVAL",
            why: "must be greater than zero".to_owned(),
        });
    }
    Ok(Some(Duration::from_millis(millis)))
}

fn parse_pairs(raw: Option<&str>) -> Result<Vec<(String, String)>, Unusable> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let mut pairs = Vec::new();
    for item in trimmed.split(',') {
        let (key, value) = item.trim().split_once('=').ok_or(Unusable::NotAPair)?;
        let key = key.trim();
        if key.is_empty() {
            return Err(Unusable::EmptyKey);
        }
        let decoded = percent_decode(value.trim()).map_err(|bad| match bad {
            Undecodable::Escape => Unusable::Escape(key.to_owned()),
            Undecodable::NotUtf8 => Unusable::NotUtf8(key.to_owned()),
        })?;
        pairs.push((key.to_owned(), decoded));
    }
    Ok(pairs)
}

enum Undecodable {
    Escape,
    NotUtf8,
}

fn percent_decode(input: &str) -> Result<String, Undecodable> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let byte = bytes
                .get(i + 1..i + 3)
                .and_then(|hex| std::str::from_utf8(hex).ok())
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                .ok_or(Undecodable::Escape)?;
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| Undecodable::NotUtf8)
}

pub fn http_signal_url(base: &Url, path: &str) -> String {
    let trimmed = base.as_str().trim_end_matches('/');
    format!("{trimmed}{path}")
}
