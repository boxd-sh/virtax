//! A duration is told in seconds, and the buckets it is counted in are made
//! for seconds: a quantile of what a collector is sent is near what the calls
//! took, from a DNS answer's fraction of a millisecond to a move's half hour.

#![cfg(feature = "otel")]

use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex};

use opentelemetry::{KeyValue, global};
use opentelemetry_proto::tonic::collector::metrics::v1::ExportMetricsServiceRequest;
use opentelemetry_proto::tonic::common::v1::any_value::Value;
use opentelemetry_proto::tonic::metrics::v1::HistogramDataPoint;
use opentelemetry_proto::tonic::metrics::v1::metric::Data;
use prost::Message as _;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use virtax_program::telemetry::grpc::{Rpc, record_server_metrics};
use virtax_program::telemetry::http::record_http_server_metrics;
use virtax_program::telemetry::metrics::{ingress, rpc, storage, worker};
use virtax_program::telemetry::{Protocol, Service, TelemetryConfig, init};

/// Every histogram the programs record a duration into.
const DURATIONS: [&str; 12] = [
    rpc::SERVER_DURATION,
    rpc::CLIENT_DURATION,
    rpc::HTTP_SERVER_DURATION,
    worker::VMM_START_DURATION,
    worker::MACHINE_BEGIN_DURATION,
    worker::IMAGE_CONVERT_DURATION,
    worker::MACHINE_OPERATION_DURATION,
    storage::CHUNK_FETCH_DURATION,
    storage::CHUNK_PUSH_DURATION,
    storage::WRITE_WAIT_DURATION,
    ingress::HTTP_DURATION,
    ingress::DNS_DURATION,
];

/// A collector on loopback that takes OTLP over HTTP and keeps each body.
async fn collector() -> (String, Arc<Mutex<Vec<Vec<u8>>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bound");
    let address = listener.local_addr().expect("an address");
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&bodies);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let kept = Arc::clone(&kept);
            tokio::spawn(async move {
                let mut read = Vec::new();
                let mut buffer = [0u8; 8192];
                let head = loop {
                    let Ok(n) = stream.read(&mut buffer).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    read.extend_from_slice(&buffer[..n]);
                    if let Some(at) = read.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at + 4;
                    }
                };
                let length = String::from_utf8_lossy(&read[..head])
                    .lines()
                    .find_map(|line| {
                        let (key, value) = line.split_once(':')?;
                        key.trim()
                            .eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())?
                    })
                    .unwrap_or(0);
                let mut body = read[head..].to_vec();
                while body.len() < length {
                    let Ok(n) = stream.read(&mut buffer).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    body.extend_from_slice(&buffer[..n]);
                }
                body.truncate(length);
                kept.lock().expect("the bodies").push(body);
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
            });
        }
    });
    (format!("http://{address}"), bodies)
}

/// How long the calls took, each kind told apart by an attribute: `took`, the
/// route of an HTTP request, or the status code of a gRPC call.
const TOOK: [(&str, f64); 5] = [
    ("short", 0.000_3),
    ("quick", 0.002),
    ("slow", 2.0),
    ("long", 240.0),
    ("longest", 2400.0),
];

fn took_by(point: &HistogramDataPoint) -> f64 {
    point
        .attributes
        .iter()
        .find_map(
            |kv| match (kv.key.as_str(), kv.value.as_ref()?.value.as_ref()?) {
                ("took" | "http.route", Value::StringValue(kind)) => {
                    TOOK.iter().find(|(k, _)| k == kind).map(|(_, s)| *s)
                }
                ("rpc.grpc.status_code", Value::IntValue(code)) => {
                    TOOK.get(usize::try_from(*code).ok()?).map(|(_, s)| *s)
                }
                _ => None,
            },
        )
        .expect("the kind of call")
}

/// The quantile `q` of a histogram, reckoned as Prometheus's
/// `histogram_quantile` reckons it from the same buckets.
fn quantile(q: f64, point: &HistogramDataPoint) -> f64 {
    let bounds = &point.explicit_bounds;
    let rank = q * point.count as f64;
    let mut below = 0u64;
    for (at, &count) in point.bucket_counts.iter().enumerate() {
        if count > 0 && (below + count) as f64 >= rank {
            let Some(&upper) = bounds.get(at) else {
                return *bounds.last().expect("a bound");
            };
            let lower = match at {
                0 => 0.0_f64.min(upper),
                _ => bounds[at - 1],
            };
            return lower + (upper - lower) * (rank - below as f64) / count as f64;
        }
        below += count;
    }
    f64::NAN
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_quantile_of_every_duration_is_near_what_the_calls_took() {
    let (endpoint, bodies) = collector().await;
    let config = TelemetryConfig {
        endpoint,
        protocol: Some(Protocol::Http),
        headers: BTreeMap::new(),
        traces: Some(false),
        metrics: Some(true),
        logs: Some(false),
        sample: None,
        metrics_every: NonZeroU64::new(3600),
        resource: BTreeMap::new(),
    };
    let telemetry = init(Service::Control, Some("node-1"), Some(&config)).expect("telemetry");

    let meter = global::meter("seconds");
    for name in DURATIONS {
        let histogram = meter.f64_histogram(name).with_unit("s").build();
        for (code, (kind, seconds)) in (0..).zip(TOOK) {
            for _ in 0..100 {
                match name {
                    rpc::SERVER_DURATION => record_server_metrics(Rpc::Unknown, code, seconds),
                    rpc::HTTP_SERVER_DURATION => {
                        record_http_server_metrics("GET", kind, 200, seconds)
                    }
                    _ => histogram.record(seconds, &[KeyValue::new("took", kind)]),
                }
            }
        }
    }
    telemetry.shutdown();

    let mut seen: BTreeMap<&str, Vec<HistogramDataPoint>> = BTreeMap::new();
    for body in bodies.lock().expect("the bodies").iter() {
        let request = ExportMetricsServiceRequest::decode(body.as_slice()).expect("OTLP");
        for metric in request
            .resource_metrics
            .iter()
            .flat_map(|resource| &resource.scope_metrics)
            .flat_map(|scope| &scope.metrics)
        {
            let Some(name) = DURATIONS.into_iter().find(|name| *name == metric.name) else {
                continue;
            };
            assert_eq!(metric.unit, "s", "{name} keeps its unit");
            if let Some(Data::Histogram(histogram)) = &metric.data {
                seen.entry(name)
                    .or_default()
                    .extend(histogram.data_points.iter().cloned());
            }
        }
    }

    for name in DURATIONS {
        let points = seen.get(name).unwrap_or_else(|| panic!("{name} is sent"));
        assert_eq!(
            points.len(),
            TOOK.len(),
            "{name}: one point for each kind of call"
        );
        for point in points {
            let seconds = took_by(point);
            let p95 = quantile(0.95, point);
            assert!(
                p95 >= seconds * 0.4 && p95 <= seconds * 2.5,
                "{name}: every call took {seconds} s, but its p95 is {p95:.4} s over the bounds {:?}",
                point.explicit_bounds
            );
        }
    }
}
