use tokio::sync::{mpsc, oneshot};
use tonic::{Request, Response, Status};

use crate::names::{MachineId, NodeName};
use crate::proto::{self as wire, workers_server::Workers};

pub type Client = wire::workers_client::WorkersClient<
    tonic::service::interceptor::InterceptedService<
        virtax_program::telemetry::grpc::GrpcClientService<tonic::transport::Channel>,
        virtax_cluster::proof::Carry,
    >,
>;

#[derive(Debug)]
pub enum Asked {
    Expect {
        machine: MachineId,
        from: NodeName,
        /// How the machine is built where it runs now, as its vmm there
        /// says: what the vmm kept for it here is built ahead as.
        built: Option<virtax_vmm::AsBuilt>,
    },
    Bring(wire::Coming),
    Forget {
        machine: MachineId,
        from: NodeName,
    },
    /// A round's pages from one sender: written by a task of their own, so
    /// that several senders write at once, and answered with what they held.
    Pages(Box<Pages>),
    /// The last of a moving machine, sent while it is held still: its state
    /// and its last pages, answered once it is ready to run here.
    Last(Box<Last>),
    /// The move is agreed: the machine runs here at once; answered once it
    /// does.
    Run {
        machine: MachineId,
        ran: oneshot::Sender<Result<u64, String>>,
    },
}

#[derive(Debug)]
pub struct Last {
    pub first: wire::LastChunk,
    pub rest: tonic::Streaming<wire::LastChunk>,
    pub ready: oneshot::Sender<Result<u64, String>>,
}

#[derive(Debug)]
pub struct Pages {
    pub first: wire::PageChunk,
    pub rest: tonic::Streaming<wire::PageChunk>,
    pub held: oneshot::Sender<Result<u64, String>>,
}

#[derive(Debug)]
pub struct Asking {
    pub asked: Asked,
    pub answer: oneshot::Sender<Result<(), String>>,
    pub since: std::time::Instant,
}

pub struct Peers {
    asking: mpsc::Sender<Asking>,
}

pub fn peers() -> (Peers, mpsc::Receiver<Asking>) {
    let (asking, asked) = mpsc::channel(16);
    (Peers { asking }, asked)
}

impl Peers {
    async fn ask(&self, asked: Asked) -> Result<(), Status> {
        let (answer, answered) = oneshot::channel();
        self.asking
            .send(Asking {
                asked,
                answer,
                since: std::time::Instant::now(),
            })
            .await
            .map_err(|_| Status::unavailable("this worker does not take machines now"))?;
        answered
            .await
            .map_err(|_| Status::unavailable("this worker stopped before it answered"))?
            .map_err(Status::failed_precondition)
    }
}

#[tonic::async_trait]
impl Workers for Peers {
    async fn expect(
        &self,
        request: Request<wire::ExpectRequest>,
    ) -> Result<Response<wire::ExpectAnswer>, Status> {
        let wire::ExpectRequest {
            machine,
            from,
            built,
        } = request.into_inner();
        self.ask(Asked::Expect {
            machine: machine.as_str().into(),
            from: from.as_str().into(),
            built,
        })
        .await?;
        Ok(Response::new(wire::ExpectAnswer { expecting: machine }))
    }

    async fn bring(
        &self,
        request: Request<wire::Coming>,
    ) -> Result<Response<wire::BringAnswer>, Status> {
        let coming = request.into_inner();
        let machine = coming.machine.clone();
        self.ask(Asked::Bring(coming)).await?;
        Ok(Response::new(wire::BringAnswer { brought: machine }))
    }

    async fn forget(
        &self,
        request: Request<wire::ForgetRequest>,
    ) -> Result<Response<wire::ForgetAnswer>, Status> {
        let wire::ForgetRequest { machine, from } = request.into_inner();
        self.ask(Asked::Forget {
            machine: machine.as_str().into(),
            from: from.as_str().into(),
        })
        .await?;
        Ok(Response::new(wire::ForgetAnswer { forgotten: machine }))
    }

    async fn pages(
        &self,
        request: Request<tonic::Streaming<wire::PageChunk>>,
    ) -> Result<Response<wire::PagesHeld>, Status> {
        let mut rest = request.into_inner();
        let first = rest.message().await?.ok_or_else(|| {
            Status::invalid_argument("a call of pages carries at least one chunk")
        })?;
        let (machine, round) = (first.machine.clone(), first.round);
        let (held, written) = oneshot::channel();
        self.ask(Asked::Pages(Box::new(Pages { first, rest, held })))
            .await?;
        let bytes = written
            .await
            .map_err(|_| Status::unavailable("this worker stopped before it held the pages"))?
            .map_err(Status::failed_precondition)?;
        Ok(Response::new(wire::PagesHeld {
            machine,
            round,
            bytes,
        }))
    }

    async fn last(
        &self,
        request: Request<tonic::Streaming<wire::LastChunk>>,
    ) -> Result<Response<wire::LastReady>, Status> {
        let mut rest = request.into_inner();
        let first = rest
            .message()
            .await?
            .ok_or_else(|| Status::invalid_argument("a call of last carries at least one chunk"))?;
        let machine = first.machine.clone();
        let (ready, readied) = oneshot::channel();
        self.ask(Asked::Last(Box::new(Last { first, rest, ready })))
            .await?;
        let ready_us = readied
            .await
            .map_err(|_| Status::unavailable("this worker stopped before the machine was ready"))?
            .map_err(Status::failed_precondition)?;
        Ok(Response::new(wire::LastReady { machine, ready_us }))
    }

    async fn run(
        &self,
        request: Request<wire::RunRequest>,
    ) -> Result<Response<wire::RunAnswer>, Status> {
        let wire::RunRequest { machine, .. } = request.into_inner();
        let (ran, done) = oneshot::channel();
        self.ask(Asked::Run {
            machine: machine.as_str().into(),
            ran,
        })
        .await?;
        let ran_us = done
            .await
            .map_err(|_| Status::unavailable("this worker stopped before the machine ran"))?
            .map_err(Status::failed_precondition)?;
        Ok(Response::new(wire::RunAnswer { machine, ran_us }))
    }

    async fn pushed(
        &self,
        _request: Request<wire::PushedRequest>,
    ) -> Result<Response<wire::PushedAnswer>, Status> {
        Err(Status::unimplemented(
            "this worker does not follow a moving machine's disks yet",
        ))
    }
}

fn address(text: &str) -> Option<std::net::Ipv4Addr> {
    text.parse().ok()
}

fn flow_to_wire(flow: &virtax_network::Flow) -> wire::Flow {
    wire::Flow {
        machine: flow.machine.to_string(),
        machine_port: u32::from(flow.machine_port),
        other: flow.other.to_string(),
        other_port: u32::from(flow.other_port),
        transport: match flow.transport {
            virtax_network::Transport::Tcp => wire::Transport::Tcp,
            virtax_network::Transport::Udp => wire::Transport::Udp,
        }
        .into(),
    }
}

fn flow_of(flow: Option<&wire::Flow>) -> Option<virtax_network::Flow> {
    let flow = flow?;
    Some(virtax_network::Flow {
        machine: address(&flow.machine)?,
        machine_port: u16::try_from(flow.machine_port).ok()?,
        other: address(&flow.other)?,
        other_port: u16::try_from(flow.other_port).ok()?,
        transport: match wire::Transport::try_from(flow.transport).ok()? {
            wire::Transport::Tcp => virtax_network::Transport::Tcp,
            wire::Transport::Udp => virtax_network::Transport::Udp,
        },
    })
}

pub fn connections_to_wire(connections: &virtax_network::Connections) -> wire::Connections {
    wire::Connections {
        public: connections
            .public
            .iter()
            .map(|public| wire::PublicFlow {
                flow: Some(flow_to_wire(&public.flow)),
                ingress: public.ingress.to_string(),
            })
            .collect(),
        outside: connections
            .outside
            .iter()
            .map(|outside| wire::OutsideFlow {
                flow: Some(flow_to_wire(&outside.flow)),
                card_of: outside.card_of.to_string(),
                idle_ms: u64::try_from(outside.idle.as_millis()).unwrap_or(u64::MAX),
                left_ms: outside
                    .left
                    .map(|left| u64::try_from(left.as_millis()).unwrap_or(u64::MAX)),
            })
            .collect(),
    }
}

pub fn connections_of(connections: &wire::Connections) -> virtax_network::Connections {
    virtax_network::Connections {
        public: connections
            .public
            .iter()
            .filter_map(|public| {
                Some(virtax_network::PublicFlow {
                    flow: flow_of(public.flow.as_ref())?,
                    ingress: address(&public.ingress)?,
                })
            })
            .collect(),
        outside: connections
            .outside
            .iter()
            .filter_map(|outside| {
                Some(virtax_network::OutsideFlow {
                    flow: flow_of(outside.flow.as_ref())?,
                    card_of: address(&outside.card_of)?,
                    idle: std::time::Duration::from_millis(outside.idle_ms),
                    left: outside.left_ms.map(std::time::Duration::from_millis),
                })
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connections_cross_between_workers_unchanged() {
        let flow = virtax_network::Flow {
            machine: "10.64.0.3".parse().unwrap(),
            machine_port: 5432,
            other: "203.0.113.9".parse().unwrap(),
            other_port: 40_000,
            transport: virtax_network::Transport::Tcp,
        };
        let connections = virtax_network::Connections {
            public: vec![virtax_network::PublicFlow {
                flow,
                ingress: "10.20.63.11".parse().unwrap(),
            }],
            outside: vec![virtax_network::OutsideFlow {
                flow: virtax_network::Flow {
                    transport: virtax_network::Transport::Udp,
                    ..flow
                },
                card_of: "10.20.63.21".parse().unwrap(),
                idle: std::time::Duration::from_millis(1500),
                left: Some(std::time::Duration::from_secs(60)),
            }],
        };
        assert_eq!(
            connections_of(&connections_to_wire(&connections)),
            connections
        );
    }
}
