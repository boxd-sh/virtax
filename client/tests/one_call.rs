#![allow(clippy::unwrap_used, clippy::expect_used)]

//! A call made through the client to a node that leads costs one connection and its own round trip, and nothing is
//! decoded for it: choosing its bound reads a table made at build time, where decoding the control API's descriptors
//! cost every short-lived program (each `vx` call) milliseconds. Held by counts, not by a clock.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::net::TcpListener;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::codegen::BoxStream;
use tonic::transport::Server;
use tonic::{Request, Response, Status};
use virtax_client::Control;
use virtax_client::api::cluster::cluster_server::{Cluster, ClusterServer};
use virtax_client::api::cluster::{LeadershipAnswer, LeadershipRequest, NodesAnswer, NodesRequest};

#[derive(Default)]
struct Counted {
    connections: AtomicUsize,
    nodes: AtomicUsize,
    leadership: AtomicUsize,
}

/// The one control node, which leads, and counts what it is asked.
struct Leader {
    me: Control,
    counted: Arc<Counted>,
}

#[tonic::async_trait]
impl Cluster for Leader {
    async fn nodes(&self, _: Request<NodesRequest>) -> Result<Response<NodesAnswer>, Status> {
        self.counted.nodes.fetch_add(1, Ordering::SeqCst);
        Ok(Response::new(NodesAnswer {
            controls: vec![self.me.clone()],
            members: Vec::new(),
            leader: Some(self.me.name.clone()),
        }))
    }

    async fn leadership(
        &self,
        _: Request<LeadershipRequest>,
    ) -> Result<Response<BoxStream<LeadershipAnswer>>, Status> {
        self.counted.leadership.fetch_add(1, Ordering::SeqCst);
        let leader = LeadershipAnswer {
            leader: Some(self.me.clone()),
        };
        Ok(Response::new(Box::pin(
            tokio_stream::iter([Ok(leader)]).chain(tokio_stream::pending()),
        )))
    }
}

#[tokio::test]
async fn a_call_and_a_stream_to_a_node_that_leads_are_one_connection_and_decode_nothing() {
    let at = SocketAddr::new("127.78.10.1".parse().unwrap(), virtax_client::api::PORT);
    let listener = TcpListener::bind(at)
        .await
        .expect("a loopback address to listen on");
    let counted = Arc::new(Counted::default());
    let me = Control {
        name: "c-1".to_owned(),
        at: at.ip().to_string(),
        ..Default::default()
    };
    let accepted = Arc::clone(&counted);
    let incoming = TcpListenerStream::new(listener).map(move |connection| {
        accepted.connections.fetch_add(1, Ordering::SeqCst);
        connection
    });
    tokio::spawn(
        Server::builder()
            .add_service(ClusterServer::new(Leader {
                me,
                counted: Arc::clone(&counted),
            }))
            .serve_with_incoming(incoming),
    );

    let mut services = virtax_client::reach_addresses(vec![at], None);
    let answer = tokio::time::timeout(
        Duration::from_secs(10),
        services.cluster.nodes(NodesRequest {}),
    )
    .await
    .expect("the call is answered")
    .expect("an answer")
    .into_inner();
    assert_eq!(answer.controls.len(), 1);

    assert_eq!(
        counted.connections.load(Ordering::SeqCst),
        1,
        "one connection"
    );
    assert_eq!(
        counted.nodes.load(Ordering::SeqCst),
        1,
        "the call is made once"
    );
    assert!(
        counted.leadership.load(Ordering::SeqCst) <= 1,
        "the node's leadership is followed once, on the same connection"
    );
    assert_eq!(
        virtax_client::shape::decoded(),
        0,
        "nothing is decoded for a call"
    );

    // A call that answers many, whose bound is chosen by the same table.
    let mut followed = services
        .cluster
        .leadership(LeadershipRequest {})
        .await
        .expect("the stream is answered")
        .into_inner();
    let first = tokio::time::timeout(Duration::from_secs(10), followed.next())
        .await
        .expect("a first answer")
        .expect("one")
        .expect("a leader");
    assert_eq!(
        first.leader.map(|leader| leader.name).as_deref(),
        Some("c-1")
    );
    assert_eq!(
        counted.connections.load(Ordering::SeqCst),
        1,
        "still one connection"
    );
    assert_eq!(
        virtax_client::shape::decoded(),
        0,
        "nothing is decoded for a stream either"
    );
}
