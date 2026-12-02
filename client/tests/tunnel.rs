use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::codegen::BoxStream;
use tonic::transport::Server;
use tonic::{Request, Response, Status};
use virtax_client::api::cluster::cluster_server::{Cluster, ClusterServer};
use virtax_client::api::cluster::{LeadershipAnswer, LeadershipRequest, NodesAnswer, NodesRequest};
use virtax_client::reach_addresses;
use virtax_cluster::proto::Control;

/// A control node reached through a tunnel: it says it leads, at an address of its own that cannot be reached from here.
struct Behind;

#[tonic::async_trait]
impl Cluster for Behind {
    async fn nodes(&self, _: Request<NodesRequest>) -> Result<Response<NodesAnswer>, Status> {
        Ok(Response::new(NodesAnswer {
            controls: Vec::new(),
            members: Vec::new(),
            leader: Some("ctl-0".to_owned()),
        }))
    }

    async fn leadership(
        &self,
        _: Request<LeadershipRequest>,
    ) -> Result<Response<BoxStream<LeadershipAnswer>>, Status> {
        let leader = LeadershipAnswer {
            leader: Some(Control {
                name: "ctl-0".to_owned(),
                at: "192.0.2.1".to_owned(),
                ..Default::default()
            }),
        };
        let told = tokio_stream::iter(vec![Ok(leader)]);
        Ok(Response::new(Box::pin(tokio_stream::StreamExt::chain(
            told,
            tokio_stream::pending(),
        ))))
    }
}

#[tokio::test]
async fn a_leader_whose_own_address_cannot_be_reached_is_not_followed() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("a port");
    let at: SocketAddr = listener.local_addr().expect("its address");
    tokio::spawn(
        Server::builder()
            .add_service(ClusterServer::new(Behind))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );
    let mut services = reach_addresses(vec![at], None);
    services
        .cluster
        .nodes(NodesRequest {})
        .await
        .expect("the first call goes through the node");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let answered = tokio::time::timeout(
        Duration::from_secs(3),
        services.cluster.nodes(NodesRequest {}),
    )
    .await
    .expect("a call after the leader was told of is still answered, through the node")
    .expect("an answer");
    assert_eq!(answered.into_inner().leader.as_deref(), Some("ctl-0"));
}
