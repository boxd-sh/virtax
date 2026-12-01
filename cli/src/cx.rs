use virtax_client::{ApiName, Proof};

use crate::api;
use crate::failure::Failure;
use crate::out::Out;

pub type Control = virtax_client::Services;

pub struct Cx {
    pub out: Out,
    control: Option<Control>,
}

impl Cx {
    pub fn new(out: Out) -> Self {
        Self { out, control: None }
    }

    pub async fn control(&mut self) -> Result<&mut Control, Failure> {
        let control = match self.control.take() {
            Some(control) => control,
            None => {
                let name = api::api()?;
                let proof = api::proof(&name)?;
                reach(&name, Some(proof)).await?
            }
        };
        Ok(self.control.insert(control))
    }

    pub async fn unproven(&self, api: &ApiName) -> Result<Control, Failure> {
        reach(api, None).await
    }
}

async fn reach(api: &ApiName, proof: Option<Proof>) -> Result<Control, Failure> {
    virtax_client::reach(api, proof)
        .await
        .map_err(|unreachable| {
            Failure::unavailable(unreachable.to_string()).detail("api", api.as_str())
        })
}

#[cfg(test)]
mod tests {
    use tokio::net::TcpListener;
    use tokio_stream::wrappers::TcpListenerStream;
    use tonic::transport::Server;
    use tonic::{Request, Response, Status};
    use virtax_client::api::access::access_server::{Access, AccessServer};
    use virtax_client::api::access::{MeAnswer, MeRequest, me_answer};
    use virtax_cluster::proto::Person;

    use super::*;
    use crate::failure::Class;
    use crate::json;

    struct Fake;

    #[tonic::async_trait]
    impl Access for Fake {
        async fn me(&self, request: Request<MeRequest>) -> Result<Response<MeAnswer>, Status> {
            let bearer = request
                .metadata()
                .get("authorization")
                .and_then(|value| value.to_str().ok());
            match bearer {
                Some("Bearer k-1") => Ok(Response::new(MeAnswer {
                    person: Some(Person {
                        id: "p-1".into(),
                        email: "a@example.com".into(),
                        name: None,
                    }),
                    with: Some(me_answer::With::Key("k".into())),
                })),
                _ => Err(virtax_program::failure(
                    tonic::Code::PermissionDenied,
                    "the call does not prove who is calling",
                    "virtax.control.access.Unproven",
                    &virtax_client::api::access::Unproven {},
                )),
            }
        }
    }

    #[tokio::test]
    async fn the_proof_reaches_the_api_and_its_failures_come_back_whole() {
        let at = "127.74.0.1";
        let listener = TcpListener::bind((at, virtax_client::api::PORT))
            .await
            .expect("a loopback address");
        tokio::spawn(
            Server::builder()
                .add_service(AccessServer::new(Fake))
                .serve_with_incoming(TcpListenerStream::new(listener)),
        );
        let api: ApiName = at.parse().expect("an API name");

        let mut proven = reach(&api, Some("k-1".parse().expect("a proof")))
            .await
            .expect("the API");
        let me = proven
            .access
            .me(MeRequest {})
            .await
            .expect("an answer")
            .into_inner();
        assert_eq!(
            json::of(&me, "virtax.control.access.MeAnswer"),
            serde_json::json!({"person": {"id": "p-1", "email": "a@example.com"}, "key": "k"})
        );

        let mut unproven = reach(&api, None).await.expect("the API");
        let failure = Failure::from(
            unproven
                .access
                .me(MeRequest {})
                .await
                .expect_err("a failure"),
        );
        assert_eq!(failure.class, Class::Forbidden);
        assert_eq!(
            failure.json(),
            serde_json::json!({"failure": "forbidden", "reason": "the call does not prove who is calling"})
        );
    }
}
