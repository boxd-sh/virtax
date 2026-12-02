mod common;

use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::time::Duration;

use tonic::transport::Channel;
use virtax_control_api::cluster::cluster_client::ClusterClient;
use virtax_control_api::{PORT, cluster};
use virtax_program::testing::{Running, loopback, tcp};

fn start(config: &Path) -> Running {
    Running::start(
        env!("CARGO_BIN_EXE_virtax-control"),
        &["--config", config.to_str().expect("the path is UTF-8")],
    )
}

fn configure(directory: &Path, address: Ipv4Addr) -> std::path::PathBuf {
    let config = directory.join("control.toml");
    std::fs::write(
        &config,
        format!(
            r#"
            [common]
            controls = [{{ name = "ctl-0", at = "{address}" }}]
            kek = "kek"
            node_key = "node-key"

            [own]
            name = "ctl-0"
            at = "{address}"
            listen = "{address}"
            keep = "{keep}"
            "#,
            keep = directory.join("keep").display()
        ),
    )
    .expect("the configuration is written");
    config
}

async fn led(api: &Channel, proof: &virtax_control_api::proof::Proof) {
    let mut cluster = ClusterClient::with_interceptor(api.clone(), proof.clone());
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Ok(nodes) = cluster.nodes(cluster::NodesRequest {}).await
                && nodes.into_inner().leader.is_some()
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("a leader is elected in time");
}

#[tokio::test]
async fn a_followed_stream_with_nothing_to_tell_answers_at_once() {
    let directory = tempfile::tempdir().unwrap();
    let address = loopback();
    let config = configure(directory.path(), address);
    let mut running = start(&config);
    let api = tcp(&mut running, SocketAddr::new(address.into(), PORT)).await;
    let proof = common::operator(&config).await;
    led(&api, &proof).await;
    let mut cluster = ClusterClient::with_interceptor(api, proof);
    let started = std::time::Instant::now();
    let answered = tokio::time::timeout(
        Duration::from_secs(2),
        cluster.events(cluster::EventsRequest {
            follow: Some(true),
            machine: Some(String::from("mch_with_nothing_to_tell")),
            ..Default::default()
        }),
    )
    .await
    .expect("a followed stream answers before anything happens, so a caller can go on and ask")
    .expect("the stream is taken");
    drop(answered);
    assert!(started.elapsed() < Duration::from_secs(2));
    let started = std::time::Instant::now();
    tokio::time::timeout(
        Duration::from_secs(2),
        cluster.leadership(cluster::LeadershipRequest {}),
    )
    .await
    .expect("the leadership stream answers at once")
    .expect("the stream is taken");
    assert!(started.elapsed() < Duration::from_secs(2));
}
