use std::pin::Pin;

use tokio_stream::{Stream, StreamExt};
use tonic::{Request, Response, Status, Streaming};
use virtax_cluster::proto::{Placed, SetEnvironment, SetServices, change::Change};
use virtax_control_api::inside::inside_server::Inside as Service;
use virtax_control_api::inside::{
    CallRequest, Chunk, EnvironmentRequest, ExecRequest, Line, LogsRequest, ServicesRequest,
    TunnelRequest, Written, call_request, exec_request, tunnel_request, tunnel_start, typed,
};
use virtax_init_proto::init;

use crate::api::Api;
use crate::reach::Pieces;

type Answers<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

#[tonic::async_trait]
impl Service for Api {
    async fn exec(
        &self,
        request: Request<Streaming<ExecRequest>>,
    ) -> Result<Response<Answers<Written>>, Status> {
        let mut incoming = request.into_inner();
        let Some(exec_request::Request::Start(start)) =
            incoming.message().await?.and_then(|first| first.request)
        else {
            return Err(Status::invalid_argument(
                "an exec starts with the machine and the command",
            ));
        };
        let exec = start.exec.unwrap_or_default();
        let first = init::ExecRequest {
            command: exec.command,
            cwd: exec.cwd,
            env: exec.env,
            user: exec.user,
            terminal: exec.terminal.map(|terminal| init::Terminal {
                columns: terminal.columns,
                rows: terminal.rows,
            }),
            timeout: exec.timeout.map(|seconds| seconds as f64),
            typed: None,
            keep: None,
        };
        let rest = incoming.filter_map(|piece| match piece {
            Ok(ExecRequest {
                request: Some(exec_request::Request::Typed(typed)),
            }) => typed.typed.map(|typed| {
                let typed = match typed {
                    typed::Typed::Bytes(bytes) => init::typed::Typed::Chunk(init::Chunk { bytes }),
                    typed::Typed::Resize(resize) => init::typed::Typed::Resize(init::Resize {
                        columns: resize.columns,
                        rows: resize.rows,
                    }),
                    typed::Typed::Signal(signal) => init::typed::Typed::Signal(signal),
                    typed::Typed::End(end) => init::typed::Typed::End(end),
                };
                Ok(prost::Message::encode_to_vec(&init::ExecRequest {
                    typed: Some(init::Typed { typed: Some(typed) }),
                    ..Default::default()
                }))
            }),
            Ok(_) => None,
            Err(status) => Some(Err(status)),
        });
        let said: Pieces =
            Box::pin(tokio_stream::iter([Ok(prost::Message::encode_to_vec(&first))]).chain(rest));
        let answered = self
            .call(&start.machine, "/virtax.init.Init/Exec", said)
            .await?;
        Ok(Response::new(Box::pin(self.ending(answered.map(
            |piece| {
                <Written as prost::Message>::decode(piece?.as_slice())
                    .map_err(|error| Status::internal(error.to_string()))
            },
        )))))
    }

    async fn tunnel(
        &self,
        request: Request<Streaming<TunnelRequest>>,
    ) -> Result<Response<Answers<Chunk>>, Status> {
        let mut incoming = request.into_inner();
        let Some(tunnel_request::Request::Start(start)) =
            incoming.message().await?.and_then(|first| first.request)
        else {
            return Err(Status::invalid_argument(
                "a tunnel starts with the machine and where it goes",
            ));
        };
        let at = match start.to {
            Some(tunnel_start::To::Port(port)) => init::place::At::Port(init::Port {
                port: port.port,
                address: port.address,
            }),
            Some(tunnel_start::To::Socket(socket)) => init::place::At::Socket(socket),
            None => {
                return Err(Status::invalid_argument(
                    "a tunnel goes to a port or a socket",
                ));
            }
        };
        let first = init::TunnelRequest {
            to: Some(init::Place { at: Some(at) }),
            sent: None,
        };
        let rest = incoming.filter_map(|piece| match piece {
            Ok(TunnelRequest {
                request: Some(tunnel_request::Request::Chunk(chunk)),
            }) => Some(Ok(prost::Message::encode_to_vec(&init::TunnelRequest {
                to: None,
                sent: Some(init::Chunk { bytes: chunk.bytes }),
            }))),
            Ok(_) => None,
            Err(status) => Some(Err(status)),
        });
        let said: Pieces =
            Box::pin(tokio_stream::iter([Ok(prost::Message::encode_to_vec(&first))]).chain(rest));
        let answered = self
            .call(&start.machine, "/virtax.init.Init/Tunnel", said)
            .await?;
        Ok(Response::new(Box::pin(self.ending(answered.map(
            |piece| {
                <Chunk as prost::Message>::decode(piece?.as_slice())
                    .map_err(|error| Status::internal(error.to_string()))
            },
        )))))
    }

    async fn logs(&self, request: Request<LogsRequest>) -> Result<Response<Answers<Line>>, Status> {
        let request = request.into_inner();
        let asked = init::LogsRequest {
            follow: request.follow,
            tail: request.tail.map(u64::from),
        };
        let said: Pieces = Box::pin(tokio_stream::iter([Ok(prost::Message::encode_to_vec(
            &asked,
        ))]));
        let answered = self
            .call(&request.machine, "/virtax.init.Init/Logs", said)
            .await?;
        Ok(Response::new(Box::pin(self.ending(answered.map(
            |piece| {
                <Line as prost::Message>::decode(piece?.as_slice())
                    .map_err(|error| Status::internal(error.to_string()))
            },
        )))))
    }

    async fn call(
        &self,
        request: Request<Streaming<CallRequest>>,
    ) -> Result<Response<Answers<Chunk>>, Status> {
        let mut incoming = request.into_inner();
        let Some(call_request::Request::Start(start)) =
            incoming.message().await?.and_then(|first| first.request)
        else {
            return Err(Status::invalid_argument(
                "a call starts with the machine, the service and the method",
            ));
        };
        let first = init::CallRequest {
            service: start.service,
            method: start.method,
            said: None,
        };
        let rest = incoming.filter_map(|piece| match piece {
            Ok(CallRequest {
                request: Some(call_request::Request::Chunk(chunk)),
            }) => Some(Ok(prost::Message::encode_to_vec(&init::CallRequest {
                said: Some(init::Chunk { bytes: chunk.bytes }),
                ..Default::default()
            }))),
            Ok(_) => None,
            Err(status) => Some(Err(status)),
        });
        let said: Pieces =
            Box::pin(tokio_stream::iter([Ok(prost::Message::encode_to_vec(&first))]).chain(rest));
        let answered = Api::call(self, &start.machine, "/virtax.init.Init/Call", said).await?;
        Ok(Response::new(Box::pin(self.ending(answered.map(
            |piece| {
                <Chunk as prost::Message>::decode(piece?.as_slice())
                    .map_err(|error| Status::internal(error.to_string()))
            },
        )))))
    }

    async fn environment(
        &self,
        request: Request<EnvironmentRequest>,
    ) -> Result<Response<Placed>, Status> {
        let request = request.into_inner();
        self.propose(Change::SetEnvironment(SetEnvironment {
            machine: request.machine,
            environment: request.environment,
        }))
        .await
        .map(Response::new)
    }

    async fn services(
        &self,
        request: Request<ServicesRequest>,
    ) -> Result<Response<Placed>, Status> {
        let request = request.into_inner();
        self.known_services(&request.services)?;
        self.propose(Change::SetServices(SetServices {
            machine: request.machine,
            services: request.services,
        }))
        .await
        .map(Response::new)
    }
}
