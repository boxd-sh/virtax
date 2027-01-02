use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use opentelemetry::metrics::MeterProvider as _;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry::{KeyValue, global};
use opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge;
use opentelemetry_proto::tonic::collector::logs::v1::logs_service_server::{
    LogsService, LogsServiceServer,
};
use opentelemetry_proto::tonic::collector::logs::v1::{
    ExportLogsServiceRequest, ExportLogsServiceResponse,
};
use opentelemetry_proto::tonic::collector::metrics::v1::metrics_service_server::{
    MetricsService, MetricsServiceServer,
};
use opentelemetry_proto::tonic::collector::metrics::v1::{
    ExportMetricsServiceRequest, ExportMetricsServiceResponse,
};
use opentelemetry_proto::tonic::collector::trace::v1::trace_service_server::{
    TraceService, TraceServiceServer,
};
use opentelemetry_proto::tonic::collector::trace::v1::{
    ExportTraceServiceRequest, ExportTraceServiceResponse,
};
use opentelemetry_proto::tonic::common::v1::any_value::Value as ProtoVal;
use opentelemetry_proto::tonic::trace::v1::status::StatusCode as ProtoStatusCode;
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::logs::SdkLoggerProvider;
use opentelemetry_sdk::logs::log_processor_with_async_runtime::BatchLogProcessor;
use opentelemetry_sdk::metrics::SdkMeterProvider;
use opentelemetry_sdk::metrics::periodic_reader_with_async_runtime::PeriodicReader;
use opentelemetry_sdk::runtime::Tokio;
use opentelemetry_sdk::trace::span_processor_with_async_runtime::BatchSpanProcessor;
use opentelemetry_sdk::trace::{Sampler, SdkTracerProvider};
use prost::Message as _;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tokio_util::sync::CancellationToken;
use tonic::{Request, Response, Status};
use tower::{Layer as _, Service as _};
use tracing_opentelemetry::OpenTelemetrySpanExt as _;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::{EnvFilter, Layer as _};

use crate::TraceContext;
use crate::telemetry::Service;
use crate::telemetry::config::{ExportSettings, Protocol, SamplerChoice, SecretValue};
use crate::telemetry::export::{
    VmmForwarder, WarnGate, build_log_exporter, build_metric_exporter, build_span_exporter,
};
use crate::telemetry::grpc::{GrpcServerLayer, GrpcTrust, Methods, TrustedTrace, always_traced};
use crate::telemetry::propagate::{VirtaxSampler, extract_http, link_span};
use crate::telemetry::setup::{generate_instance_id, trace_span_filter};
use crate::telemetry::vmm::{VmmBatch, VmmTelemetry};

const TEST_METHODS: Methods = &[(
    "virtax.test.Svc",
    &["Exhausted", "Unavailable", "Streaming"],
)];

fn test_resource(
    service: Service,
    node: Option<&str>,
    extra: &BTreeMap<String, String>,
) -> Resource {
    let mut attrs = vec![
        KeyValue::new("service.name", service.as_str()),
        KeyValue::new("service.version", crate::BUILD),
        KeyValue::new(
            "service.instance.id",
            generate_instance_id().expect("the system gives random bytes"),
        ),
    ];
    if let Some(node) = node {
        attrs.push(KeyValue::new("virtax.node.name", node.to_owned()));
    }
    for (k, v) in extra {
        attrs.push(KeyValue::new(k.clone(), v.clone()));
    }
    Resource::builder_empty().with_attributes(attrs).build()
}

type Captured<T> = Arc<Mutex<Vec<(Vec<(String, String)>, T)>>>;

#[derive(Default, Clone)]
struct CapturedCollector {
    traces: Captured<ExportTraceServiceRequest>,
    metrics: Captured<ExportMetricsServiceRequest>,
    logs: Captured<ExportLogsServiceRequest>,
}

fn collect_metadata(meta: &tonic::metadata::MetadataMap) -> Vec<(String, String)> {
    meta.iter()
        .filter_map(|kv| match kv {
            tonic::metadata::KeyAndValueRef::Ascii(k, v) => {
                Some((k.as_str().to_owned(), v.to_str().ok()?.to_owned()))
            }
            tonic::metadata::KeyAndValueRef::Binary(_, _) => None,
        })
        .collect()
}

#[tonic::async_trait]
impl TraceService for CapturedCollector {
    async fn export(
        &self,
        request: Request<ExportTraceServiceRequest>,
    ) -> Result<Response<ExportTraceServiceResponse>, Status> {
        let headers = collect_metadata(request.metadata());
        self.traces
            .lock()
            .expect("traces lock")
            .push((headers, request.into_inner()));
        Ok(Response::new(ExportTraceServiceResponse {
            partial_success: None,
        }))
    }
}

#[tonic::async_trait]
impl MetricsService for CapturedCollector {
    async fn export(
        &self,
        request: Request<ExportMetricsServiceRequest>,
    ) -> Result<Response<ExportMetricsServiceResponse>, Status> {
        let headers = collect_metadata(request.metadata());
        self.metrics
            .lock()
            .expect("metrics lock")
            .push((headers, request.into_inner()));
        Ok(Response::new(ExportMetricsServiceResponse {
            partial_success: None,
        }))
    }
}

#[tonic::async_trait]
impl LogsService for CapturedCollector {
    async fn export(
        &self,
        request: Request<ExportLogsServiceRequest>,
    ) -> Result<Response<ExportLogsServiceResponse>, Status> {
        let headers = collect_metadata(request.metadata());
        self.logs
            .lock()
            .expect("logs lock")
            .push((headers, request.into_inner()));
        Ok(Response::new(ExportLogsServiceResponse {
            partial_success: None,
        }))
    }
}

async fn start_grpc_collector() -> (SocketAddr, CapturedCollector, CancellationToken) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind grpc collector");
    let addr = listener.local_addr().expect("local addr");
    let captured = CapturedCollector::default();
    let stop = CancellationToken::new();
    let shutdown = stop.clone();
    let svc = captured.clone();
    tokio::spawn(async move {
        let _ = tonic::transport::Server::builder()
            .add_service(TraceServiceServer::new(svc.clone()))
            .add_service(MetricsServiceServer::new(svc.clone()))
            .add_service(LogsServiceServer::new(svc))
            .serve_with_incoming_shutdown(TcpListenerStream::new(listener), shutdown.cancelled())
            .await;
    });
    (addr, captured, stop)
}

fn find_proto_str(
    attrs: &[opentelemetry_proto::tonic::common::v1::KeyValue],
    key: &str,
) -> Option<String> {
    attrs.iter().find_map(|kv| {
        if kv.key != key {
            return None;
        }
        match kv.value.as_ref()?.value.as_ref()? {
            ProtoVal::StringValue(s) => Some(s.clone()),
            _ => None,
        }
    })
}

fn settings_for(endpoint: String, protocol: Protocol) -> ExportSettings {
    let mut headers = BTreeMap::new();
    headers.insert(
        "x-otel-secret".to_owned(),
        SecretValue::new("secret-token-value".to_owned()),
    );
    let mut resource = BTreeMap::new();
    resource.insert("deployment.environment.name".to_owned(), "test".to_owned());
    ExportSettings {
        endpoint: url::Url::parse(&endpoint).expect("url"),
        protocol,
        headers,
        traces: true,
        metrics: true,
        logs: true,
        sampler: SamplerChoice::ParentBasedTraceIdRatio(1.0),
        metrics_interval: Duration::from_secs(60),
        resource,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grpc_otlp_exports_traces_metrics_logs_with_headers_and_resource() {
    let (addr, captured, stop) = start_grpc_collector().await;
    let settings = settings_for(format!("http://{addr}"), Protocol::Grpc);
    let resource = test_resource(Service::Worker, Some("worker-1"), &settings.resource);
    let gate = WarnGate::default();

    let tracer_provider = SdkTracerProvider::builder()
        .with_resource(resource.clone())
        .with_sampler(VirtaxSampler::new(Sampler::ParentBased(Box::new(
            Sampler::AlwaysOn,
        ))))
        .with_span_processor(
            BatchSpanProcessor::builder(
                build_span_exporter(&settings, gate.clone()).expect("span exporter"),
                Tokio,
            )
            .build(),
        )
        .build();
    let meter_provider = SdkMeterProvider::builder()
        .with_resource(resource.clone())
        .with_reader(
            PeriodicReader::builder(
                build_metric_exporter(&settings, gate.clone()).expect("metric exporter"),
                Tokio,
            )
            .with_interval(Duration::from_secs(60))
            .build(),
        )
        .build();
    let logger_provider = SdkLoggerProvider::builder()
        .with_resource(resource)
        .with_log_processor(
            BatchLogProcessor::builder(
                build_log_exporter(&settings, gate).expect("log exporter"),
                Tokio,
            )
            .build(),
        )
        .build();

    let trace_layer = tracing_opentelemetry::layer()
        .with_tracer(tracer_provider.tracer("virtax-worker"))
        .with_filter(trace_span_filter());
    let log_layer =
        OpenTelemetryTracingBridge::new(&logger_provider).with_filter(EnvFilter::new("warn"));
    let subscriber = tracing_subscriber::registry()
        .with(trace_layer)
        .with(log_layer);

    crate::testing::every_callsite_seen();
    let dispatch = tracing::Dispatch::new(subscriber);
    tracing::dispatcher::with_default(&dispatch, || {
        let span = tracing::info_span!(
            parent: None,
            "virtax.test.op",
            otel.name = "virtax.test.op",
        );
        let _entered = span.enter();
        tracing::info!("filtered info log should not reach otlp logs");
        tracing::warn!("exported warn log with trace context");
    });

    meter_provider
        .meter("virtax-worker")
        .u64_counter("virtax.test.calls")
        .build()
        .add(1, &[KeyValue::new("virtax.outcome", "ok")]);

    tracer_provider.force_flush().expect("flush traces");
    meter_provider.force_flush().expect("flush metrics");
    logger_provider.force_flush().expect("flush logs");

    let _ = tracer_provider.shutdown();
    let _ = meter_provider.shutdown();
    let _ = logger_provider.shutdown();

    let traces = captured.traces.lock().expect("traces").clone();
    assert!(!traces.is_empty(), "expected exported traces");
    assert!(
        traces[0]
            .0
            .iter()
            .any(|(k, v)| k == "x-otel-secret" && v == "secret-token-value"),
        "expected secret header on trace request"
    );
    let rspan = &traces[0].1.resource_spans[0];
    let rattrs = &rspan.resource.as_ref().expect("resource").attributes;
    assert_eq!(
        find_proto_str(rattrs, "service.name").as_deref(),
        Some("virtax-worker")
    );
    assert_eq!(
        find_proto_str(rattrs, "virtax.node.name").as_deref(),
        Some("worker-1")
    );
    assert_eq!(
        find_proto_str(rattrs, "deployment.environment.name").as_deref(),
        Some("test")
    );
    assert!(find_proto_str(rattrs, "service.instance.id").is_some());
    let span = &rspan.scope_spans[0].spans[0];
    assert_eq!(span.name, "virtax.test.op");

    let metrics = captured.metrics.lock().expect("metrics").clone();
    assert!(!metrics.is_empty(), "expected exported metrics");
    assert!(
        metrics[0]
            .0
            .iter()
            .any(|(k, v)| k == "x-otel-secret" && v == "secret-token-value")
    );

    let logs = captured.logs.lock().expect("logs").clone();
    assert!(!logs.is_empty(), "expected exported logs");
    let records: Vec<_> = logs
        .iter()
        .flat_map(|(_, req)| &req.resource_logs)
        .flat_map(|rl| &rl.scope_logs)
        .flat_map(|sl| &sl.log_records)
        .collect();
    assert_eq!(
        records.len(),
        1,
        "only warn log should be exported (info filtered by VIRTAX_LOG)"
    );
    assert_eq!(records[0].trace_id, span.trace_id);
    assert_eq!(records[0].span_id, span.span_id);

    stop.cancel();
}

#[derive(Clone)]
struct HttpCaptured {
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

async fn start_http_collector() -> (SocketAddr, Arc<Mutex<Vec<HttpCaptured>>>, CancellationToken) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind http collector");
    let addr = listener.local_addr().expect("addr");
    let received = Arc::new(Mutex::new(Vec::new()));
    let stop = CancellationToken::new();
    let shutdown = stop.clone();
    let store = Arc::clone(&received);
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = shutdown.cancelled() => return,
                accepted = listener.accept() => {
                    let Ok((mut stream, _)) = accepted else { return };
                    let store = Arc::clone(&store);
                    tokio::spawn(async move {
                        let mut buf = Vec::new();
                        let mut tmp = [0u8; 4096];
                        let header_end = loop {
                            let Ok(n) = stream.read(&mut tmp).await else { return };
                            if n == 0 {
                                return;
                            }
                            buf.extend_from_slice(&tmp[..n]);
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                break pos + 4;
                            }
                        };
                        let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
                        let mut lines = head.lines();
                        let first = lines.next().unwrap_or_default();
                        let path = first.split_whitespace().nth(1).unwrap_or_default().to_owned();
                        let mut headers = Vec::new();
                        let mut content_len = 0usize;
                        for line in lines {
                            if let Some((k, v)) = line.split_once(':') {
                                let key = k.trim().to_ascii_lowercase();
                                let val = v.trim().to_owned();
                                if key == "content-length" {
                                    content_len = val.parse().unwrap_or(0);
                                }
                                headers.push((key, val));
                            }
                        }
                        let mut body = buf[header_end..].to_vec();
                        while body.len() < content_len {
                            let Ok(n) = stream.read(&mut tmp).await else { return };
                            if n == 0 {
                                break;
                            }
                            body.extend_from_slice(&tmp[..n]);
                        }
                        body.truncate(content_len);
                        store.lock().expect("http store").push(HttpCaptured {
                            path,
                            headers,
                            body,
                        });
                        let _ = stream
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    });
                }
            }
        }
    });
    (addr, received, stop)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_protobuf_otlp_appends_signal_paths_and_sends_headers() {
    let (addr, received, stop) = start_http_collector().await;
    let settings = settings_for(format!("http://{addr}/collector/"), Protocol::Http);
    let resource = test_resource(Service::Control, Some("ctl-0"), &settings.resource);
    let gate = WarnGate::default();

    let tracer_provider = SdkTracerProvider::builder()
        .with_resource(resource.clone())
        .with_span_processor(
            BatchSpanProcessor::builder(
                build_span_exporter(&settings, gate.clone()).expect("http span exporter"),
                Tokio,
            )
            .build(),
        )
        .build();
    let meter_provider = SdkMeterProvider::builder()
        .with_resource(resource.clone())
        .with_reader(
            PeriodicReader::builder(
                build_metric_exporter(&settings, gate.clone()).expect("http metric exporter"),
                Tokio,
            )
            .with_interval(Duration::from_secs(60))
            .build(),
        )
        .build();
    let logger_provider = SdkLoggerProvider::builder()
        .with_resource(resource)
        .with_log_processor(
            BatchLogProcessor::builder(
                build_log_exporter(&settings, gate).expect("http log exporter"),
                Tokio,
            )
            .build(),
        )
        .build();

    let trace_layer = tracing_opentelemetry::layer()
        .with_tracer(tracer_provider.tracer("virtax-control"))
        .with_filter(trace_span_filter());
    let log_layer =
        OpenTelemetryTracingBridge::new(&logger_provider).with_filter(EnvFilter::new("info"));
    crate::testing::every_callsite_seen();
    let dispatch = tracing::Dispatch::new(
        tracing_subscriber::registry()
            .with(trace_layer)
            .with(log_layer),
    );
    tracing::dispatcher::with_default(&dispatch, || {
        let span = tracing::info_span!(parent: None, "http.export.test");
        let _entered = span.enter();
        tracing::warn!("http otlp log");
    });
    meter_provider
        .meter("virtax-control")
        .u64_counter("virtax.http.test")
        .build()
        .add(1, &[]);

    tracer_provider.force_flush().expect("flush traces");
    meter_provider.force_flush().expect("flush metrics");
    logger_provider.force_flush().expect("flush logs");
    let _ = tracer_provider.shutdown();
    let _ = meter_provider.shutdown();
    let _ = logger_provider.shutdown();

    let got = received.lock().expect("http store").clone();
    let traces_req = got
        .iter()
        .find(|r| r.path == "/collector/v1/traces")
        .expect("POST /collector/v1/traces");
    let metrics_req = got
        .iter()
        .find(|r| r.path == "/collector/v1/metrics")
        .expect("POST /collector/v1/metrics");
    let logs_req = got
        .iter()
        .find(|r| r.path == "/collector/v1/logs")
        .expect("POST /collector/v1/logs");

    for req in [traces_req, metrics_req, logs_req] {
        assert!(
            req.headers
                .iter()
                .any(|(k, v)| k == "x-otel-secret" && v == "secret-token-value"),
            "missing secret header on {}",
            req.path
        );
    }

    let decoded_traces =
        ExportTraceServiceRequest::decode(traces_req.body.as_slice()).expect("decode traces");
    assert!(!decoded_traces.resource_spans.is_empty());
    let decoded_metrics =
        ExportMetricsServiceRequest::decode(metrics_req.body.as_slice()).expect("decode metrics");
    assert!(!decoded_metrics.resource_metrics.is_empty());
    let decoded_logs =
        ExportLogsServiceRequest::decode(logs_req.body.as_slice()).expect("decode logs");
    assert!(!decoded_logs.resource_logs.is_empty());

    stop.cancel();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn raft_linked_span_aligns_sampling_with_link_even_when_local_sample_is_zero() {
    let (addr, captured, stop) = start_grpc_collector().await;
    let settings = settings_for(format!("http://{addr}"), Protocol::Grpc);
    let gate = WarnGate::default();
    let tracer_provider = SdkTracerProvider::builder()
        .with_resource(
            Resource::builder()
                .with_service_name("virtax-worker")
                .build(),
        )
        .with_sampler(VirtaxSampler::new(Sampler::ParentBased(Box::new(
            Sampler::AlwaysOff,
        ))))
        .with_span_processor(
            BatchSpanProcessor::builder(
                build_span_exporter(&settings, gate).expect("span exporter"),
                Tokio,
            )
            .build(),
        )
        .build();

    crate::testing::every_callsite_seen();
    let dispatch = tracing::Dispatch::new(
        tracing_subscriber::registry().with(
            tracing_opentelemetry::layer()
                .with_tracer(tracer_provider.tracer("virtax-worker"))
                .with_filter(trace_span_filter()),
        ),
    );

    let sampled_tc = TraceContext {
        traceparent: "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01".to_owned(),
        tracestate: None,
    };
    let unsampled_tc = TraceContext {
        traceparent: "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-00".to_owned(),
        tracestate: None,
    };

    tracing::dispatcher::with_default(&dispatch, || {
        {
            let span = tracing::info_span!(parent: None, "unlinked", otel.name = "unlinked");
            let _e = span.enter();
        }
        {
            let span =
                tracing::info_span!(parent: None, "linked_sampled", otel.name = "linked_sampled");
            link_span(&span, Some(&sampled_tc));
            let _e = span.enter();
        }
        {
            let span = tracing::info_span!(
                parent: None,
                "linked_unsampled",
                otel.name = "linked_unsampled"
            );
            link_span(&span, Some(&unsampled_tc));
            let _e = span.enter();
        }
    });

    tracer_provider.force_flush().expect("flush");
    let _ = tracer_provider.shutdown();

    let exported: Vec<_> = captured
        .traces
        .lock()
        .expect("traces")
        .iter()
        .flat_map(|(_, req)| &req.resource_spans)
        .flat_map(|rs| &rs.scope_spans)
        .flat_map(|ss| &ss.spans)
        .cloned()
        .collect();
    assert_eq!(exported.len(), 1, "only sampled linked span must export");
    assert_eq!(exported[0].name, "linked_sampled");
    assert_eq!(exported[0].links.len(), 1, "expected Raft span link");

    stop.cancel();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vmm_sink_and_forwarder_stamp_node_and_attach_machine_id_to_spans_and_logs() {
    let (addr, captured, stop) = start_grpc_collector().await;
    let settings = settings_for(format!("http://{addr}"), Protocol::Grpc);
    let (forwarder, forwarding) =
        VmmForwarder::start(&settings, Some("worker-9"), WarnGate::default()).expect("forwarder");

    let resource = test_resource(
        Service::Vmm,
        Some("claimed-by-vmm"),
        &BTreeMap::from([(
            "deployment.environment.name".to_owned(),
            "claimed-by-vmm".to_owned(),
        )]),
    );
    let (vmm_telemetry, tracer_provider, logger_provider) = VmmTelemetry::build(resource);
    let mut rx = vmm_telemetry.sink().subscribe(true, true);

    crate::testing::every_callsite_seen();
    let dispatch = tracing::Dispatch::new(
        tracing_subscriber::registry()
            .with(
                tracing_opentelemetry::layer()
                    .with_tracer(tracer_provider.tracer("virtax-vmm"))
                    .with_filter(trace_span_filter()),
            )
            .with(
                OpenTelemetryTracingBridge::new(&logger_provider)
                    .with_filter(EnvFilter::new("info")),
            ),
    );

    global::set_text_map_propagator(opentelemetry_sdk::propagation::TraceContextPropagator::new());
    let mut headers = http::HeaderMap::new();
    headers.insert(
        "traceparent",
        http::HeaderValue::from_static("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"),
    );
    let parent_cx = extract_http(&headers);

    tracing::dispatcher::with_default(&dispatch, || {
        {
            let unparented = tracing::info_span!(parent: None, "vmm.dropped");
            let _e = unparented.enter();
        }
        {
            let before =
                tracing::info_span!(parent: None, "vmm.hold", otel.name = "virtax.vmm.Vmm/Hold");
            let _ = before.set_parent(parent_cx.clone());
            let _e = before.enter();
            tracing::warn!("vmm holds no machine yet");
            vmm_telemetry.set_machine(Some("mch_42".to_owned()));
        }
        {
            let parented =
                tracing::info_span!(parent: None, "vmm.take", otel.name = "virtax.vmm.Vmm/Take");
            let _ = parented.set_parent(parent_cx);
            let _e = parented.enter();
            tracing::warn!("vmm started guest");
        }
    });

    tracer_provider.force_flush().expect("flush vmm traces");
    logger_provider.force_flush().expect("flush vmm logs");
    let _ = tracer_provider.shutdown();
    let _ = logger_provider.shutdown();
    vmm_telemetry.shutdown();

    while let Some(batch) = rx.recv().await {
        forwarder.submit(VmmBatch {
            kind: batch.kind,
            bytes: batch.bytes,
        });
    }

    tokio::task::spawn_blocking(move || forwarding.close(Duration::from_secs(5)))
        .await
        .expect("closed");

    let traces = captured.traces.lock().expect("traces").clone();
    assert!(!traces.is_empty(), "expected forwarded vmm trace batch");
    let rspan = &traces[0].1.resource_spans[0];
    let rattrs = &rspan.resource.as_ref().expect("resource").attributes;
    assert_eq!(
        find_proto_str(rattrs, "service.name").as_deref(),
        Some("virtax-vmm")
    );
    assert_eq!(
        find_proto_str(rattrs, "virtax.node.name").as_deref(),
        Some("worker-9")
    );
    assert_eq!(
        find_proto_str(rattrs, "deployment.environment.name").as_deref(),
        Some("test")
    );
    assert_eq!(
        rattrs
            .iter()
            .filter(|kv| kv.key == "virtax.node.name")
            .count(),
        1
    );
    let spans: Vec<_> = traces
        .iter()
        .flat_map(|(_, request)| &request.resource_spans)
        .flat_map(|rs| &rs.scope_spans)
        .flat_map(|ss| &ss.spans)
        .collect();
    assert_eq!(spans.len(), 2, "unparented vmm span must be dropped");
    let named = |name: &str| {
        spans
            .iter()
            .find(|span| span.name == name)
            .unwrap_or_else(|| panic!("{name}"))
    };
    assert_eq!(
        find_proto_str(
            &named("virtax.vmm.Vmm/Take").attributes,
            "virtax.machine.id"
        )
        .as_deref(),
        Some("mch_42")
    );
    assert_eq!(
        find_proto_str(
            &named("virtax.vmm.Vmm/Hold").attributes,
            "virtax.machine.id"
        ),
        None,
        "a span started before take carries no machine"
    );

    let logs = captured.logs.lock().expect("logs").clone();
    assert!(!logs.is_empty(), "expected forwarded vmm log batch");
    let rlog = &logs[0].1.resource_logs[0];
    let lrattrs = &rlog.resource.as_ref().expect("log resource").attributes;
    assert_eq!(
        find_proto_str(lrattrs, "virtax.node.name").as_deref(),
        Some("worker-9")
    );
    let records: Vec<_> = logs
        .iter()
        .flat_map(|(_, request)| &request.resource_logs)
        .flat_map(|rl| &rl.scope_logs)
        .flat_map(|sl| &sl.log_records)
        .collect();
    let machines: Vec<_> = records
        .iter()
        .map(|record| find_proto_str(&record.attributes, "virtax.machine.id"))
        .collect();
    assert_eq!(machines, [None, Some("mch_42".to_owned())]);

    stop.cancel();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grpc_server_layer_enforces_trust_boundary_and_failure_span_status() {
    let (addr, captured, stop) = start_grpc_collector().await;
    let settings = settings_for(format!("http://{addr}"), Protocol::Grpc);
    let gate = WarnGate::default();
    let tracer_provider = SdkTracerProvider::builder()
        .with_resource(
            Resource::builder()
                .with_service_name("virtax-control")
                .build(),
        )
        .with_span_processor(
            BatchSpanProcessor::builder(
                build_span_exporter(&settings, gate).expect("span exporter"),
                Tokio,
            )
            .build(),
        )
        .build();
    global::set_text_map_propagator(opentelemetry_sdk::propagation::TraceContextPropagator::new());

    let subscriber = tracing_subscriber::registry().with(
        tracing_opentelemetry::layer()
            .with_tracer(tracer_provider.tracer("virtax-control"))
            .with_filter(trace_span_filter()),
    );

    let inner = tower::service_fn(|req: http::Request<tonic::body::Body>| async move {
        let code = match req.uri().path() {
            "/virtax.test.Svc/Exhausted" => Some("8"),
            "/virtax.test.Svc/Unavailable" => Some("14"),
            "/virtax.test.Svc/Streaming" => None,
            _ => Some("12"),
        };
        let resp = match code {
            Some(code) => http::Response::builder()
                .status(200)
                .header("grpc-status", code)
                .header("grpc-message", "test%20failure"),
            None => http::Response::builder().status(200),
        }
        .body(tonic::body::Body::empty())
        .expect("response");
        Ok::<_, std::convert::Infallible>(resp)
    });

    let mut svc = GrpcServerLayer::new(GrpcTrust::AuthenticatedOnly, TEST_METHODS, always_traced)
        .layer(inner);

    let remote_trace_hex = "4bf92f3577b34da6a3ce929d0e0e4736";
    let traceparent = format!("00-{remote_trace_hex}-00f067aa0ba902b7-01");

    let run = async {
        // 1. Unauthenticated (no TrustedTrace): must NOT inherit remote trace_id; Exhausted -> Unset
        let req1 = http::Request::builder()
            .uri("/virtax.test.Svc/Exhausted")
            .header("traceparent", &traceparent)
            .body(tonic::body::Body::empty())
            .expect("req1");
        let resp1 = svc.call(req1).await.expect("resp1");
        drop(resp1);

        // 2. Authenticated (with TrustedTrace): MUST inherit remote trace_id; Unavailable -> Error
        let mut req2 = http::Request::builder()
            .uri("/virtax.test.Svc/Unavailable")
            .header("traceparent", &traceparent)
            .body(tonic::body::Body::empty())
            .expect("req2");
        req2.extensions_mut().insert(TrustedTrace);
        let resp2 = svc.call(req2).await.expect("resp2");
        drop(resp2);

        let mut minted = http::Request::builder()
            .uri("/virtax.test.Svc/Minted-0123456789")
            .body(tonic::body::Body::empty())
            .expect("minted");
        minted.extensions_mut().insert(TrustedTrace);
        drop(svc.call(minted).await.expect("minted answer"));

        let streaming = http::Request::builder()
            .uri("/virtax.test.Svc/Streaming")
            .body(tonic::body::Body::empty())
            .expect("streaming");
        drop(svc.call(streaming).await.expect("streaming answer"));
    };

    tracing::instrument::WithSubscriber::with_subscriber(run, subscriber).await;

    tracer_provider.force_flush().expect("flush");
    let _ = tracer_provider.shutdown();

    let spans: Vec<_> = captured
        .traces
        .lock()
        .expect("traces")
        .iter()
        .flat_map(|(_, req)| &req.resource_spans)
        .flat_map(|rs| &rs.scope_spans)
        .flat_map(|ss| &ss.spans)
        .cloned()
        .collect();
    assert_eq!(spans.len(), 3, "an unknown method opens no span");
    assert!(spans.iter().all(|s| !s.name.contains("Minted")));
    let streaming = spans
        .iter()
        .find(|s| s.name == "virtax.test.Svc/Streaming")
        .expect("streaming span");
    assert_eq!(
        streaming
            .attributes
            .iter()
            .find(|kv| kv.key == "rpc.grpc.status_code")
            .and_then(|kv| kv.value.as_ref())
            .and_then(|v| v.value.as_ref()),
        Some(&ProtoVal::IntValue(1)),
        "a call dropped before it ended is cancelled"
    );

    let exhausted = spans
        .iter()
        .find(|s| s.name == "virtax.test.Svc/Exhausted")
        .expect("exhausted span");
    let unavailable = spans
        .iter()
        .find(|s| s.name == "virtax.test.Svc/Unavailable")
        .expect("unavailable span");

    let remote_bytes: Vec<u8> = (0..16)
        .map(|i| u8::from_str_radix(&remote_trace_hex[i * 2..i * 2 + 2], 16).expect("hex"))
        .collect();
    assert_ne!(
        exhausted.trace_id, remote_bytes,
        "unauthenticated call must ignore incoming traceparent"
    );
    assert_eq!(
        unavailable.trace_id, remote_bytes,
        "authenticated call must extract incoming traceparent"
    );

    assert_eq!(
        find_proto_str(&exhausted.attributes, "virtax.failure.class").as_deref(),
        Some("exhausted")
    );
    assert_eq!(
        exhausted.status.as_ref().map(|s| s.code()),
        Some(ProtoStatusCode::Unset)
    );

    assert_eq!(
        find_proto_str(&unavailable.attributes, "virtax.failure.class").as_deref(),
        Some("unavailable")
    );
    assert_eq!(
        unavailable.status.as_ref().map(|s| s.code()),
        Some(ProtoStatusCode::Error)
    );

    stop.cancel();
}

#[derive(Clone, Default)]
struct Written(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Written {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("written").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'writer> tracing_subscriber::fmt::MakeWriter<'writer> for Written {
    type Writer = Self;

    fn make_writer(&'writer self) -> Self {
        self.clone()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn init_filters_stderr_and_otlp_logs_by_virtax_log_but_never_spans() {
    let (addr, captured, stop) = start_grpc_collector().await;
    let settings = settings_for(format!("http://{addr}"), Protocol::Grpc);
    let gate = WarnGate::default();
    let tracer_provider = SdkTracerProvider::builder()
        .with_span_processor(
            BatchSpanProcessor::builder(
                build_span_exporter(&settings, gate.clone()).expect("span exporter"),
                Tokio,
            )
            .build(),
        )
        .build();
    let logger_provider = SdkLoggerProvider::builder()
        .with_log_processor(
            BatchLogProcessor::builder(
                build_log_exporter(&settings, gate).expect("log exporter"),
                Tokio,
            )
            .build(),
        )
        .build();
    let written = Written::default();
    let subscriber = crate::telemetry::setup::layered(
        written.clone(),
        "warn",
        Service::Worker,
        Some(&tracer_provider),
        Some(&logger_provider),
    );
    crate::testing::every_callsite_seen();
    tracing::subscriber::with_default(subscriber, || {
        let span =
            tracing::info_span!(parent: None, "virtax.test.info", otel.name = "virtax.test.info");
        let _entered = span.enter();
        tracing::info!("left out below warn");
        tracing::warn!("kept at warn");
    });
    tracer_provider.force_flush().expect("flush traces");
    logger_provider.force_flush().expect("flush logs");

    let stderr = String::from_utf8(written.0.lock().expect("written").clone()).expect("text");
    assert!(stderr.contains("kept at warn"), "{stderr}");
    assert!(!stderr.contains("left out below warn"), "{stderr}");

    let spans: Vec<String> = captured
        .traces
        .lock()
        .expect("traces")
        .iter()
        .flat_map(|(_, request)| &request.resource_spans)
        .flat_map(|rs| &rs.scope_spans)
        .flat_map(|ss| &ss.spans)
        .map(|span| span.name.clone())
        .collect();
    assert_eq!(
        spans,
        ["virtax.test.info"],
        "an info span is exported under VIRTAX_LOG=warn"
    );

    let bodies: Vec<String> = captured
        .logs
        .lock()
        .expect("logs")
        .iter()
        .flat_map(|(_, request)| &request.resource_logs)
        .flat_map(|rl| &rl.scope_logs)
        .flat_map(|sl| &sl.log_records)
        .filter_map(|record| match record.body.as_ref()?.value.as_ref()? {
            ProtoVal::StringValue(body) => Some(body.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(bodies, ["kept at warn"]);

    let _ = tracer_provider.shutdown();
    let _ = logger_provider.shutdown();
    stop.cancel();
}
