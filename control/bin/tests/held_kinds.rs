//! Control answers for hosts, zones, certificates, stores, keys and registry
//! credentials from the kinds it holds as tables: a get finds each row, a
//! list gives every row in the order they were made (rows whose ids sort
//! otherwise), and a caller is signed in with its key. No answer printed
//! here holds a sealed value: assertions are on ids and lengths.

mod common;

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use tonic::transport::Channel;
use virtax_control_api::access::access_client::AccessClient;
use virtax_control_api::access::me_answer;
use virtax_control_api::certificate::certificate_client::CertificateClient;
use virtax_control_api::cluster::cluster_client::ClusterClient;
use virtax_control_api::host::host_client::HostClient;
use virtax_control_api::proof::Proof;
use virtax_control_api::registry::registry_credential_client::RegistryCredentialClient;
use virtax_control_api::secret::secret_client::SecretClient;
use virtax_control_api::zone::zone_client::ZoneClient;
use virtax_control_api::{PORT, access, certificate, cluster, host, registry, secret, zone};
use virtax_program::testing::{Running, loopback, tcp};

const PATIENCE: Duration = Duration::from_secs(20);

/// How many rows of each kind are made: enough that ids made at random come
/// out of their order nearly always, and the test makes more until they do.
const ROWS: usize = 3;
const MOST: usize = 12;

fn configure(directory: &Path, address: Ipv4Addr) -> PathBuf {
    let config = directory.join("control.toml");
    std::fs::write(
        &config,
        format!(
            r#"
            [common]
            controls = [{{ name = "ctl-0", at = "{address}" }}]
            kek = "kek"
            node_key = "node-key"
            default_issuer = "own"
            raise_after = 0
            ranges = [{{ name = "web", use = "hosts", blocks = ["203.0.113.16"] }}]

            [[common.issuers]]
            kind = "ca"
            name = "own"
            certificate = """{certificate}"""
            key = """{key}"""

            [own]
            name = "ctl-0"
            at = "{address}"
            listen = "{address}"
            keep = "{keep}"
            "#,
            certificate = include_str!("fixtures/certificate.pem"),
            key = include_str!("fixtures/key.pem"),
            keep = directory.join("keep").display()
        ),
    )
    .expect("the configuration is written");
    config
}

async fn led(api: &Channel, proof: &Proof) {
    let mut cluster = ClusterClient::with_interceptor(api.clone(), proof.clone());
    tokio::time::timeout(PATIENCE, async {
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

/// Whether `ids`, in the order they were made, are not in their own order.
fn out_of_order(ids: &[String]) -> bool {
    !ids.is_sorted()
}

#[tokio::test]
async fn each_held_kind_is_got_listed_in_the_order_made_and_a_key_signs_its_caller_in() {
    tokio::time::timeout(Duration::from_secs(180), async {
        let directory = tempfile::tempdir().expect("a directory");
        let address = loopback();
        let config = configure(directory.path(), address);
        let mut running = Running::start(
            env!("CARGO_BIN_EXE_virtax-control"),
            &["--config", config.to_str().expect("a path")],
        );
        let api = tcp(&mut running, SocketAddr::new(address.into(), PORT)).await;
        let proof = common::operator(&config).await;
        led(&api, &proof).await;

        let mut zones = ZoneClient::with_interceptor(api.clone(), proof.clone());
        let mut made = Vec::new();
        while made.len() < ROWS || (!out_of_order(&made) && made.len() < MOST) {
            let zone = zones
                .create(zone::CreateRequest {
                    domain: format!("z{}.example.test", made.len()),
                    described: None,
                })
                .await
                .expect("a zone is made")
                .into_inner();
            made.push(zone.id);
        }
        assert!(out_of_order(&made), "zones made out of their ids' order");
        for id in &made {
            let got = zones
                .get(zone::GetRequest { zone: id.clone() })
                .await
                .expect("the zone is there")
                .into_inner();
            assert_eq!(got.id, *id);
        }
        let listed: Vec<String> = zones
            .list(zone::ListRequest::default())
            .await
            .expect("the zones are listed")
            .into_inner()
            .zones
            .into_iter()
            .map(|zone| zone.id)
            .collect();
        assert_eq!(listed, made, "zones in the order made");

        let mut hosts = HostClient::with_interceptor(api.clone(), proof.clone());
        let mut made = Vec::new();
        while made.len() < ROWS || (!out_of_order(&made) && made.len() < MOST) {
            let creating = host::CreateRequest {
                hostname: format!("h{}.elsewhere.test", made.len()),
                mode: Some(virtax_cluster::proto::Mode::Pass as i32),
                ..Default::default()
            };
            let host = tokio::time::timeout(PATIENCE, async {
                loop {
                    match hosts.create(creating.clone()).await {
                        Ok(host) => return host.into_inner(),
                        Err(status) if status.code() == tonic::Code::Unavailable => {
                            tokio::time::sleep(Duration::from_millis(200)).await;
                        }
                        Err(status) => panic!("a host is made: {}", status.message()),
                    }
                }
            })
            .await
            .expect("a host with no target is made once the rules are raised");
            made.push(host.id);
        }
        assert!(out_of_order(&made), "hosts made out of their ids' order");
        for id in &made {
            let got = hosts
                .get(host::GetRequest { host: id.clone() })
                .await
                .expect("the host is there")
                .into_inner();
            assert_eq!(got.id, *id);
        }
        let listed: Vec<String> = hosts
            .list(host::ListRequest::default())
            .await
            .expect("the hosts are listed")
            .into_inner()
            .hosts
            .into_iter()
            .map(|host| host.id)
            .collect();
        assert_eq!(listed, made, "hosts in the order made");

        let mut certificates = CertificateClient::with_interceptor(api.clone(), proof.clone());
        let mut made = Vec::new();
        while made.len() < ROWS || (!out_of_order(&made) && made.len() < MOST) {
            let issued = certificates
                .issue(certificate::IssueRequest {
                    hostnames: vec![format!("c{}.elsewhere.test", made.len())],
                    issuer: String::from("own"),
                    described: None,
                })
                .await
                .expect("a certificate is asked for")
                .into_inner();
            made.push(issued.id);
        }
        assert!(
            out_of_order(&made),
            "certificates made out of their ids' order"
        );
        for id in &made {
            let got = certificates
                .get(certificate::GetRequest {
                    certificate: id.clone(),
                })
                .await
                .expect("the certificate is there")
                .into_inner();
            assert_eq!(got.id, *id);
        }
        let listed: Vec<String> = certificates
            .list(certificate::ListRequest::default())
            .await
            .expect("the certificates are listed")
            .into_inner()
            .certificates
            .into_iter()
            .map(|certificate| certificate.id)
            .collect();
        assert_eq!(listed, made, "certificates in the order made");

        let mut secrets = SecretClient::with_interceptor(api.clone(), proof.clone());
        let mut made = Vec::new();
        while made.len() < ROWS || (!out_of_order(&made) && made.len() < MOST) {
            let store = secrets
                .create_store(secret::CreateStoreRequest {
                    secrets: HashMap::from([(String::from("token"), b"not a secret".to_vec())]),
                    described: None,
                })
                .await
                .expect("a store is made")
                .into_inner();
            made.push(store.id);
        }
        assert!(out_of_order(&made), "stores made out of their ids' order");
        for id in &made {
            let got = secrets
                .get_store(secret::GetStoreRequest { store: id.clone() })
                .await
                .expect("the store is there")
                .into_inner();
            assert_eq!((got.id.as_str(), got.secrets.len()), (id.as_str(), 1));
        }
        let listed: Vec<String> = secrets
            .list_stores(secret::ListStoresRequest::default())
            .await
            .expect("the stores are listed")
            .into_inner()
            .stores
            .into_iter()
            .map(|store| store.id)
            .collect();
        assert_eq!(listed, made, "stores in the order made");

        let mut credentials =
            RegistryCredentialClient::with_interceptor(api.clone(), proof.clone());
        let mut made = Vec::new();
        while made.len() < ROWS || (!out_of_order(&made) && made.len() < MOST) {
            let credential = credentials
                .create(registry::CreateRequest {
                    registry: format!("r{}.example.test", made.len()),
                    username: String::from("someone"),
                    password: Some(registry::create_request::Password::Text(String::from(
                        "not a password",
                    ))),
                    described: None,
                })
                .await
                .expect("a credential is made")
                .into_inner();
            made.push(credential.id);
        }
        assert!(
            out_of_order(&made),
            "credentials made out of their ids' order"
        );
        for id in &made {
            let got = credentials
                .get(registry::GetRequest {
                    credential: id.clone(),
                })
                .await
                .expect("the credential is there")
                .into_inner();
            assert_eq!(got.id, *id);
        }
        let listed: Vec<String> = credentials
            .list(registry::ListRequest::default())
            .await
            .expect("the credentials are listed")
            .into_inner()
            .credentials
            .into_iter()
            .map(|credential| credential.id)
            .collect();
        assert_eq!(listed, made, "credentials in the order made");

        let mut keys = Vec::new();
        let mut made = Vec::new();
        while made.len() < ROWS || (!out_of_order(&made) && made.len() < MOST) {
            let key = common::operator(&config).await;
            let me = AccessClient::with_interceptor(api.clone(), key.clone())
                .me(access::MeRequest {})
                .await
                .expect("a caller with a key is signed in")
                .into_inner();
            let Some(me_answer::With::Key(id)) = me.with else {
                panic!("signed in with a key");
            };
            made.push(id);
            keys.push(key);
        }
        assert!(out_of_order(&made), "keys made out of their ids' order");
        let mut access = AccessClient::with_interceptor(api.clone(), proof.clone());
        for id in &made {
            let got = access
                .get_key(access::GetKeyRequest { key: id.clone() })
                .await
                .expect("the key is there")
                .into_inner();
            assert_eq!(got.id, *id);
        }
        let listed: Vec<String> = access
            .list_keys(access::ListKeysRequest::default())
            .await
            .expect("the keys are listed")
            .into_inner()
            .keys
            .into_iter()
            .map(|key| key.id)
            .filter(|id| made.contains(id))
            .collect();
        assert_eq!(listed, made, "keys in the order made");
    })
    .await
    .expect("the test finishes in time");
}
