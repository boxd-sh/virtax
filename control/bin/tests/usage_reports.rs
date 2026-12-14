mod common;

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use prost::Message;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tonic::Code;
use tonic::transport::Channel;
use virtax_control_api::cluster::cluster_client::ClusterClient;
use virtax_control_api::license::license_client::LicenseClient;
use virtax_control_api::network::network_client::NetworkClient;
use virtax_control_api::proof::Proof;
use virtax_control_api::usage_reports::usage_reports_client::UsageReportsClient;
use virtax_control_api::{PORT, cluster, license, network, usage_reports};
use virtax_program::testing::{Running, loopback, tcp};

const PATIENCE: Duration = Duration::from_secs(30);
const DEVELOPMENT_LICENSE: &str = include_str!("../../license/tests/vectors/opt-out.txt");

fn configure(directory: &Path, addresses: &[Ipv4Addr], at: usize, report_to: &str) -> PathBuf {
    let controls: Vec<String> = addresses
        .iter()
        .enumerate()
        .map(|(index, address)| format!("{{ name = \"ctl-{index}\", at = \"{address}\" }}"))
        .collect();
    let config = directory.join(format!("control-{at}.toml"));
    std::fs::write(
        &config,
        format!(
            r#"
            [common]
            controls = [{controls}]
            kek = "kek"
            node_key = "node-key"

            [own]
            name = "ctl-{at}"
            at = "{address}"
            listen = "{address}"
            keep = "{keep}"
            report_to = "{report_to}"
            report_every = 1
            "#,
            controls = controls.join(", "),
            address = addresses[at],
            keep = directory.join(format!("keep-{at}")).display(),
        ),
    )
    .expect("the configuration is written");
    config
}

fn start(config: &Path) -> Running {
    Running::start(
        env!("CARGO_BIN_EXE_virtax-control"),
        &["--config", config.to_str().expect("the path is UTF-8")],
    )
}

fn addresses(count: u8, test: u8) -> Vec<Ipv4Addr> {
    let [_, b, c, _] = loopback().octets();
    (0..count)
        .map(|index| Ipv4Addr::new(127, b, c.wrapping_add(test), 10 + index))
        .collect()
}

async fn leader(api: &Channel, proof: &Proof, not: Option<&str>) -> String {
    let mut cluster = ClusterClient::with_interceptor(api.clone(), proof.clone());
    tokio::time::timeout(PATIENCE, async {
        loop {
            if let Ok(nodes) = cluster.nodes(cluster::NodesRequest {}).await
                && let Some(leader) = nodes.into_inner().leader
                && Some(leader.as_str()) != not
            {
                return leader;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("a leader is elected in time")
}

async fn a_network_is_made(api: &Channel, proof: &Proof) {
    let mut networks = NetworkClient::with_interceptor(api.clone(), proof.clone());
    tokio::time::timeout(PATIENCE, async {
        loop {
            if networks
                .create(network::CreateRequest {
                    described: None,
                    range: None,
                })
                .await
                .is_ok()
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the cluster makes a network");
}

fn detail(status: &tonic::Status) -> (String, Vec<u8>) {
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
    let said = RpcStatus::decode(status.details()).expect("the standard status");
    let any = said.details.into_iter().next().expect("one detail");
    (any.type_url, any.value)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cluster_without_an_id_holds_no_license_and_sends_no_report() {
    let directory = tempfile::tempdir().expect("a directory");
    let address = addresses(1, 0);
    let config = configure(directory.path(), &address, 0, "http://receiver.invalid/");
    let mut running = start(&config);
    let api = tcp(&mut running, SocketAddr::new(address[0].into(), PORT)).await;
    let proof = common::operator(&config).await;
    leader(&api, &proof, None).await;
    let mut licenses = LicenseClient::with_interceptor(api.clone(), proof.clone());

    let seen = licenses
        .get(license::GetRequest {})
        .await
        .expect("the license is seen")
        .into_inner();
    assert_eq!(seen.cluster, None);
    assert!(matches!(
        seen.state,
        Some(license::license_seen::State::None(_))
    ));

    let refused = licenses
        .install(license::InstallRequest {
            text: String::from("virtax-lic1_AAAA"),
        })
        .await
        .expect_err("not a license");
    assert_eq!(refused.code(), Code::InvalidArgument);
    assert_eq!(
        refused.message(),
        "the text is not a license this cluster takes"
    );
    let (name, value) = detail(&refused);
    assert_eq!(name, "type.googleapis.com/virtax.control.license.NotTaken");
    assert_eq!(
        license::NotTaken::decode(value.as_slice())
            .expect("NotTaken")
            .why(),
        license::Rejection::NotALicense
    );
    assert!(!format!("{refused:?}").contains("virtax-lic1_AAAA"));

    let waits = licenses
        .install(license::InstallRequest {
            text: String::from(DEVELOPMENT_LICENSE),
        })
        .await
        .expect_err("no build of this cluster keeps a license yet");
    assert_eq!(waits.code(), Code::Unavailable);
    assert_eq!(
        detail(&waits).0,
        "type.googleapis.com/virtax.control.machine.RulesNotAgreed"
    );
    assert!(!format!("{waits:?}").contains(DEVELOPMENT_LICENSE.trim()));

    let empty = licenses
        .install(license::InstallRequest {
            text: String::new(),
        })
        .await
        .expect_err("no text");
    assert_eq!(empty.message(), "the request leaves out text");

    let none = licenses
        .remove(license::RemoveRequest {})
        .await
        .expect_err("no license to remove");
    assert_eq!(none.code(), Code::NotFound);
    assert_eq!(none.message(), "the cluster has no license");

    let reporting = UsageReportsClient::with_interceptor(api.clone(), proof.clone())
        .get(usage_reports::GetRequest {})
        .await
        .expect("how the reports are sent")
        .into_inner();
    assert!(!reporting.sent);
    assert_eq!(reporting.because(), usage_reports::Because::NoClusterId);
    assert_eq!(reporting.last, None);
    assert_eq!(reporting.next, None);
}

enum Receiver {
    Missing,
    Refusing,
    Failing,
    Silent,
}

async fn receiving(receiver: &Receiver) -> (String, Option<tokio::task::JoinHandle<()>>) {
    let listener = || async { TcpListener::bind("127.0.0.1:0").await.expect("a port") };
    match receiver {
        Receiver::Missing => (String::from("http://receiver.invalid/"), None),
        Receiver::Refusing => {
            let listener = listener().await;
            let at = listener.local_addr().expect("an address");
            drop(listener);
            (format!("http://{at}/"), None)
        }
        Receiver::Failing => {
            let listener = listener().await;
            let at = listener.local_addr().expect("an address");
            let serving = tokio::spawn(async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 500 Internal Server Error\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                        )
                        .await;
                }
            });
            (format!("http://{at}/"), Some(serving))
        }
        Receiver::Silent => {
            let listener = listener().await;
            let at = listener.local_addr().expect("an address");
            let serving = tokio::spawn(async move {
                let mut held = Vec::new();
                while let Ok((stream, _)) = listener.accept().await {
                    held.push(stream);
                }
            });
            (format!("http://{at}/"), Some(serving))
        }
    }
}

async fn as_always(receiver: Receiver, test: u8) {
    let directory = tempfile::tempdir().expect("a directory");
    let addresses = addresses(3, test);
    let (report_to, serving) = receiving(&receiver).await;
    let configs: Vec<PathBuf> = (0..addresses.len())
        .map(|at| configure(directory.path(), &addresses, at, &report_to))
        .collect();
    let mut nodes: HashMap<String, Running> = configs
        .iter()
        .enumerate()
        .map(|(at, config)| (format!("ctl-{at}"), start(config)))
        .collect();
    let mut apis = HashMap::new();
    for (at, address) in addresses.iter().enumerate() {
        let name = format!("ctl-{at}");
        let running = nodes.get_mut(&name).expect("it runs");
        apis.insert(
            name,
            tcp(running, SocketAddr::new((*address).into(), PORT)).await,
        );
    }
    let proof = common::operator(&configs[0]).await;
    let first = leader(&apis["ctl-0"], &proof, None).await;
    a_network_is_made(&apis[&first], &proof).await;

    drop(nodes.remove(&first));
    let other = apis
        .keys()
        .find(|name| **name != first)
        .cloned()
        .expect("another control node");
    let second = leader(&apis[&other], &proof, Some(&first)).await;
    a_network_is_made(&apis[&second], &proof).await;
    let follower = apis
        .keys()
        .find(|name| **name != first && **name != second)
        .cloned()
        .expect("a follower");
    let reporting = UsageReportsClient::with_interceptor(apis[&follower].clone(), proof.clone())
        .get(usage_reports::GetRequest {})
        .await
        .expect("a follower asks the leader")
        .into_inner();
    assert_eq!(reporting.because(), usage_reports::Because::NoClusterId);
    for running in nodes.values_mut() {
        assert_eq!(running.exited(), None);
    }
    if let Some(serving) = serving {
        serving.abort();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cluster_with_no_receiver_to_find_works_as_always() {
    as_always(Receiver::Missing, 1).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cluster_whose_receiver_refuses_works_as_always() {
    as_always(Receiver::Refusing, 2).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cluster_whose_receiver_answers_errors_works_as_always() {
    as_always(Receiver::Failing, 3).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cluster_whose_receiver_never_answers_works_as_always() {
    as_always(Receiver::Silent, 4).await;
}
