use std::path::PathBuf;

use tokio_stream::{Stream, StreamExt};
use tonic::{Request, Response, Status, Streaming};
use virtax_vmm as vmm;

use crate::names::MachineId;
use crate::proto::reach_server::{Reach, ReachServer};
use crate::proto::{
    CallRequest, CallStart, Chunk, ConsoleRequest, ConsoleStart, MoveProgress, NotMoving,
    ProgressRequest, call_request, console_request,
};
use crate::work::Sockets;

pub struct Reached {
    sockets: Sockets,
}

pub fn reach(
    sockets: Sockets,
    check: virtax_cluster::proof::Check,
) -> tonic::service::interceptor::InterceptedService<
    ReachServer<Reached>,
    virtax_cluster::proof::Check,
> {
    ReachServer::with_interceptor(Reached { sockets }, check)
}

type Chunks = std::pin::Pin<Box<dyn Stream<Item = Result<Chunk, Status>> + Send>>;

fn not_moving(machine: &str) -> Status {
    virtax_program::failure(
        tonic::Code::FailedPrecondition,
        "the machine is not moving",
        "virtax.worker.NotMoving",
        &NotMoving {
            machine: machine.to_owned(),
        },
    )
}

fn no_such_machine(machine: &str) -> Status {
    virtax_program::failure(
        tonic::Code::NotFound,
        "no such machine",
        "virtax.machine.NoSuchMachine",
        &virtax_machine::proto::NoSuchMachine {
            machine: machine.to_owned(),
        },
    )
}

impl Reached {
    fn socket(&self, machine: &str) -> Result<PathBuf, Status> {
        self.sockets
            .read()
            .expect("the sockets are not poisoned")
            .get(&MachineId::from(machine))
            .cloned()
            .ok_or_else(|| no_such_machine(machine))
    }

    fn orders(&self, machine: &str) -> Result<crate::vmm::Orders, Status> {
        Ok(crate::vmm::orders(&self.socket(machine)?))
    }
}

fn chunks(answer: impl Stream<Item = Result<vmm::Characters, Status>> + Send + 'static) -> Chunks {
    Box::pin(answer.map(|characters| {
        characters.map(|characters| Chunk {
            bytes: characters.bytes,
        })
    }))
}

fn started<T>(first: Option<T>) -> Result<T, Status> {
    first.ok_or_else(|| Status::invalid_argument("the first message of a request is its start"))
}

#[tonic::async_trait]
impl Reach for Reached {
    async fn progress(
        &self,
        request: Request<ProgressRequest>,
    ) -> Result<
        Response<std::pin::Pin<Box<dyn Stream<Item = Result<MoveProgress, Status>> + Send>>>,
        Status,
    > {
        Err(not_moving(&request.into_inner().machine))
    }

    async fn console(
        &self,
        request: Request<Streaming<ConsoleRequest>>,
    ) -> Result<Response<Chunks>, Status> {
        let mut typed = request.into_inner();
        let ConsoleStart { machine } = started(match typed.message().await? {
            Some(ConsoleRequest {
                request: Some(console_request::Request::Start(start)),
            }) => Some(start),
            _ => None,
        })?;
        let mut orders = self.orders(&machine)?;
        let typed = typed
            .map_while(Result::ok)
            .filter_map(|message| match message.request {
                Some(console_request::Request::Chunk(chunk)) => Some(chunk),
                Some(console_request::Request::Start(_)) | None => None,
            })
            .map(|chunk| vmm::ConsoleRequest {
                typed: Some(vmm::Characters { bytes: chunk.bytes }),
            });
        let answer = orders.console(typed).await?.into_inner();
        Ok(Response::new(chunks(answer)))
    }

    async fn call(
        &self,
        request: Request<Streaming<CallRequest>>,
    ) -> Result<Response<Chunks>, Status> {
        use tracing::Instrument;
        use tracing_opentelemetry::OpenTelemetrySpanExt;
        use virtax_program::telemetry::grpc::{
            ExtractedContext, GuestCallKind, classify_guest_method, finish_grpc_span,
        };
        use virtax_program::telemetry::propagate::inject_grpc;

        let parent = request
            .extensions()
            .get::<ExtractedContext>()
            .map(|extracted| extracted.0.clone());
        let mut said = request.into_inner();
        let CallStart { machine, method } = started(match said.message().await? {
            Some(CallRequest {
                request: Some(call_request::Request::Start(start)),
            }) => Some(start),
            _ => None,
        })?;
        let traced = classify_guest_method(&method) == GuestCallKind::Traced;
        let span = traced.then(|| {
            let span = tracing::info_span!(
                parent: None,
                "grpc.server",
                otel.name = "virtax.worker.Reach/Call",
                otel.kind = "server",
                rpc.system = "grpc",
                rpc.service = "virtax.worker.Reach",
                rpc.method = "Call",
                "virtax.guest.method" = %method,
                "virtax.machine.id" = %machine,
            );
            if let Some(parent) = parent {
                let _ = span.set_parent(parent);
            }
            span
        });
        let mut orders = match self.orders(&machine) {
            Ok(orders) => orders,
            Err(status) => {
                if let Some(span) = &span {
                    finish_grpc_span(span, status.code() as i32, Some(status.message()), true);
                }
                return Err(status);
            }
        };
        let opened = vmm::CallRequest { method, said: None };
        let rest = said
            .map_while(Result::ok)
            .filter_map(|message| match message.request {
                Some(call_request::Request::Chunk(chunk)) => Some(vmm::CallRequest {
                    method: String::new(),
                    said: Some(vmm::Characters { bytes: chunk.bytes }),
                }),
                Some(call_request::Request::Start(_)) | None => None,
            });
        let mut out = Request::new(tokio_stream::iter([opened]).chain(rest));
        if let Some(span) = &span {
            inject_grpc(&span.context(), out.metadata_mut());
        }
        let called = match &span {
            Some(span) => orders.call(out).instrument(span.clone()).await,
            None => orders.call(out).await,
        };
        let answer = match called {
            Ok(response) => response.into_inner(),
            Err(status) => {
                if let Some(span) = &span {
                    finish_grpc_span(span, status.code() as i32, Some(status.message()), true);
                }
                return Err(status);
            }
        };
        match span {
            Some(span) => Ok(Response::new(chunks(
                virtax_program::telemetry::grpc::TracedStream::new(
                    answer,
                    span,
                    virtax_program::telemetry::grpc::Side::Server,
                ),
            ))),
            None => Ok(Response::new(chunks(answer))),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    #[ignore = "types into the console of a machine a vmm runs already, through reach"]
    async fn types_into_a_running_machine_through_reach() {
        let orders = std::env::var("VIRTAX_TRY_ORDERS").expect("VIRTAX_TRY_ORDERS");
        let machine = std::env::var("VIRTAX_TRY_MACHINE").expect("VIRTAX_TRY_MACHINE");
        let sockets = Sockets::default();
        sockets
            .write()
            .unwrap()
            .insert(MachineId::from(machine.as_str()), orders.into());
        let stop = tokio_util::sync::CancellationToken::new();
        let serving = {
            let stop = stop.clone();
            tokio::spawn(async move {
                virtax_program::serve_tcp(
                    tonic::transport::Server::builder().add_service(reach(
                        sockets,
                        virtax_cluster::proof::NodeProof::default().check(),
                    )),
                    "127.0.0.1:7403".parse().unwrap(),
                    stop,
                )
                .await
            })
        };
        tokio::time::sleep(Duration::from_millis(300)).await;
        let lines = crate::console::typed(
            "127.0.0.1",
            virtax_cluster::proof::NodeProof::default().carry(),
            &machine,
            &std::env::var("VIRTAX_TRY_COMMAND").unwrap_or_else(|_| "cat /proc/uptime".into()),
            Duration::from_secs(20),
        )
        .await
        .unwrap();
        println!("{lines:?}");
        assert!(!lines.is_empty());
        stop.cancel();
        let _ = serving.await;
    }
}
