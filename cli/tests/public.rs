use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::{Output, Stdio};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::codegen::BoxStream;
use tonic::transport::Server;
use tonic::{Request, Response, Status};
use virtax_cluster_proto as cluster;
use virtax_control_api::{
    certificate, cluster as clusters, gateway, guest_service, host, issuer, port, secret, zone,
};
use virtax_machine::proto as model;

static NEXT: AtomicU8 = AtomicU8::new(1);

type Heard = Arc<Mutex<Vec<String>>>;

fn heard(heard: &Heard, what: String) {
    heard
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(what);
}

fn public_port() -> cluster::PublicPort {
    cluster::PublicPort {
        id: "p-1".into(),
        range: "edge".into(),
        address: "203.0.113.7".into(),
        port: 8443,
        protocol: cluster::Protocol::Tcp.into(),
        to: Some(cluster::Target {
            machine: "m-7f3a".into(),
            net: "eth0".into(),
            port: 443,
        }),
        from: Vec::new(),
        name: "web".into(),
        labels: HashMap::from([("team".into(), "edge".into())]),
        tags: vec!["blue".into()],
        made: None,
    }
}

fn a_host() -> cluster::Host {
    cluster::Host {
        id: "h-1".into(),
        hostname: "app.example.com".into(),
        mode: cluster::Mode::Http.into(),
        to: Some(cluster::HostTarget {
            machine: "m-7f3a".into(),
            port: 8080,
        }),
        certificate: Some("c-1".into()),
        from: Vec::new(),
        proxy_protocol: None,
        dns: Some(cluster::host::Dns::Cluster(cluster::host::ByCluster {
            zone: "z-1".into(),
        })),
        resolves: true,
        ready: true,
        name: String::new(),
        labels: HashMap::new(),
        tags: Vec::new(),
        made: None,
        wakes: false,
    }
}

fn a_zone() -> cluster::Zone {
    cluster::Zone {
        id: "z-1".into(),
        domain: "example.com".into(),
        name_servers: vec!["ns1.example.net".into(), "ns2.example.net".into()],
        delegated: true,
        records: vec![cluster::DnsRecord {
            name: "www.example.com".into(),
            kind: cluster::RecordKind::A.into(),
            values: vec!["203.0.113.9".into()],
            ttl: 300,
            by: cluster::dns_record::By::Caller.into(),
        }],
        name: String::new(),
        labels: HashMap::new(),
        tags: Vec::new(),
        made: None,
    }
}

fn a_store(secrets: Vec<String>) -> model::SecretStore {
    model::SecretStore {
        id: "s-1".into(),
        secrets,
        name: String::new(),
        labels: HashMap::new(),
        tags: Vec::new(),
        made: None,
    }
}

#[derive(Clone)]
struct Fake {
    me: String,
    heard: Heard,
}

#[tonic::async_trait]
impl clusters::cluster_server::Cluster for Fake {
    async fn leadership(
        &self,
        _: Request<clusters::LeadershipRequest>,
    ) -> Result<Response<BoxStream<clusters::LeadershipAnswer>>, Status> {
        let answer = clusters::LeadershipAnswer {
            leader: Some(cluster::Control {
                name: "control-1".into(),
                at: self.me.clone(),
                ..Default::default()
            }),
        };
        let leaders = tokio_stream::iter([Ok(answer)]).chain(tokio_stream::pending());
        Ok(Response::new(Box::pin(leaders)))
    }
}

use tokio_stream::StreamExt;

#[tonic::async_trait]
impl port::port_server::Port for Fake {
    async fn allocate(
        &self,
        request: Request<port::AllocateRequest>,
    ) -> Result<Response<cluster::PublicPort>, Status> {
        let asked = match request
            .into_inner()
            .port
            .and_then(|port| port.port_or_range)
        {
            Some(model::port_or_range::PortOrRange::Ports(span)) => port::NotAPort {
                port: None,
                ports: Some(model::PortRange {
                    from: span.from,
                    to: span.to + 1,
                }),
            },
            _ => port::NotAPort {
                port: Some(70000),
                ports: None,
            },
        };
        Err(virtax_program::failure(
            tonic::Code::InvalidArgument,
            "this is not a port, or not a span of ports",
            "virtax.control.port.NotAPort",
            &asked,
        ))
    }

    async fn get(
        &self,
        request: Request<port::GetRequest>,
    ) -> Result<Response<cluster::PublicPort>, Status> {
        heard(
            &self.heard,
            format!("port.get {}", request.into_inner().port),
        );
        Ok(Response::new(public_port()))
    }

    async fn list(
        &self,
        request: Request<port::ListRequest>,
    ) -> Result<Response<port::ListAnswer>, Status> {
        let request = request.into_inner();
        heard(
            &self.heard,
            format!(
                "port.list range={:?} tags={:?}",
                request.range,
                request.matching.map(|matching| matching.tags)
            ),
        );
        Ok(Response::new(port::ListAnswer {
            ports: vec![public_port()],
        }))
    }

    async fn point(
        &self,
        request: Request<port::PointRequest>,
    ) -> Result<Response<cluster::PublicPort>, Status> {
        let mut port = public_port();
        port.to = request.into_inner().to;
        Ok(Response::new(port))
    }

    async fn allow(
        &self,
        request: Request<port::AllowRequest>,
    ) -> Result<Response<cluster::PublicPort>, Status> {
        let request = request.into_inner();
        heard(
            &self.heard,
            format!(
                "port.allow {} from={:?}",
                request.port,
                request.from.map(|from| from.blocks).unwrap_or_default()
            ),
        );
        Ok(Response::new(public_port()))
    }
}

#[tonic::async_trait]
impl host::host_server::Host for Fake {
    async fn ready(
        &self,
        _: Request<host::ReadyRequest>,
    ) -> Result<Response<cluster::Host>, Status> {
        Ok(Response::new(a_host()))
    }

    async fn get(&self, _: Request<host::GetRequest>) -> Result<Response<cluster::Host>, Status> {
        Err(virtax_program::failure(
            tonic::Code::NotFound,
            "no such host",
            "virtax.cluster.NoSuchHost",
            &virtax_cluster_proto::NoSuchHost {
                host: "h-9".to_owned(),
            },
        ))
    }

    async fn create(
        &self,
        request: Request<host::CreateRequest>,
    ) -> Result<Response<cluster::Host>, Status> {
        let request = request.into_inner();
        heard(
            &self.heard,
            format!(
                "host.create {} mode={:?} proxy={:?} choice={:?}",
                request.hostname, request.mode, request.proxy_protocol, request.certificate
            ),
        );
        if let Some(to) = request.to {
            heard(
                &self.heard,
                format!("host.create to={}:{}", to.machine, to.port),
            );
        }
        if request.hostname == "rules.example.com" {
            return Err(virtax_program::failure(
                tonic::Code::Unavailable,
                "the cluster's nodes do not all run a build that can do this yet",
                "virtax.control.machine.RulesNotAgreed",
                &virtax_control_api::machine::RulesNotAgreed {
                    needs: 2,
                    agreed: 1,
                    waits_for: vec!["worker-1".to_owned()],
                },
            ));
        }
        Ok(Response::new(a_host()))
    }

    async fn point(
        &self,
        request: Request<host::PointRequest>,
    ) -> Result<Response<cluster::Host>, Status> {
        let request = request.into_inner();
        heard(
            &self.heard,
            format!(
                "host.point {} to={:?}",
                request.host,
                request.to.map(|to| format!("{}:{}", to.machine, to.port))
            ),
        );
        Ok(Response::new(a_host()))
    }

    async fn allow(
        &self,
        request: Request<host::AllowRequest>,
    ) -> Result<Response<cluster::Host>, Status> {
        let request = request.into_inner();
        heard(
            &self.heard,
            format!(
                "host.allow {} from={:?}",
                request.host,
                request.from.map(|from| from.blocks).unwrap_or_default()
            ),
        );
        Ok(Response::new(a_host()))
    }
}

#[tonic::async_trait]
impl zone::zone_server::Zone for Fake {
    async fn get(&self, _: Request<zone::GetRequest>) -> Result<Response<cluster::Zone>, Status> {
        Ok(Response::new(a_zone()))
    }

    async fn set(
        &self,
        request: Request<zone::SetRequest>,
    ) -> Result<Response<cluster::Zone>, Status> {
        let request = request.into_inner();
        heard(
            &self.heard,
            format!(
                "zone.set {} {} {:?} ttl={}",
                request.name, request.kind, request.values, request.ttl
            ),
        );
        Ok(Response::new(a_zone()))
    }
}

#[tonic::async_trait]
impl issuer::issuer_server::Issuer for Fake {
    async fn get(
        &self,
        request: Request<issuer::GetRequest>,
    ) -> Result<Response<issuer::GetAnswer>, Status> {
        use cluster::issuer_seen::{Ca, Kind};
        Ok(Response::new(issuer::GetAnswer {
            issuer: Some(cluster::IssuerSeen {
                kind: Some(Kind::Ca(Ca {
                    name: request.into_inner().issuer,
                    certificate: "PEM".into(),
                    days: Some(30),
                })),
            }),
            default: false,
        }))
    }

    async fn list(
        &self,
        _: Request<issuer::ListRequest>,
    ) -> Result<Response<issuer::ListAnswer>, Status> {
        use cluster::issuer_seen::{Acme, Ca, Kind};
        Ok(Response::new(issuer::ListAnswer {
            issuers: vec![
                cluster::IssuerSeen {
                    kind: Some(Kind::Acme(Acme {
                        name: "letsencrypt".into(),
                        directory: "https://acme-v02.api.letsencrypt.org/directory".into(),
                        email: None,
                        account: None,
                        challenge: cluster::Challenge::Http01.into(),
                        ..Default::default()
                    })),
                },
                cluster::IssuerSeen {
                    kind: Some(Kind::Ca(Ca {
                        name: "inside".into(),
                        certificate: String::new(),
                        days: None,
                    })),
                },
            ],
            default: Some("letsencrypt".into()),
        }))
    }
}

#[tonic::async_trait]
impl certificate::certificate_server::Certificate for Fake {
    async fn ready(
        &self,
        _: Request<certificate::ReadyRequest>,
    ) -> Result<Response<cluster::Certificate>, Status> {
        Ok(Response::new(cluster::Certificate {
            id: "c-1".into(),
            hostnames: vec!["app.example.com".into()],
            source: Some(cluster::certificate::Source::Issuer(
                cluster::certificate::FromIssuer {
                    issuer: "letsencrypt".into(),
                },
            )),
            state: cluster::certificate::State::Failed.into(),
            why: Some("the name does not resolve".into()),
            expires: None,
            name: String::new(),
            labels: HashMap::new(),
            tags: Vec::new(),
            made: None,
        }))
    }
}

#[tonic::async_trait]
impl secret::secret_server::Secret for Fake {
    async fn set(
        &self,
        request: Request<secret::SetRequest>,
    ) -> Result<Response<model::SecretStore>, Status> {
        let request = request.into_inner();
        let name = request.secret.map(|secret| secret.name).unwrap_or_default();
        heard(
            &self.heard,
            format!(
                "secret.set {name}={}",
                String::from_utf8_lossy(&request.value)
            ),
        );
        Ok(Response::new(a_store(vec![name])))
    }

    async fn set_all(
        &self,
        request: Request<secret::SetAllRequest>,
    ) -> Result<Response<model::SecretStore>, Status> {
        let mut secrets: Vec<(String, String)> = request
            .into_inner()
            .secrets
            .into_iter()
            .map(|(name, value)| (name, String::from_utf8_lossy(&value).into_owned()))
            .collect();
        secrets.sort();
        heard(&self.heard, format!("secret.set_all {secrets:?}"));
        Ok(Response::new(a_store(
            secrets.into_iter().map(|(name, _)| name).collect(),
        )))
    }
}

#[tonic::async_trait]
impl gateway::gateway_server::Gateway for Fake {
    async fn authorize(
        &self,
        request: Request<gateway::AuthorizeRequest>,
    ) -> Result<Response<cluster::SshKey>, Status> {
        let request = request.into_inner();
        heard(
            &self.heard,
            format!("gateway.authorize {} {:?}", request.key, request.users),
        );
        if request.key.contains("AAAAnot") {
            return Err(virtax_program::failure(
                tonic::Code::InvalidArgument,
                "this is not a public key in OpenSSH's form",
                "virtax.cluster.NotAKey",
                &virtax_cluster_proto::NotAKey {},
            ));
        }
        Ok(Response::new(cluster::SshKey {
            id: "k-1".into(),
            key: request.key,
            fingerprint: "SHA256:abc".into(),
            users: request.users,
            name: String::new(),
            labels: HashMap::new(),
            tags: Vec::new(),
            made: None,
        }))
    }
}

#[tonic::async_trait]
impl guest_service::guest_service_server::GuestService for Fake {
    async fn list(
        &self,
        _: Request<guest_service::ListRequest>,
    ) -> Result<Response<guest_service::ListAnswer>, Status> {
        Ok(Response::new(guest_service::ListAnswer {
            guest_services: Vec::new(),
        }))
    }
}

struct Api {
    at: IpAddr,
    heard: Heard,
    home: PathBuf,
}

impl Api {
    fn heard(&self) -> Vec<String> {
        self.heard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

async fn serve() -> Api {
    let at = IpAddr::V4(Ipv4Addr::new(
        127,
        73,
        0,
        NEXT.fetch_add(1, Ordering::Relaxed),
    ));
    let listener = TcpListener::bind(SocketAddr::new(at, virtax_control_api::PORT))
        .await
        .expect("the fake API binds");
    let fake = Fake {
        me: at.to_string(),
        heard: Heard::default(),
    };
    let heard = fake.heard.clone();
    tokio::spawn(
        Server::builder()
            .add_service(clusters::cluster_server::ClusterServer::new(fake.clone()))
            .add_service(port::port_server::PortServer::new(fake.clone()))
            .add_service(host::host_server::HostServer::new(fake.clone()))
            .add_service(zone::zone_server::ZoneServer::new(fake.clone()))
            .add_service(issuer::issuer_server::IssuerServer::new(fake.clone()))
            .add_service(certificate::certificate_server::CertificateServer::new(
                fake.clone(),
            ))
            .add_service(secret::secret_server::SecretServer::new(fake.clone()))
            .add_service(gateway::gateway_server::GatewayServer::new(fake.clone()))
            .add_service(guest_service::guest_service_server::GuestServiceServer::new(fake))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );
    let home = std::env::temp_dir().join(format!("vx-public-{}-{at}", std::process::id()));
    std::fs::create_dir_all(&home).expect("a home");
    Api { at, heard, home }
}

async fn vx_at(api: Option<&Api>, home: &PathBuf, words: &[&str], input: &[u8]) -> Output {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_vx"));
    command
        .args(words)
        .env("HOME", home)
        .env("LOCALAPPDATA", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env_remove("NO_COLOR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match api {
        Some(api) => command
            .env("VIRTAX_API", api.at.to_string())
            .env("VIRTAX_API_KEY", "vxk_test"),
        None => command
            .env_remove("VIRTAX_API")
            .env_remove("VIRTAX_API_KEY"),
    };
    let mut child = command.spawn().expect("vx runs");
    let mut stdin = child.stdin.take().expect("stdin");
    stdin.write_all(input).await.expect("stdin takes the input");
    drop(stdin);
    child.wait_with_output().await.expect("vx ends")
}

async fn vx(api: &Api, words: &[&str]) -> Output {
    vx_at(Some(api), &api.home, words, b"").await
}

async fn alone(words: &[&str]) -> Output {
    let home = std::env::temp_dir().join(format!("vx-public-alone-{}", std::process::id()));
    vx_at(None, &home, words, b"").await
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[tokio::test]
async fn every_group_shows_its_commands() {
    for (group, line) in [
        (
            "port",
            "Take a public port from a range, for what the outside sends to a machine",
        ),
        (
            "range",
            "Show a range of outside addresses, and which node holds each",
        ),
        ("gateway", "Let one more key sign in at an SSH gateway"),
        (
            "host",
            "Start each new connection to the machine with the PROXY protocol's header, or stop",
        ),
        (
            "zone",
            "Set a record of a zone, in place of any of the same name and kind",
        ),
        (
            "certificate",
            "Add a certificate made elsewhere, from a secret that holds it and one that holds its key",
        ),
        ("issuer", "List the issuers of certificates"),
        (
            "secret",
            "Make a store hold exactly these secrets; any other secret in it goes",
        ),
        ("host-service", "List the host services every worker runs"),
        (
            "guest-service",
            "List the guest services a machine can be given",
        ),
    ] {
        let out = alone(&[group, "--help"]).await;
        assert_eq!(out.status.code(), Some(0), "{group}");
        assert!(
            text(&out.stdout).contains(line),
            "{group}: {}",
            text(&out.stdout)
        );
    }
    let out = alone(&["host", "proxy-protocol", "--help"]).await;
    assert!(text(&out.stdout).contains("<ON>"));
    let out = alone(&["secret", "store", "create", "--help"]).await;
    assert!(text(&out.stdout).contains("--env-file"));
}

#[tokio::test]
async fn what_the_spec_refuses_is_refused_before_anything_is_called() {
    for (words, reason) in [
        (
            vec!["zone", "set", "z-1", "www.example.com", "a"],
            "give at least one value",
        ),
        (
            vec!["host", "certify", "h-1"],
            "give exactly one of --certificate and --issuer",
        ),
        (
            vec![
                "host",
                "certify",
                "h-1",
                "--certificate",
                "c-1",
                "--issuer",
                "le",
            ],
            "give exactly one of --certificate and --issuer",
        ),
        (
            vec![
                "host",
                "create",
                "a.example.com",
                "--to",
                "m-1:80",
                "--certificate",
                "c",
                "--issuer",
                "le",
            ],
            "give --certificate or --issuer, not both",
        ),
        (
            vec!["certificate", "issue", "letsencrypt"],
            "give at least one name in DNS",
        ),
        (
            vec![
                "secret",
                "set-all",
                "s-1",
                "--secret",
                "a=-",
                "--env-file",
                "-",
            ],
            "standard input can be read only once; give - for one secret or the env file, not more",
        ),
    ] {
        let out = alone(&words).await;
        assert_eq!(out.status.code(), Some(2), "{words:?}");
        assert_eq!(text(&out.stderr), format!("error: {reason}\n"), "{words:?}");
        assert!(out.stdout.is_empty());
    }
    let out = alone(&["port", "allocate", "edge", "sctp"]).await;
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).starts_with("error: "));
}

#[tokio::test]
async fn a_private_key_is_refused_and_nothing_of_it_is_sent() {
    let api = serve().await;
    let file = api.home.join("id_ed25519");
    std::fs::write(
        &file,
        "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAA\n-----END OPENSSH PRIVATE KEY-----\n",
    )
    .expect("a key file");
    let file = file.to_string_lossy().into_owned();
    let out = vx(&api, &["gateway", "authorize", "g-1", &file]).await;
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        text(&out.stderr),
        format!("error: the file holds a private key; nothing of it is sent\n  file: {file}\n")
    );
    let out = vx(&api, &["gateway", "create", "edge", "--key", &file]).await;
    assert_eq!(out.status.code(), Some(2));
    assert!(api.heard().is_empty());
}

#[tokio::test]
async fn a_public_key_is_sent_as_its_line() {
    let api = serve().await;
    let file = api.home.join("id_ed25519.pub");
    std::fs::write(&file, "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl me@here\n")
        .expect("a key file");
    let out = vx(
        &api,
        &[
            "gateway",
            "authorize",
            "g-1",
            &file.to_string_lossy(),
            "--user",
            "root",
        ],
    )
    .await;
    assert_eq!(text(&out.stderr), "");
    assert_eq!(text(&out.stdout), "Authorized the key k-1 (SHA256:abc).\n");
    assert_eq!(
        api.heard(),
        vec![
            "gateway.authorize ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl me@here [\"root\"]"
                .to_owned()
        ]
    );
}

#[tokio::test]
async fn a_port_is_shown_as_an_item_and_listed_as_a_table() {
    let api = serve().await;
    let out = vx(&api, &["port", "get", "p-1"]).await;
    assert_eq!(text(&out.stderr), "");
    assert_eq!(
        text(&out.stdout),
        "     ID: p-1\n   Name: web\nAddress: 203.0.113.7:8443/tcp\n  Range: edge\n     To: m-7f3a:eth0:443\n   From: everyone\n Labels: team=edge\n   Tags: blue\n\n"
    );
    let out = vx(&api, &["port", "list", "--range", "edge", "--tag", "blue"]).await;
    assert_eq!(
        text(&out.stdout),
        "ID   NAME  ADDRESS               TO               FROM\np-1  web   203.0.113.7:8443/tcp  m-7f3a:eth0:443  everyone\n"
    );
    let out = vx(&api, &["--json", "port", "list"]).await;
    let answer: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(answer["ports"][0]["id"], "p-1");
    assert_eq!(answer["ports"][0]["port"], 8443);
    assert_eq!(answer["ports"][0]["to"]["net"], "eth0");
    let out = vx(&api, &["port", "route", "p-1"]).await;
    assert_eq!(text(&out.stdout), "The port p-1 drops what arrives.\n");
    assert_eq!(
        api.heard(),
        vec![
            "port.get p-1".to_owned(),
            "port.list range=Some(\"edge\") tags=Some([\"blue\"])".to_owned(),
            "port.list range=None tags=Some([])".to_owned(),
        ]
    );
}

#[tokio::test]
async fn routes_and_allows_take_to_and_from_as_flags_and_no_longer_as_arguments() {
    let api = serve().await;
    for words in [
        vec!["host", "create", "app.example.com", "--to", "m-1:80"],
        vec!["host", "route", "h-1", "--to", "m-1:80"],
        vec!["host", "route", "h-1"],
        vec![
            "host",
            "allow",
            "h-1",
            "--from",
            "192.0.2.0/24",
            "--from",
            "198.51.100.7",
        ],
        vec!["port", "allow", "p-1", "--from", "192.0.2.0/24"],
    ] {
        let out = vx(&api, &words).await;
        assert_eq!(
            out.status.code(),
            Some(0),
            "{words:?}: {}",
            text(&out.stderr)
        );
    }
    let heard = api.heard();
    for said in [
        "host.create to=m-1:80",
        "host.point h-1 to=Some(\"m-1:80\")",
        "host.point h-1 to=None",
        "host.allow h-1 from=[\"192.0.2.0/24\", \"198.51.100.7\"]",
        "port.allow p-1 from=[\"192.0.2.0/24\"]",
    ] {
        assert!(
            heard.iter().any(|one| one == said),
            "{said} not in {heard:?}"
        );
    }
    for words in [
        vec!["host", "create", "app.example.com", "m-1:80"],
        vec!["host", "route", "h-1", "m-1:80"],
        vec!["host", "allow", "h-1", "192.0.2.0/24"],
        vec!["port", "allow", "p-1", "192.0.2.0/24"],
    ] {
        let out = alone(&words).await;
        assert_eq!(
            out.status.code(),
            Some(2),
            "{words:?}: {}",
            text(&out.stderr)
        );
        assert!(
            text(&out.stderr).contains("unexpected argument"),
            "{words:?}: {}",
            text(&out.stderr)
        );
    }
}

#[tokio::test]
async fn a_host_is_waited_for_and_its_failures_keep_their_fields() {
    let api = serve().await;
    let out = vx(&api, &["host", "wait", "h-1"]).await;
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(text(&out.stderr), "│ Waiting for the host h-1…\n");
    assert_eq!(text(&out.stdout), "The host app.example.com is ready.\n");
    let out = vx(&api, &["host", "get", "h-9"]).await;
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(text(&out.stderr), "error: no such host\n  host: h-9\n");
    let out = vx(
        &api,
        &[
            "host",
            "create",
            "app.example.com",
            "--to",
            "m-7f3a:8080",
            "--mode",
            "tls",
            "--proxy-protocol",
            "--issuer",
            "le",
        ],
    )
    .await;
    assert_eq!(out.status.code(), Some(0));
    assert!(text(&out.stdout).contains("PROXY protocol: no\n"));
    assert!(text(&out.stdout).contains("           DNS: in the zone z-1\n"));
    assert_eq!(
        api.heard(),
        vec![
            "host.create app.example.com mode=Some(1) proxy=Some(true) choice=Some(CertificateChoice { choice: Some(Issuer(\"le\")) })"
                .to_owned(),
            "host.create to=m-7f3a:8080".to_owned()
        ]
    );
}

#[tokio::test]
async fn a_zone_is_its_item_then_its_records() {
    let api = serve().await;
    let out = vx(&api, &["zone", "get", "z-1"]).await;
    assert_eq!(
        text(&out.stdout),
        "          ID: z-1\n      Domain: example.com\nName servers: ns1.example.net\n              ns2.example.net\n   Delegated: yes\n\nNAME             KIND  VALUES       TTL  BY\nwww.example.com  a     203.0.113.9  5m   caller\n"
    );
    let out = vx(
        &api,
        &["zone", "set", "z-1", "www.example.com", "txt", "one", "two"],
    )
    .await;
    assert_eq!(text(&out.stdout), "The zone example.com has 1 records.\n");
    assert_eq!(
        api.heard(),
        vec!["zone.set www.example.com 3 [\"one\", \"two\"] ttl=300".to_owned()]
    );
}

#[tokio::test]
async fn the_default_issuer_says_yes() {
    let api = serve().await;
    let out = vx(&api, &["issuer", "list"]).await;
    assert_eq!(
        text(&out.stdout),
        "NAME         KIND  DEFAULT  FROM\nletsencrypt  acme  yes      https://acme-v02.api.letsencrypt.org/directory\ninside       ca             its own certificate\n"
    );
}

#[tokio::test]
async fn an_issuer_in_json_stands_beside_whether_it_is_the_default() {
    let api = serve().await;
    let out = vx(&api, &["--json", "issuer", "get", "inside"]).await;
    let answer: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(
        answer,
        serde_json::json!({"kind": "ca", "name": "inside", "certificate": "PEM", "days": 30, "default": false})
    );
}

#[tokio::test]
async fn a_certificate_that_failed_is_a_conflict() {
    let api = serve().await;
    let out = vx(&api, &["certificate", "wait", "c-1"]).await;
    assert_eq!(out.status.code(), Some(4));
    assert!(out.stdout.is_empty());
    assert_eq!(
        text(&out.stderr),
        "│ Waiting for the certificate c-1…\nerror: the certificate was not issued\n  certificate: c-1\n  state: failed\n  why: the name does not resolve\n"
    );
}

#[tokio::test]
async fn a_secret_is_read_from_standard_input_or_files() {
    let api = serve().await;
    let out = vx_at(
        Some(&api),
        &api.home,
        &["secret", "set", "s-1/token"],
        b"hunter2\n",
    )
    .await;
    assert_eq!(text(&out.stderr), "");
    assert_eq!(text(&out.stdout), "The store s-1 holds token.\n");
    let env = api.home.join("secrets.env");
    std::fs::write(&env, "# kept\n\nA=1\nB=x=y\n").expect("an env file");
    let value = api.home.join("c");
    std::fs::write(&value, "three").expect("a value file");
    let words = [
        "secret".to_owned(),
        "set-all".to_owned(),
        "s-1".to_owned(),
        "--env-file".to_owned(),
        env.to_string_lossy().into_owned(),
        "--secret".to_owned(),
        format!("C={}", value.to_string_lossy()),
        "--secret".to_owned(),
        "D=-".to_owned(),
    ];
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let out = vx_at(Some(&api), &api.home, &words, b"four").await;
    assert_eq!(text(&out.stderr), "");
    assert_eq!(text(&out.stdout), "The store s-1 holds A, B, C, D.\n");
    let twice = format!("A={}", value.to_string_lossy());
    let out = vx(
        &api,
        &[
            "secret",
            "set-all",
            "s-1",
            "--env-file",
            &env.to_string_lossy(),
            "--secret",
            &twice,
        ],
    )
    .await;
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        text(&out.stderr),
        "error: a secret is given twice\n  secret: A\n"
    );
    assert_eq!(
        api.heard(),
        vec![
            "secret.set token=hunter2\n".to_owned(),
            "secret.set_all [(\"A\", \"1\"), (\"B\", \"x=y\"), (\"C\", \"three\"), (\"D\", \"four\")]"
                .to_owned(),
        ]
    );
}

#[tokio::test]
async fn a_set_all_with_no_secret_is_refused_before_anything_is_called() {
    let api = serve().await;
    let comments = api.home.join("comments.env");
    std::fs::write(&comments, "# none\n\n# here either\n").expect("an env file");
    let comments = comments.to_string_lossy().into_owned();
    for words in [
        vec!["secret", "set-all", "s-1"],
        vec!["secret", "set-all", "s-1", "--env-file", &comments],
    ] {
        let out = vx(&api, &words).await;
        assert_eq!(out.status.code(), Some(2), "{words:?}");
        assert_eq!(text(&out.stdout), "", "{words:?}");
        assert_eq!(
            text(&out.stderr),
            "error: give at least one secret\n",
            "{words:?}"
        );
    }
    assert!(api.heard().is_empty(), "{:?}", api.heard());
}

#[tokio::test]
async fn a_secret_whose_value_is_empty_is_sent_as_a_secret() {
    let api = serve().await;
    let env = api.home.join("empty.env");
    std::fs::write(&env, "TOKEN=\n").expect("an env file");
    let empty = api.home.join("empty");
    std::fs::write(&empty, "").expect("an empty file");
    let env = env.to_string_lossy().into_owned();
    let empty = format!("EMPTY={}", empty.to_string_lossy());
    let out = vx(
        &api,
        &[
            "secret",
            "set-all",
            "s-1",
            "--env-file",
            &env,
            "--secret",
            &empty,
        ],
    )
    .await;
    assert_eq!(text(&out.stderr), "");
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        api.heard(),
        vec!["secret.set_all [(\"EMPTY\", \"\"), (\"TOKEN\", \"\")]".to_owned()]
    );
}

#[tokio::test]
async fn a_number_that_is_not_a_port_is_an_invalid_failure_with_what_was_asked() {
    let api = serve().await;
    let out = vx(&api, &["port", "allocate", "edge", "tcp", "--port", "8080"]).await;
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(text(&out.stdout), "");
    assert_eq!(
        text(&out.stderr),
        "error: this is not a port, or not a span of ports\n  port: 70000\n"
    );
    let out = vx(
        &api,
        &[
            "port",
            "allocate",
            "edge",
            "tcp",
            "--port",
            "65000-65535",
            "--json",
        ],
    )
    .await;
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&out.stderr).expect("JSON"),
        serde_json::json!({
            "failure": "invalid",
            "reason": "this is not a port, or not a span of ports",
            "ports": { "from": 65000, "to": 65536 },
        })
    );
}

#[tokio::test]
async fn a_key_that_is_not_one_and_rules_not_agreed_are_printed_as_their_classes() {
    let api = serve().await;
    let file = api.home.join("bad.pub");
    std::fs::write(&file, "ssh-ed25519 AAAAnotakeyx\n").expect("a key file");
    let file = file.to_string_lossy().into_owned();
    let out = vx(&api, &["gateway", "authorize", "g-1", &file]).await;
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        text(&out.stderr),
        "error: this is not a public key in OpenSSH's form\n"
    );
    let out = vx(&api, &["gateway", "authorize", "g-1", &file, "--json"]).await;
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&out.stderr).expect("JSON"),
        serde_json::json!({
            "failure": "invalid",
            "reason": "this is not a public key in OpenSSH's form",
        })
    );
    let out = vx(&api, &["host", "create", "rules.example.com"]).await;
    assert_eq!(out.status.code(), Some(7));
    assert_eq!(
        text(&out.stderr),
        "error: the cluster's nodes do not all run a build that can do this yet\n  agreed: 1\n  needs: 2\n  waitsFor: worker-1\n"
    );
    let out = vx(&api, &["host", "create", "rules.example.com", "--json"]).await;
    assert_eq!(out.status.code(), Some(7));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&out.stderr).expect("JSON"),
        serde_json::json!({
            "failure": "unavailable",
            "reason": "the cluster's nodes do not all run a build that can do this yet",
            "needs": 2,
            "agreed": 1,
            "waitsFor": ["worker-1"],
        })
    );
}

#[tokio::test]
async fn an_empty_list_says_so() {
    let api = serve().await;
    let out = vx(&api, &["guest-service", "list"]).await;
    assert_eq!(text(&out.stdout), "No guest services.\n");
}
