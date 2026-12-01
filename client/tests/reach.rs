use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::{TcpListenerStream, WatchStream};
use tonic::codegen::BoxStream;
use tonic::transport::Server;
use tonic::{Code, Request, Response, Status};
use virtax_client::api::cluster::cluster_server::{Cluster, ClusterServer};
use virtax_client::api::cluster::{LeadershipAnswer, LeadershipRequest, NodesAnswer, NodesRequest};
use virtax_client::{ApiName, Proof, Services, Unreachable, reach, reach_addresses};
use virtax_cluster::proto::Control;

type Heard = Arc<Mutex<Vec<Option<String>>>>;

struct Fake {
    me: Control,
    leader: watch::Receiver<Option<Control>>,
    heard: Heard,
}

#[tonic::async_trait]
impl Cluster for Fake {
    async fn nodes(&self, request: Request<NodesRequest>) -> Result<Response<NodesAnswer>, Status> {
        let proof = request
            .metadata()
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        self.heard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(proof);
        Ok(Response::new(NodesAnswer {
            controls: vec![self.me.clone()],
            members: Vec::new(),
            leader: None,
        }))
    }

    async fn leadership(
        &self,
        _: Request<LeadershipRequest>,
    ) -> Result<Response<BoxStream<LeadershipAnswer>>, Status> {
        let leaders = WatchStream::new(self.leader.clone()).filter_map(|leader| {
            leader.map(|leader| {
                Ok(LeadershipAnswer {
                    leader: Some(leader),
                })
            })
        });
        Ok(Response::new(Box::pin(leaders)))
    }
}

struct Fakes {
    nodes: Vec<Control>,
    leader: watch::Sender<Option<Control>>,
    heard: Heard,
}

fn control(name: &str, at: &str) -> Control {
    Control {
        name: name.to_owned(),
        at: at.to_owned(),
    }
}

fn address(at: &str) -> SocketAddr {
    SocketAddr::new(at.parse().expect("an IP address"), virtax_client::api::PORT)
}

async fn start(nodes: &[Control]) -> Fakes {
    let (leader, _) = watch::channel(None);
    let heard = Heard::default();
    for me in nodes {
        let listener = TcpListener::bind(address(&me.at))
            .await
            .expect("a loopback address to listen on");
        let fake = Fake {
            me: me.clone(),
            leader: leader.subscribe(),
            heard: Arc::clone(&heard),
        };
        tokio::spawn(
            Server::builder()
                .add_service(ClusterServer::new(fake))
                .serve_with_incoming(TcpListenerStream::new(listener)),
        );
    }
    Fakes {
        nodes: nodes.to_vec(),
        leader,
        heard,
    }
}

fn three(net: &str) -> Vec<Control> {
    ["one", "two", "three"]
        .iter()
        .zip(1..)
        .map(|(name, host)| control(name, &format!("{net}.{host}")))
        .collect()
}

fn known(nodes: &[Control]) -> Vec<SocketAddr> {
    nodes.iter().map(|node| address(&node.at)).collect()
}

async fn answering(services: &mut Services) -> Result<String, Status> {
    let answer = services.cluster.nodes(NodesRequest {}).await?.into_inner();
    Ok(answer
        .controls
        .into_iter()
        .next()
        .map(|control| control.name)
        .unwrap_or_default())
}

async fn eventually(mut done: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("it to happen within ten seconds");
}

#[tokio::test]
async fn every_call_carries_the_proof_as_a_bearer() {
    let cluster = start(&[control("one", "127.77.1.1")]).await;
    let api: ApiName = "127.77.1.1".parse().expect("an API name");
    let proof: Proof = "s3cret".parse().expect("a proof");
    let mut services = reach(&api, Some(proof)).await.expect("the API to be found");

    assert_eq!(answering(&mut services).await.expect("an answer"), "one");
    assert_eq!(answering(&mut services).await.expect("an answer"), "one");

    let heard = cluster.heard.lock().expect("the heard proofs").clone();
    assert_eq!(heard, vec![Some("Bearer s3cret".to_owned()); 2]);
}

#[tokio::test]
async fn without_a_proof_calls_carry_nothing() {
    let cluster = start(&[control("one", "127.77.2.1")]).await;
    let api: ApiName = "127.77.2.1".parse().expect("an API name");
    let mut services = reach(&api, None).await.expect("the API to be found");

    assert_eq!(answering(&mut services).await.expect("an answer"), "one");

    let heard = cluster.heard.lock().expect("the heard proofs").clone();
    assert_eq!(heard, vec![None]);
}

#[tokio::test]
async fn calls_go_to_the_leader_once_one_is_known() {
    let cluster = start(&three("127.77.3")).await;
    let mut services = reach_addresses(known(&cluster.nodes), None);
    cluster.leader.send_replace(Some(cluster.nodes[1].clone()));

    eventually(|| services.leading().as_ref() == Some(&cluster.nodes[1])).await;

    for _ in 0..6 {
        assert_eq!(answering(&mut services).await.expect("an answer"), "two");
    }
}

#[tokio::test]
async fn a_new_leader_moves_the_calls_to_it() {
    let cluster = start(&three("127.77.4")).await;
    let mut services = reach_addresses(known(&cluster.nodes), None);
    cluster.leader.send_replace(Some(cluster.nodes[0].clone()));
    eventually(|| services.leading().as_ref() == Some(&cluster.nodes[0])).await;
    assert_eq!(answering(&mut services).await.expect("an answer"), "one");

    cluster.leader.send_replace(Some(cluster.nodes[2].clone()));
    eventually(|| services.leading().as_ref() == Some(&cluster.nodes[2])).await;

    for _ in 0..6 {
        assert_eq!(answering(&mut services).await.expect("an answer"), "three");
    }
}

#[tokio::test]
async fn without_a_leader_calls_reach_a_node_that_answers() {
    let cluster = start(&three("127.77.5")).await;
    let mut known = known(&cluster.nodes);
    known.insert(0, address("127.77.5.9"));
    let mut services = reach_addresses(known, None);

    let answered = answering(&mut services).await.expect("an answer");

    assert!(["one", "two", "three"].contains(&answered.as_str()));
    assert_eq!(services.leading(), None);
}

#[tokio::test]
async fn when_no_node_answers_calls_are_unavailable() {
    let mut services = reach_addresses(vec![address("127.77.6.1"), address("127.77.6.2")], None);

    let status = answering(&mut services).await.expect_err("no answer");

    assert_eq!(status.code(), Code::Unavailable);
}

#[tokio::test]
async fn a_name_without_addresses_is_unreachable() {
    let api: ApiName = "nowhere.invalid".parse().expect("an API name");

    let reached = reach(&api, None).await;

    assert!(matches!(
        reached,
        Err(Unreachable::Lookup { .. } | Unreachable::NoAddresses { .. })
    ));
}

#[test]
fn an_api_name_has_no_port() {
    assert!("api.virtax.example.com".parse::<ApiName>().is_ok());
    assert!("10.0.0.1".parse::<ApiName>().is_ok());
    assert!("api.virtax.example.com:7400".parse::<ApiName>().is_err());
    assert!("".parse::<ApiName>().is_err());
}

#[test]
fn a_proof_is_never_printed() {
    let proof: Proof = "s3cret".parse().expect("a proof");

    assert!(!format!("{proof:?}").contains("s3cret"));
    assert!("two words".parse::<Proof>().is_err());
}
