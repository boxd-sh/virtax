use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::SystemTime;

use sha2::{Digest, Sha256};
use tonic::codegen::http;
use tower::{Layer, Service};
use virtax_cluster::proto::State;
use virtax_control_api::access::Unproven;

use crate::api::Api;
use crate::failure;

const OPEN: [&str; 6] = [
    "/virtax.control.cluster.Cluster/Leadership",
    "/virtax.control.access.Access/Provider",
    "/virtax.control.access.Access/Begin",
    "/virtax.control.access.Access/Finish",
    "/virtax.control.access.Access/Pair",
    "/virtax.control.access.Access/Paired",
];

pub const OPERATOR: &str = "operator";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum With {
    Session(Vec<u8>),
    Key(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub person: String,
    pub with: With,
}

pub fn hash(proof: &str) -> Vec<u8> {
    Sha256::digest(proof.as_bytes()).to_vec()
}

fn later(time: Option<&prost_types::Timestamp>, now: SystemTime) -> bool {
    time.is_none_or(|time| SystemTime::try_from(*time).is_ok_and(|time| time > now))
}

pub fn caller(state: &State, proof: Option<&str>) -> Option<Caller> {
    let now = SystemTime::now();
    let proof = proof?;
    let hashed = hash(proof);
    if let Some(session) = state
        .sessions
        .iter()
        .find(|session| session.hash == hashed && later(session.until.as_ref(), now))
    {
        return Some(Caller {
            person: session
                .person
                .as_ref()
                .map(|person| person.id.clone())
                .unwrap_or_default(),
            with: With::Session(hashed),
        });
    }
    state
        .keys
        .iter()
        .filter(|kept| kept.hash == hashed)
        .filter_map(|kept| kept.key.as_ref())
        .find(|key| later(key.expires.as_ref(), now))
        .map(|key| Caller {
            person: key.of.clone(),
            with: With::Key(key.id.clone()),
        })
}

pub fn unproven() -> tonic::Status {
    failure::failure(
        tonic::Code::PermissionDenied,
        "the call does not prove who is calling",
        "virtax.control.access.Unproven",
        &Unproven {},
    )
}

pub fn of<T>(request: &tonic::Request<T>) -> Result<Caller, tonic::Status> {
    request
        .extensions()
        .get::<Caller>()
        .cloned()
        .ok_or_else(unproven)
}

type StateOf = std::sync::Arc<dyn Fn() -> std::sync::Arc<State> + Send + Sync>;

#[derive(Clone)]
pub struct Gate {
    state: StateOf,
}

impl Gate {
    pub fn new(api: Api) -> Self {
        Self {
            state: std::sync::Arc::new(move || api.state()),
        }
    }
}

impl<S> Layer<S> for Gate {
    type Service = Gated<S>;

    fn layer(&self, inner: S) -> Gated<S> {
        Gated {
            inner,
            gate: self.clone(),
        }
    }
}

#[derive(Clone)]
pub struct Gated<S> {
    inner: S,
    gate: Gate,
}

impl<S: tonic::server::NamedService> tonic::server::NamedService for Gated<S> {
    const NAME: &'static str = S::NAME;
}

type Answer<R, E> = Pin<Box<dyn Future<Output = Result<R, E>> + Send>>;

impl<S, B, ResBody> Service<http::Request<B>> for Gated<S>
where
    S: Service<http::Request<B>, Response = http::Response<ResBody>> + Clone + Send + 'static,
    S::Future: Send + 'static,
    B: Send + 'static,
    ResBody: From<tonic::body::Body> + Send + 'static,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = Answer<S::Response, S::Error>;

    fn poll_ready(&mut self, context: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(context)
    }

    fn call(&mut self, mut request: http::Request<B>) -> Self::Future {
        let open = OPEN.contains(&request.uri().path());
        let proof = request
            .headers()
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .filter(|proof| !proof.is_empty())
            .map(str::to_owned);
        let found = caller(&(self.gate.state)(), proof.as_deref());
        match found {
            Some(caller) => {
                request.extensions_mut().insert(caller);
                request
                    .extensions_mut()
                    .insert(virtax_program::telemetry::grpc::TrustedTrace);
            }
            None if open => {}
            None => {
                virtax_program::telemetry::grpc::record_server_metrics(
                    virtax_program::telemetry::grpc::Rpc::recognise(
                        virtax_control_api::METHODS,
                        request.uri().path(),
                    ),
                    tonic::Code::PermissionDenied as i32,
                    0.0,
                );
                let refused = unproven().into_http().map(ResBody::from);
                return Box::pin(async move { Ok(refused) });
            }
        }
        let mut inner = self.inner.clone();
        std::mem::swap(&mut inner, &mut self.inner);
        Box::pin(inner.call(request))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use virtax_cluster::proto::KeptSession;

    use super::*;

    fn gate() -> Gate {
        Gate {
            state: Arc::new(|| {
                Arc::new(State {
                    sessions: vec![KeptSession {
                        hash: hash("signed-in"),
                        ..Default::default()
                    }],
                    ..Default::default()
                })
            }),
        }
    }

    async fn trusted(path: &str, proof: Option<&str>) -> Option<bool> {
        let seen = Arc::new(Mutex::new(None));
        let saw = Arc::clone(&seen);
        let inner = tower::service_fn(move |request: http::Request<tonic::body::Body>| {
            *saw.lock().unwrap() = Some(
                request
                    .extensions()
                    .get::<virtax_program::telemetry::grpc::TrustedTrace>()
                    .is_some(),
            );
            async {
                Ok::<_, std::convert::Infallible>(http::Response::new(tonic::body::Body::empty()))
            }
        });
        let mut request = http::Request::builder().uri(path).header(
            "traceparent",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
        );
        if let Some(proof) = proof {
            request = request.header("authorization", format!("Bearer {proof}"));
        }
        let request = request.body(tonic::body::Body::empty()).unwrap();
        let _ = gate().layer(inner).call(request).await;
        *seen.lock().unwrap()
    }

    #[tokio::test]
    async fn only_an_authenticated_call_has_its_trace_context_trusted() {
        const DISK: &str = "/virtax.control.disk.Disk/List";
        const OPEN: &str = "/virtax.control.access.Access/Begin";
        assert_eq!(trusted(DISK, Some("signed-in")).await, Some(true));
        assert_eq!(trusted(DISK, None).await, None, "refused before the API");
        assert_eq!(
            trusted(DISK, Some("forged")).await,
            None,
            "refused before the API"
        );
        assert_eq!(trusted(OPEN, None).await, Some(false));
        assert_eq!(trusted(OPEN, Some("forged")).await, Some(false));
        assert_eq!(trusted(OPEN, Some("signed-in")).await, Some(true));
    }
}
