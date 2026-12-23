use std::net::{Ipv4Addr, SocketAddr};
use std::process::{Output, Stdio};
use std::sync::{Arc, Mutex};

use prost::Message;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::codegen::BoxStream;
use tonic::{Request, Response, Status, async_trait};
use virtax_cluster_proto::Control;
use virtax_control_api::cluster as c;
use virtax_control_api::license as l;
use virtax_control_api::usage_reports as u;

const TEXT: &str = "virtax-lic1_THE-TEXT-ITSELF";
const UNBOUND_EVALUATION: &str = "virtax-lic1_AN-EVALUATION-FOR-NO-CLUSTER";
const UNBOUND_WORDS: &str =
    "An evaluation license names the cluster it is for, and this one names none.";

#[derive(Clone)]
struct Fake {
    at: Ipv4Addr,
    installed: Arc<Mutex<Vec<String>>>,
    seen: fn() -> l::LicenseSeen,
}

#[async_trait]
impl c::cluster_server::Cluster for Fake {
    async fn leadership(
        &self,
        _: Request<c::LeadershipRequest>,
    ) -> Result<Response<BoxStream<c::LeadershipAnswer>>, Status> {
        let answer = c::LeadershipAnswer {
            leader: Some(Control {
                name: "ctl-0".to_owned(),
                at: self.at.to_string(),
                ..Default::default()
            }),
        };
        Ok(Response::new(Box::pin(tokio_stream::StreamExt::chain(
            tokio_stream::iter([Ok(answer)]),
            tokio_stream::pending(),
        ))))
    }
}

fn time(seconds: i64) -> Option<prost_types::Timestamp> {
    Some(prost_types::Timestamp { seconds, nanos: 0 })
}

fn held() -> l::LicenseSeen {
    l::LicenseSeen {
        cluster: Some("00112233445566778899aabbccddeeff".to_owned()),
        state: Some(l::license_seen::State::ExpiringSoon(
            l::license_seen::Held {
                license: Some(l::LicenseNamed {
                    id: "000102030405060708090a0b0c0d0e0f".to_owned(),
                    licensee: "Example-Ltd".to_owned(),
                    issued: time(1_797_206_400),
                    expires: time(1_799_798_399),
                    grace: 30,
                    terms: Some(l::Terms::SmallCompany.into()),
                    cluster: None,
                    features: vec![l::Feature::UsageReportsOptOut.into()],
                }),
            },
        )),
    }
}

fn refused(name: &str, code: tonic::Code, reason: &str, detail: Vec<u8>) -> Status {
    #[derive(Clone, PartialEq, Message)]
    struct Any {
        #[prost(string, tag = "1")]
        type_url: String,
        #[prost(bytes = "vec", tag = "2")]
        value: Vec<u8>,
    }
    #[derive(Clone, PartialEq, Message)]
    struct RpcStatus {
        #[prost(int32, tag = "1")]
        code: i32,
        #[prost(string, tag = "2")]
        message: String,
        #[prost(message, repeated, tag = "3")]
        details: Vec<Any>,
    }
    let details = RpcStatus {
        code: code as i32,
        message: reason.to_owned(),
        details: vec![Any {
            type_url: format!("type.googleapis.com/{name}"),
            value: detail,
        }],
    };
    Status::with_details(code, reason, details.encode_to_vec().into())
}

#[async_trait]
impl l::license_server::License for Fake {
    async fn install(
        &self,
        request: Request<l::InstallRequest>,
    ) -> Result<Response<l::LicenseSeen>, Status> {
        let text = request.into_inner().text;
        if let Ok(mut installed) = self.installed.lock() {
            installed.push(text.clone());
        }
        match text.as_str() {
            TEXT => Ok(Response::new(held())),
            UNBOUND_EVALUATION => Err(refused(
                "virtax.control.license.NotTaken",
                tonic::Code::InvalidArgument,
                "the text is not a license this cluster takes",
                l::NotTaken {
                    why: l::Rejection::UnboundEvaluation.into(),
                }
                .encode_to_vec(),
            )),
            _ => Err(refused(
                "virtax.control.license.NotTaken",
                tonic::Code::InvalidArgument,
                "the text is not a license this cluster takes",
                l::NotTaken {
                    why: l::Rejection::BadSignature.into(),
                }
                .encode_to_vec(),
            )),
        }
    }

    async fn get(&self, _: Request<l::GetRequest>) -> Result<Response<l::LicenseSeen>, Status> {
        Ok(Response::new((self.seen)()))
    }

    async fn remove(
        &self,
        _: Request<l::RemoveRequest>,
    ) -> Result<Response<l::LicenseSeen>, Status> {
        Err(refused(
            "virtax.control.license.NoLicense",
            tonic::Code::NotFound,
            "the cluster has no license",
            l::NoLicense {}.encode_to_vec(),
        ))
    }
}

#[async_trait]
impl u::usage_reports_server::UsageReports for Fake {
    async fn get(&self, _: Request<u::GetRequest>) -> Result<Response<u::Reporting>, Status> {
        Ok(Response::new(u::Reporting {
            sent: true,
            because: u::Because::NoOptOut.into(),
            last: time(1_797_210_000),
            next: Some(u::UsageReport {
                format: 1,
                cluster: "00112233445566778899aabbccddeeff".to_owned(),
                release: "0.1.10".to_owned(),
                commit: "abc123".to_owned(),
                sent: time(1_797_213_600),
                license: Some(u::ReportLicense {
                    state: Some(u::report_license::State::None(u::report_license::Unheld {})),
                }),
                nodes: vec![
                    u::NodeSize {
                        kind: u::NodeKind::Control.into(),
                        cpus: None,
                        memory: None,
                    },
                    u::NodeSize {
                        kind: u::NodeKind::Worker.into(),
                        cpus: Some(64),
                        memory: Some(512 << 30),
                    },
                ],
                controls: 1,
                workers: 1,
                ingress: 0,
                worker_cpus: 64,
                worker_memory: 512 << 30,
                machines: 3,
                machine_cpus: 6,
                machine_memory: 12 << 30,
                disks: 4,
                networks: 1,
                points: 2,
            }),
        }))
    }
}

async fn serve(last: u8) -> (Ipv4Addr, Arc<Mutex<Vec<String>>>) {
    serve_seeing(last, held).await
}

fn unbound_evaluation_held() -> l::LicenseSeen {
    l::LicenseSeen {
        cluster: Some("00112233445566778899aabbccddeeff".to_owned()),
        state: Some(l::license_seen::State::Rejected(l::license_seen::Refused {
            why: l::Rejection::UnboundEvaluation.into(),
        })),
    }
}

async fn serve_seeing(
    last: u8,
    seen: fn() -> l::LicenseSeen,
) -> (Ipv4Addr, Arc<Mutex<Vec<String>>>) {
    let at = Ipv4Addr::new(127, 83, 0, last);
    let listener = TcpListener::bind(SocketAddr::from((at, 7400)))
        .await
        .expect("a loopback address to listen on");
    let installed = Arc::default();
    let fake = Fake {
        at,
        installed: Arc::clone(&installed),
        seen,
    };
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(c::cluster_server::ClusterServer::new(fake.clone()))
            .add_service(l::license_server::LicenseServer::new(fake.clone()))
            .add_service(u::usage_reports_server::UsageReportsServer::new(fake))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );
    (at, installed)
}

async fn vx(api: Ipv4Addr, words: &[&str], input: &[u8]) -> Output {
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_vx"))
        .args(words)
        .env("VIRTAX_API", api.to_string())
        .env("VIRTAX_API_KEY", "secret")
        .env("HOME", std::env::temp_dir().join("vx-license"))
        .env("LOCALAPPDATA", std::env::temp_dir().join("vx-license"))
        .env("NO_COLOR", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("vx runs");
    let mut stdin = child.stdin.take().expect("a stdin");
    stdin.write_all(input).await.expect("written");
    drop(stdin);
    child.wait_with_output().await.expect("vx ends")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

const SHOWN: &str = "   Cluster id: 00112233445566778899aabbccddeeff
      License: expiring-soon
     Licensee: Example-Ltd
   License id: 000102030405060708090a0b0c0d0e0f
        Terms: Small Company Exception
     Features: usage-reports-opt-out
       Issued: 2026-12-14 00:00:00Z
      Expires: 2027-01-12 23:59:59Z
Days of grace: 30
     Bound to: any cluster

";

#[tokio::test(flavor = "multi_thread")]
async fn a_license_is_installed_from_standard_input_or_a_file_and_never_shown() {
    let (api, installed) = serve(1).await;
    let output = vx(
        api,
        &["license", "install"],
        format!("  {TEXT}\n").as_bytes(),
    )
    .await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), SHOWN);
    let file = std::env::temp_dir().join(format!("vx-license-{}.txt", std::process::id()));
    std::fs::write(&file, format!("{TEXT}\n")).expect("written");
    let path = file.to_str().expect("a path");
    let output = vx(api, &["license", "install", "--file", path], b"").await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(!text(&output.stdout).contains(TEXT));
    assert!(!text(&output.stderr).contains(TEXT));
    let _ = std::fs::remove_file(&file);
    assert_eq!(
        installed.lock().expect("heard").clone(),
        [TEXT.to_owned(), TEXT.to_owned()]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_text_not_taken_says_why_and_nothing_of_itself() {
    let (api, _) = serve(2).await;
    let output = vx(api, &["license", "install"], b"virtax-lic1_CHANGED").await;
    assert_eq!(output.status.code(), Some(2));
    let said = text(&output.stderr);
    assert!(!said.contains("CHANGED"), "{said}");
    assert!(
        said.contains("the text is not a license this cluster takes"),
        "{said}"
    );
    assert!(said.contains("bad-signature"), "{said}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_license_is_shown_with_everything_it_names_and_as_json() {
    let (api, _) = serve(3).await;
    let output = vx(api, &["license", "get"], b"").await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), SHOWN);
    let output = vx(api, &["--json", "license", "get"], b"").await;
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON");
    assert_eq!(
        json,
        virtax_client::shape::answer(&held(), "virtax.control.license.LicenseSeen")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_license_the_cluster_has_not_is_missing() {
    let (api, _) = serve(4).await;
    let output = vx(api, &["license", "remove"], b"").await;
    assert_eq!(output.status.code(), Some(3));
    assert!(text(&output.stderr).contains("the cluster has no license"));
}

#[tokio::test(flavor = "multi_thread")]
async fn usage_reports_say_whether_they_are_sent_and_every_field_of_the_report() {
    let (api, _) = serve(5).await;
    let output = vx(api, &["usage-reports"], b"").await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "Reports are sent. The configuration turns them off, which takes a license that allows it, and the cluster has none.
The last report was sent at 2026-12-14 01:00:00Z.
The next report, as it would be sent now:
            Format: 1
        Cluster id: 00112233445566778899aabbccddeeff
           Release: 0.1.10
            Commit: abc123
              Sent: 2026-12-14 02:00:00Z
           License: none
     Control nodes: 1
           Workers: 1
     Ingress nodes: 0
             Nodes: control
                    worker, 64 processors, 512 GiB
 Worker processors: 64
     Worker memory: 512 GiB
          Machines: 3
Machine processors: 6
    Machine memory: 12 GiB
             Disks: 4
          Networks: 1
            Points: 2

"
    );
    let output = vx(api, &["--json", "usage-reports"], b"").await;
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON");
    assert_eq!(
        json["next"]["nodes"][1],
        serde_json::json!({"kind": "worker", "cpus": 64, "memory": 512_u64 << 30})
    );
    assert_eq!(json["because"], "no-opt-out");
    assert_eq!(json["last"], "2026-12-14T01:00:00Z");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_evaluation_that_names_no_cluster_is_said_by_its_reason_and_its_words() {
    let (api, _) = serve_seeing(9, unbound_evaluation_held).await;
    let output = vx(api, &["license", "install"], UNBOUND_EVALUATION.as_bytes()).await;
    assert_eq!(output.status.code(), Some(2));
    let said = text(&output.stderr);
    assert!(!said.contains("AN-EVALUATION"), "{said}");
    assert!(
        said.contains("the text is not a license this cluster takes"),
        "{said}"
    );
    assert!(said.contains("unbound-evaluation"), "{said}");
    let output = vx(api, &["license", "get"], b"").await;
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let shown = text(&output.stdout);
    assert!(shown.contains("rejected"), "{shown}");
    assert!(shown.contains(UNBOUND_WORDS), "{shown}");
    let output = vx(api, &["--json", "license", "get"], b"").await;
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON");
    assert_eq!(json["why"], "unbound-evaluation");
}
