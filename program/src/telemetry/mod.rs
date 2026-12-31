#[cfg(feature = "config")]
pub mod config;
#[cfg(feature = "otel")]
pub mod export;
#[cfg(feature = "otel-vmm")]
pub mod grpc;
#[cfg(feature = "otel-vmm")]
pub mod http;
pub mod metrics;
#[cfg(feature = "otel-vmm")]
pub mod propagate;
#[cfg(feature = "otel-vmm")]
mod setup;
#[cfg(feature = "otel-vmm")]
pub mod vmm;

#[cfg(feature = "config")]
pub use config::{
    ConfigError, ExportSettings, Protocol, Resolved, SampleRatio, SamplerChoice, SecretValue,
    TelemetryConfig,
};
#[cfg(feature = "otel")]
pub use export::VmmForwarder;
#[cfg(feature = "otel-vmm")]
pub use setup::*;
#[cfg(feature = "otel-vmm")]
pub use vmm::{BatchKind, VmmBatch, VmmSink, VmmTelemetry};

#[cfg(all(test, feature = "otel"))]
mod tests {
    use std::collections::{BTreeMap, HashMap};
    use std::time::Duration;

    use opentelemetry::trace::{
        Link, SpanContext, SpanId, SpanKind, TraceFlags, TraceId, TraceState,
    };
    use opentelemetry_sdk::trace::{Sampler, SamplingDecision, ShouldSample};

    use super::config::{
        ConfigError, Protocol, Resolved, SampleRatio, SamplerChoice, SecretValue, TelemetryConfig,
        http_signal_url, resolve_with,
    };
    use super::grpc::{FailureClass, GuestCallKind, classify_guest_method};
    use super::propagate::VirtaxSampler;

    fn sample_config() -> TelemetryConfig {
        TelemetryConfig {
            endpoint: "http://10.0.0.5:4317".to_owned(),
            protocol: None,
            headers: BTreeMap::from([(
                "authorization".to_owned(),
                SecretValue::new("Bearer secret-1".to_owned()),
            )]),
            traces: None,
            metrics: None,
            logs: None,
            sample: Some(SampleRatio::new(0.25).expect("valid ratio")),
            metrics_every: Some(std::num::NonZeroU64::new(15).expect("non-zero")),
            resource: BTreeMap::from([("cluster.name".to_owned(), "prod".to_owned())]),
        }
    }

    #[test]
    fn env_overrides_and_merges_config() {
        let config = sample_config();
        let env = HashMap::from([
            ("OTEL_EXPORTER_OTLP_PROTOCOL", "http/protobuf"),
            ("OTEL_EXPORTER_OTLP_HEADERS", "x-extra=hello%20world"),
            ("OTEL_METRIC_EXPORT_INTERVAL", "5000"),
            (
                "OTEL_RESOURCE_ATTRIBUTES",
                "deployment.environment.name=staging,service.name=ignored",
            ),
        ]);
        let Resolved::Enabled(settings) =
            resolve_with(Some(&config), |k| env.get(k).map(|v| (*v).to_owned())).expect("resolved")
        else {
            panic!("expected enabled telemetry");
        };
        assert_eq!(settings.protocol, Protocol::Http);
        assert_eq!(settings.metrics_interval, Duration::from_millis(5000));
        assert_eq!(
            settings
                .headers
                .get("authorization")
                .map(SecretValue::expose),
            Some("Bearer secret-1")
        );
        assert_eq!(
            settings.headers.get("x-extra").map(SecretValue::expose),
            Some("hello world")
        );
        assert_eq!(
            settings.resource.get("cluster.name").map(String::as_str),
            Some("prod")
        );
        assert_eq!(
            settings
                .resource
                .get("deployment.environment.name")
                .map(String::as_str),
            Some("staging")
        );
        assert!(!settings.resource.contains_key("service.name"));
        assert_eq!(
            http_signal_url(&settings.endpoint, "/v1/traces"),
            "http://10.0.0.5:4317/v1/traces"
        );
    }

    #[test]
    fn secret_value_redacts_debug() {
        let secret = SecretValue::new("Bearer super-secret".to_owned());
        let formatted = format!("{secret:?}");
        assert!(!formatted.contains("super-secret"));
    }

    #[test]
    fn sdk_disabled_turns_off_exporters() {
        let config = sample_config();
        let resolved = resolve_with(Some(&config), |k| {
            (k == "OTEL_SDK_DISABLED").then(|| "true".to_owned())
        })
        .expect("resolved");
        assert_eq!(resolved, Resolved::Disabled);
    }

    #[test]
    fn env_only_uses_same_defaults_as_config() {
        let Resolved::Enabled(settings) = resolve_with(None, |k| {
            (k == "OTEL_EXPORTER_OTLP_ENDPOINT").then(|| "https://otlp.example.com".to_owned())
        })
        .expect("resolved") else {
            panic!("expected enabled");
        };
        assert_eq!(settings.protocol, Protocol::Grpc);
        assert!(settings.traces && settings.metrics && settings.logs);
        assert_eq!(
            settings.sampler,
            SamplerChoice::ParentBasedTraceIdRatio(1.0)
        );
        assert_eq!(settings.metrics_interval, Duration::from_secs(30));
    }

    #[test]
    fn invalid_values_refuse_to_start() {
        assert!(matches!(
            resolve_with(None, |k| {
                (k == "OTEL_EXPORTER_OTLP_ENDPOINT").then(|| "ftp://bad".to_owned())
            }),
            Err(ConfigError::Endpoint { .. })
        ));
        assert!(matches!(
            resolve_with(None, |k| {
                (k == "OTEL_METRIC_EXPORT_INTERVAL").then(|| "0".to_owned())
            }),
            Err(ConfigError::Env {
                variable: "OTEL_METRIC_EXPORT_INTERVAL",
                ..
            })
        ));
        assert!(matches!(
            resolve_with(None, |k| {
                (k == "OTEL_TRACES_SAMPLER").then(|| "bogus".to_owned())
            }),
            Err(ConfigError::Env {
                variable: "OTEL_TRACES_SAMPLER",
                ..
            })
        ));
    }

    /// Every variable the programs read, as OpenTelemetry names them.
    const VARIABLES: [&str; 11] = [
        "OTEL_SDK_DISABLED",
        "OTEL_EXPORTER_OTLP_ENDPOINT",
        "OTEL_EXPORTER_OTLP_PROTOCOL",
        "OTEL_EXPORTER_OTLP_HEADERS",
        "OTEL_TRACES_EXPORTER",
        "OTEL_METRICS_EXPORTER",
        "OTEL_LOGS_EXPORTER",
        "OTEL_TRACES_SAMPLER",
        "OTEL_TRACES_SAMPLER_ARG",
        "OTEL_METRIC_EXPORT_INTERVAL",
        "OTEL_RESOURCE_ATTRIBUTES",
    ];

    /// A variable set to nothing is read as one not set, as OpenTelemetry's
    /// specification of them says (public 3162): with a configuration,
    /// without one, and without one but with an endpoint in the environment.
    #[test]
    fn an_empty_variable_is_read_as_one_not_set() {
        let config = sample_config();
        let mut unlike = Vec::new();
        for variable in VARIABLES {
            for (base, config) in [
                (None, Some(&config)),
                (None, None),
                (Some("http://collector:4317"), None),
            ] {
                if base.is_some() && variable == "OTEL_EXPORTER_OTLP_ENDPOINT" {
                    continue;
                }
                let unset = |k: &str| {
                    (k == "OTEL_EXPORTER_OTLP_ENDPOINT")
                        .then_some(base)
                        .flatten()
                        .map(str::to_owned)
                };
                let empty = |k: &str| match k == variable {
                    true => Some(String::new()),
                    false => unset(k),
                };
                let read = resolve_with(config, empty).map_err(|error| error.to_string());
                if read != resolve_with(config, unset).map_err(|error| error.to_string()) {
                    unlike.push(format!(
                        "{variable} (configuration {}, endpoint {base:?}): {read:?}",
                        config.is_some()
                    ));
                }
            }
        }
        assert!(
            unlike.is_empty(),
            "read unlike unset:\n{}",
            unlike.join("\n")
        );
    }

    /// A value that is wrong is still refused, an empty one alone is not
    /// set; one of spaces is a value, and a wrong one.
    #[test]
    fn a_wrong_value_is_still_refused() {
        for (variable, value) in [
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "ftp://collector"),
            ("OTEL_EXPORTER_OTLP_ENDPOINT", " "),
            ("OTEL_SDK_DISABLED", " "),
            ("OTEL_TRACES_EXPORTER", " "),
        ] {
            let resolved = resolve_with(None, |k| match k {
                k if k == variable => Some(value.to_owned()),
                "OTEL_EXPORTER_OTLP_ENDPOINT" => Some("http://collector:4317".to_owned()),
                _ => None,
            });
            assert!(resolved.is_err(), "{variable}={value:?}: {resolved:?}");
        }
    }

    #[test]
    fn header_problems_never_show_the_value() {
        let secret = "s3cret-t0ken";
        for headers in [
            format!("Bearer {secret}"),
            format!("authorization=Bearer%2{secret}"),
            format!("authorization=Bearer%ZZ{secret}"),
            format!("authorization=%FF{secret}"),
            format!("authorization=Bearer%0A{secret}"),
            format!("=Bearer {secret}"),
            format!("bad header=Bearer {secret}"),
        ] {
            let error = resolve_with(None, |k| match k {
                "OTEL_EXPORTER_OTLP_ENDPOINT" => Some("http://collector:4317".to_owned()),
                "OTEL_EXPORTER_OTLP_HEADERS" => Some(headers.clone()),
                _ => None,
            })
            .expect_err(&headers);
            assert!(
                matches!(error, ConfigError::Header { .. }),
                "{headers}: {error}"
            );
            assert!(!error.to_string().contains(secret), "{error}");
            assert!(!format!("{error:?}").contains(secret), "{error:?}");
        }
    }

    #[test]
    fn invalid_config_header_refuses_to_start_without_showing_the_value() {
        let mut config = sample_config();
        config.headers.insert(
            "authorization".to_owned(),
            SecretValue::new("Bearer s3cret\r\nx: y".to_owned()),
        );
        let error = resolve_with(Some(&config), |_| None).expect_err("bad value");
        assert!(matches!(error, ConfigError::Header { .. }));
        assert!(!error.to_string().contains("s3cret"));

        let mut config = sample_config();
        config
            .headers
            .insert("bad name".to_owned(), SecretValue::new("fine".to_owned()));
        assert!(matches!(
            resolve_with(Some(&config), |_| None),
            Err(ConfigError::Header { .. })
        ));
    }

    #[test]
    fn unparsed_names_the_line_but_not_the_text() {
        let text = "a = 1\nheaders = { authorization = \"Bearer s3cret\", x = 5 }\n";
        let at = text.find("x =").expect("x");
        let unparsed = super::config::Unparsed::new("invalid type", Some(at..at + 1), text);
        assert_eq!(unparsed.to_string(), "invalid type at line 2");
        assert!(!format!("{unparsed:?}").contains("s3cret"));
    }

    #[test]
    fn virtax_sampler_aligns_root_links_to_avoid_sample_squared() {
        let sampler = VirtaxSampler::new(Sampler::ParentBased(Box::new(Sampler::AlwaysOff)));
        let sampled_sc = SpanContext::new(
            TraceId::from_bytes([1; 16]),
            SpanId::from_bytes([2; 8]),
            TraceFlags::SAMPLED,
            true,
            TraceState::default(),
        );
        let unsampled_sc = SpanContext::new(
            TraceId::from_bytes([1; 16]),
            SpanId::from_bytes([3; 8]),
            TraceFlags::default(),
            true,
            TraceState::default(),
        );
        let res_sampled = sampler.should_sample(
            None,
            TraceId::from_bytes([9; 16]),
            "virtax.machine.start",
            &SpanKind::Internal,
            &[],
            &[Link::new(sampled_sc, vec![], 0)],
        );
        assert_eq!(res_sampled.decision, SamplingDecision::RecordAndSample);

        let res_unsampled = sampler.should_sample(
            None,
            TraceId::from_bytes([9; 16]),
            "virtax.machine.start",
            &SpanKind::Internal,
            &[],
            &[Link::new(unsampled_sc, vec![], 0)],
        );
        assert_eq!(res_unsampled.decision, SamplingDecision::Drop);
    }

    #[test]
    fn exhausted_is_unset_and_unavailable_is_error_on_server_spans() {
        assert!(!FailureClass::Invalid.server_span_is_error());
        assert!(!FailureClass::Forbidden.server_span_is_error());
        assert!(!FailureClass::Missing.server_span_is_error());
        assert!(!FailureClass::Conflict.server_span_is_error());
        assert!(!FailureClass::Exhausted.server_span_is_error());
        assert!(FailureClass::Unavailable.server_span_is_error());
    }

    #[test]
    fn only_known_methods_keep_their_names() {
        use super::grpc::{OTHER, Rpc};
        const KNOWN: super::grpc::Methods = &[("virtax.cluster.Nodes", &["Propose", "Usage"])];
        assert_eq!(
            Rpc::recognise(KNOWN, "/virtax.cluster.Nodes/Propose"),
            Rpc::Known {
                service: "virtax.cluster.Nodes",
                method: "Propose"
            }
        );
        for minted in [
            "/virtax.cluster.Nodes/Anything-123",
            "/virtax.cluster.Other/Propose",
            "/",
            "",
            "/virtax.cluster.Nodes/Propose/extra",
        ] {
            let rpc = Rpc::recognise(KNOWN, minted);
            assert_eq!(rpc, Rpc::Unknown, "{minted}");
            assert_eq!((rpc.service(), rpc.method()), (OTHER, OTHER));
        }
    }

    #[test]
    fn guest_call_classification_matches_spec() {
        assert_eq!(
            classify_guest_method("/virtax.files.Files/Read"),
            GuestCallKind::Traced
        );
        assert_eq!(
            classify_guest_method("/virtax.init.Init/Begin"),
            GuestCallKind::Traced
        );
        assert_eq!(
            classify_guest_method("/virtax.init.Root/Replace"),
            GuestCallKind::Traced
        );
        assert_eq!(
            classify_guest_method("/virtax.init.Init/Exec"),
            GuestCallKind::Streaming
        );
        assert_eq!(
            classify_guest_method("/virtax.init.Init/Tunnel"),
            GuestCallKind::Streaming
        );
        assert_eq!(
            classify_guest_method("/virtax.init.Init/Logs"),
            GuestCallKind::Streaming
        );
    }
}

#[cfg(all(test, feature = "otel"))]
mod e2e_tests;
