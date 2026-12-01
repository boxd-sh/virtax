use std::fmt;
use std::future::poll_fn;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::sync::watch;
use tokio::task::AbortHandle;
use tonic::Status;
use tonic::body::Body;
use tonic::codegen::http::{Request, Response, Uri};
use tonic::codegen::{BoxFuture, Service, StdError};
use tonic::transport::{Channel, Endpoint};

use crate::Control;
use crate::api;
use crate::api::cluster::cluster_client::ClusterClient;
use crate::api::cluster::{LeadershipAnswer, LeadershipRequest};
use crate::proof::Carry;
use virtax_cluster::proto::Control;

const CONNECT_WITHIN: Duration = Duration::from_secs(5);
const FIRST_PAUSE: Duration = Duration::from_millis(250);
const LONGEST_PAUSE: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub struct Route {
    shared: Arc<Shared>,
    _followers: Arc<Followers>,
}

struct Shared {
    known: Vec<SocketAddr>,
    state: Mutex<State>,
    way: watch::Sender<Way>,
}

struct State {
    nodes: Vec<(SocketAddr, Node)>,
    leading: Option<Leading>,
}

enum Node {
    Trying,
    Silent,
    Answering(Channel),
}

struct Leading {
    leader: Control,
    channel: Channel,
}

#[derive(Clone)]
enum Way {
    Searching,
    Silent,
    Node(Channel),
    Leader(Channel),
}

struct Followers(Vec<AbortHandle>);

impl Route {
    pub(crate) fn follow(known: Vec<SocketAddr>, carry: &Carry) -> Self {
        let state = State {
            nodes: known.iter().map(|&at| (at, Node::Trying)).collect(),
            leading: None,
        };
        let (way, _) = watch::channel(state.way());
        let shared = Arc::new(Shared {
            known,
            state: Mutex::new(state),
            way,
        });
        let followers = shared
            .known
            .iter()
            .map(|&at| tokio::spawn(follow(Arc::clone(&shared), at, carry.clone())).abort_handle())
            .collect();
        Self {
            shared,
            _followers: Arc::new(Followers(followers)),
        }
    }

    pub(crate) fn known(&self) -> &[SocketAddr] {
        &self.shared.known
    }

    pub(crate) fn leading(&self) -> Option<Control> {
        self.shared
            .lock()
            .leading
            .as_ref()
            .map(|leading| leading.leader.clone())
    }
}

impl Service<Request<Body>> for Route {
    type Response = Response<Body>;
    type Error = StdError;
    type Future = BoxFuture<Self::Response, Self::Error>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, request: Request<Body>) -> Self::Future {
        let mut way = self.shared.way.subscribe();
        Box::pin(async move {
            let mut channel = way
                .wait_for(|way| !matches!(way, Way::Searching))
                .await?
                .channel()
                .ok_or_else(|| Status::unavailable("no control node of the API answers"))?;
            poll_fn(|cx| channel.poll_ready(cx)).await?;
            Ok(channel.call(request).await?)
        })
    }
}

impl fmt::Debug for Route {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Route")
            .field("known", &self.shared.known)
            .field("leading", &self.leading())
            .finish()
    }
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, change: impl FnOnce(&mut State)) {
        let mut state = self.lock();
        change(&mut state);
        self.way.send_replace(state.way());
    }
}

impl State {
    fn way(&self) -> Way {
        if let Some(leading) = &self.leading {
            return Way::Leader(leading.channel.clone());
        }
        if let Some(channel) = self.nodes.iter().find_map(|(_, node)| node.answering()) {
            return Way::Node(channel);
        }
        if self
            .nodes
            .iter()
            .all(|(_, node)| matches!(node, Node::Silent))
        {
            Way::Silent
        } else {
            Way::Searching
        }
    }

    fn node(&mut self, at: SocketAddr, now: Node) {
        if let Some((_, node)) = self.nodes.iter_mut().find(|(known, _)| *known == at) {
            *node = now;
        }
    }

    fn lead(&mut self, leader: Control, at: SocketAddr) {
        if self
            .leading
            .as_ref()
            .is_some_and(|leading| leading.leader == leader)
        {
            return;
        }
        let channel = self
            .nodes
            .iter()
            .find(|(known, _)| *known == at)
            .and_then(|(_, node)| node.answering())
            .unwrap_or_else(|| endpoint(at).connect_lazy());
        self.leading = Some(Leading { leader, channel });
    }
}

impl Node {
    fn answering(&self) -> Option<Channel> {
        match self {
            Self::Answering(channel) => Some(channel.clone()),
            Self::Trying | Self::Silent => None,
        }
    }
}

impl Way {
    fn channel(&self) -> Option<Channel> {
        match self {
            Self::Node(channel) | Self::Leader(channel) => Some(channel.clone()),
            Self::Searching | Self::Silent => None,
        }
    }
}

impl Drop for Followers {
    fn drop(&mut self) {
        self.0.iter().for_each(AbortHandle::abort);
    }
}

fn endpoint(at: SocketAddr) -> Endpoint {
    let uri = Uri::builder()
        .scheme("http")
        .authority(at.to_string())
        .path_and_query("/")
        .build()
        .expect("a socket address is an authority");
    Endpoint::from(uri)
}

async fn follow(shared: Arc<Shared>, at: SocketAddr, carry: Carry) {
    let endpoint = endpoint(at).connect_timeout(CONNECT_WITHIN);
    let mut pause = FIRST_PAUSE;
    loop {
        match endpoint.connect().await {
            Ok(channel) => {
                shared.change(|state| state.node(at, Node::Answering(channel.clone())));
                listen(&shared, channel, carry.clone(), &mut pause).await;
            }
            Err(error) => {
                tracing::debug!(%at, %error, "control node does not answer");
                shared.change(|state| state.node(at, Node::Silent));
            }
        }
        tokio::time::sleep(pause).await;
        pause = (pause * 2).min(LONGEST_PAUSE);
    }
}

async fn listen(shared: &Shared, channel: Channel, carry: Carry, pause: &mut Duration) {
    let mut cluster = ClusterClient::with_interceptor(channel, carry);
    let mut leaders = match cluster.leadership(LeadershipRequest {}).await {
        Ok(leaders) => leaders.into_inner(),
        Err(status) => {
            tracing::debug!(%status, "control node does not tell its leader");
            return;
        }
    };
    loop {
        match leaders.message().await {
            Ok(Some(LeadershipAnswer {
                leader: Some(leader),
            })) => {
                *pause = FIRST_PAUSE;
                lead(shared, leader).await;
            }
            Ok(Some(LeadershipAnswer { leader: None })) => {
                tracing::debug!("control node told of a leader without naming it");
            }
            Ok(None) => return,
            Err(status) => {
                tracing::debug!(%status, "control node stopped telling its leader");
                return;
            }
        }
    }
}

async fn lead(shared: &Shared, leader: Control) {
    match tokio::net::lookup_host((leader.at.as_str(), api::PORT))
        .await
        .map(|mut found| found.next())
    {
        Ok(Some(at)) => shared.change(|state| state.lead(leader, at)),
        Ok(None) => tracing::debug!(at = %leader.at, "the leader has no address"),
        Err(error) => tracing::debug!(at = %leader.at, %error, "the leader cannot be looked up"),
    }
}
