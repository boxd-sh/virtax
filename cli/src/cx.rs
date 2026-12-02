use virtax_client::{Api, Proof, Waiting};

use crate::api;
use crate::failure::Failure;
use crate::out::{Out, Status};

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
                let control = reach(&name, Some(proof)).await?;
                say_when_waiting(&control, self.out);
                control
            }
        };
        Ok(self.control.insert(control))
    }

    pub async fn unproven(&self, api: &Api) -> Result<Control, Failure> {
        let control = reach(api, None).await?;
        say_when_waiting(&control, self.out);
        Ok(control)
    }
}

fn say_when_waiting(control: &Control, out: Out) {
    let mut waiting = control.waiting();
    tokio::spawn(async move {
        let mut was = Waiting::default();
        while waiting.changed().await.is_ok() {
            let now = *waiting.borrow_and_update();
            if now.leader && !was.leader {
                out.status(Status::Doing, "Waiting for a leader…");
            }
            if now.api && !was.api {
                out.status(Status::Doing, "Waiting for the API…");
            }
            was = now;
        }
    });
}

async fn reach(api: &Api, proof: Option<Proof>) -> Result<Control, Failure> {
    api.reach(proof).await.map_err(|unreachable| {
        Failure::unavailable(unreachable.to_string()).detail("api", api.to_string())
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
        let api: Api = at.parse().expect("an API name");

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
            json::of(&me, "virtax.control.access.MeAnswer").value(),
            serde_json::json!({"person": {"id": "p-1", "email": "a@example.com"}, "with": "k"})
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
