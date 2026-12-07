use std::net::Ipv4Addr;
use std::pin::Pin;

use tokio_stream::{Stream, StreamExt};
use tonic::{Code, Request, Response, Status, Streaming};
use virtax_cluster::proto::{
    CaptureMachine, CapturedDisk, CreateMachine, HibernateMachine, MoveMachine, NewDevice, NewNet,
    PauseMachine, Placed, PlugDevice, RemoveMachine, Removed, ResizeMachine, ResumeMachine,
    SetEgress, SetNames, StartMachine, State, StopMachine, UnplugDevice, UpdateMachine,
    WakeMachine, Wanted, change::Change, new_device,
};
use virtax_control_api::machine::machine_server::Machine as Service;
use virtax_control_api::machine::{
    BackRequest, CaptureRequest, Chunk, ConsoleRequest, CreateRequest, EgressRequest, GetRequest,
    HibernateRequest, ListAnswer, ListRequest, MoveRequest, MovingRequest, NamesRequest,
    NotArriving, NotHeard, NotSettled, PauseRequest, PlugRequest, RemoveAnswer, RemoveRequest,
    ResizeRequest, ResumeRequest, StartRequest, StopRequest, UnplugRequest, UpdateRequest,
    WakeRequest, console_request,
};
use virtax_machine::proto::{Device, NoSuchMachine, Point, device, start};

use crate::api::{Api, Kind, new_id, now};
use crate::failure;
use crate::things::matches;

pub fn no_such_machine(machine: &str) -> Status {
    failure::failure(
        Code::NotFound,
        "no such machine",
        "virtax.machine.NoSuchMachine",
        &NoSuchMachine {
            machine: machine.to_owned(),
        },
    )
}

fn addresses(block: &str) -> Result<(Ipv4Addr, u32), Status> {
    let unreadable = || {
        Status::failed_precondition(format!(
            "the configuration's addresses are not an IPv4 block: {block}"
        ))
    };
    let (address, prefix) = block.split_once('/').ok_or_else(unreadable)?;
    let address: Ipv4Addr = address.parse().map_err(|_| unreadable())?;
    let prefix: u32 = prefix.parse().map_err(|_| unreadable())?;
    let size = 1u32.checked_shl(32 - prefix.min(32)).unwrap_or(0);
    if !(1..=30).contains(&prefix) {
        return Err(unreadable());
    }
    let first = u32::from(address) & !(size - 1);
    Ok((Ipv4Addr::from(first + 2), size - 3))
}

impl Api {
    fn new_devices(&self, _state: &State, devices: Vec<Device>) -> Result<Vec<NewDevice>, Status> {
        let common = self.cluster.common();
        let block = common.addresses.as_str().to_owned();
        addresses(&block)?;
        let kept: Vec<String> = common
            .host_services
            .iter()
            .map(|service| {
                let at = service.at.to_string();
                at.parse::<Ipv4Addr>().map_or(at, |at| at.to_string())
            })
            .collect();
        devices
            .into_iter()
            .map(|device| {
                let kind = match device.kind {
                    Some(device::Kind::Block(block)) => new_device::Kind::Block(block),
                    Some(device::Kind::Net(net)) => new_device::Kind::Net(NewNet {
                        name: net.name,
                        network: net.network,
                        address: net.address.unwrap_or_default(),
                        egress: net.egress,
                        names: crate::limits::names(&net.names)?,
                        pick_from: block.clone(),
                        kept: kept.clone(),
                    }),
                    None => return Err(Status::invalid_argument("a device is a block or a net")),
                };
                Ok(NewDevice { kind: Some(kind) })
            })
            .collect()
    }

    fn machine(&self, id: &str) -> Result<Placed, Status> {
        self.state()
            .machines
            .iter()
            .find(|machine| machine.id == id)
            .cloned()
            .ok_or_else(|| no_such_machine(id))
    }
}

type Typed = Pin<Box<dyn Stream<Item = Result<Chunk, Status>> + Send>>;

/// The disks `machine` has as blocks, in order.
fn blocks_of(machine: &Placed) -> Vec<String> {
    machine
        .shape
        .iter()
        .flat_map(|shape| &shape.devices)
        .filter_map(|device| match &device.kind {
            Some(device::Kind::Block(block)) => Some(block.disk.clone()),
            _ => None,
        })
        .collect()
}

#[tonic::async_trait]
impl Service for Api {
    async fn create(&self, request: Request<CreateRequest>) -> Result<Response<Placed>, Status> {
        let request = request.into_inner();
        let state = self.state();
        crate::limits::devices(&request.devices)?;
        if let Some(start::From::Oci(oci)) =
            request.start.as_ref().and_then(|start| start.from.as_ref())
        {
            self.known_services(oci.inside.iter().flat_map(|inside| &inside.services))?;
        }
        let devices = self.new_devices(&state, request.devices)?;
        self.propose(Change::CreateMachine(CreateMachine {
            id: new_id(Kind::Machine),
            made: Some(now()),
            start: request.start,
            described: request.described,
            devices,
            on: request.on.unwrap_or_default(),
        }))
        .await
        .map(Response::new)
    }

    async fn get(&self, request: Request<GetRequest>) -> Result<Response<Placed>, Status> {
        self.machine(&request.into_inner().machine)
            .map(Response::new)
    }

    async fn list(&self, request: Request<ListRequest>) -> Result<Response<ListAnswer>, Status> {
        let request = request.into_inner();
        let machines = self
            .state()
            .machines
            .iter().filter(|&machine| request.on.as_ref().is_none_or(|on| machine.on.as_ref() == Some(on))).filter(|&machine| request.phase.is_none_or(|phase| machine.phase == phase))
            .filter(|machine| {
                request.kind.is_none_or(|kind| machine.shape.as_ref().is_some_and(|shape| shape.kind == kind))
            })
            .filter(|machine| {
                let devices = machine.shape.iter().flat_map(|shape| &shape.devices);
                let mut devices = devices.clone();
                request.network.as_ref().is_none_or(|network| {
                    devices.clone().any(|device| matches!(&device.kind, Some(device::Kind::Net(net)) if &net.network == network))
                }) && request.disk.as_ref().is_none_or(|disk| {
                    devices.any(|device| matches!(&device.kind, Some(device::Kind::Block(block)) if &block.disk == disk))
                })
            })
            .filter(|machine| matches(*machine, request.matching.as_ref()))
            .cloned().collect();
        Ok(Response::new(ListAnswer { machines }))
    }

    async fn update(&self, request: Request<UpdateRequest>) -> Result<Response<Placed>, Status> {
        let request = request.into_inner();
        self.propose(Change::UpdateMachine(UpdateMachine {
            machine: request.machine,
            described: request.described,
        }))
        .await
        .map(Response::new)
    }

    async fn remove(
        &self,
        request: Request<RemoveRequest>,
    ) -> Result<Response<RemoveAnswer>, Status> {
        let request = request.into_inner();
        self.propose::<Removed>(Change::RemoveMachine(RemoveMachine {
            machine: request.machine,
        }))
        .await
        .map(|removed| {
            Response::new(RemoveAnswer {
                removed: removed.removed,
            })
        })
    }

    async fn start(&self, request: Request<StartRequest>) -> Result<Response<Wanted>, Status> {
        let machine = request.into_inner().machine;
        self.propose(Change::StartMachine(StartMachine {
            machine,
            on: String::new(),
        }))
        .await
        .map(Response::new)
    }

    async fn stop(&self, request: Request<StopRequest>) -> Result<Response<Wanted>, Status> {
        let request = request.into_inner();
        self.propose(Change::StopMachine(StopMachine {
            machine: request.machine,
            force: request.force.unwrap_or(false),
            grace: request.grace.unwrap_or(10),
        }))
        .await
        .map(Response::new)
    }

    async fn pause(&self, request: Request<PauseRequest>) -> Result<Response<Wanted>, Status> {
        let machine = request.into_inner().machine;
        self.propose(Change::PauseMachine(PauseMachine { machine }))
            .await
            .map(Response::new)
    }

    async fn resume(&self, request: Request<ResumeRequest>) -> Result<Response<Wanted>, Status> {
        let machine = request.into_inner().machine;
        self.propose(Change::ResumeMachine(ResumeMachine { machine }))
            .await
            .map(Response::new)
    }

    async fn hibernate(
        &self,
        request: Request<HibernateRequest>,
    ) -> Result<Response<Wanted>, Status> {
        let machine = request.into_inner().machine;
        self.propose(Change::HibernateMachine(HibernateMachine { machine }))
            .await
            .map(Response::new)
    }

    async fn wake(&self, request: Request<WakeRequest>) -> Result<Response<Wanted>, Status> {
        let machine = request.into_inner().machine;
        self.propose(Change::WakeMachine(WakeMachine {
            machine,
            on: String::new(),
        }))
        .await
        .map(Response::new)
    }

    async fn capture(&self, request: Request<CaptureRequest>) -> Result<Response<Point>, Status> {
        let request = request.into_inner();
        let machine = self.machine(&request.machine)?;
        let disks = machine
            .shape
            .iter()
            .flat_map(|shape| &shape.devices)
            .filter_map(|device| match &device.kind {
                Some(device::Kind::Block(block)) => Some(CapturedDisk {
                    name: block.name.clone(),
                    disk: new_id(Kind::Disk),
                    live: new_id(Kind::Layer),
                }),
                _ => None,
            })
            .collect();
        if let Some(arriving) = &machine.arriving {
            return Err(failure::refused(&virtax_machine::proto::DiskNotLetGo {
                disk: blocks_of(&machine).first().cloned().unwrap_or_default(),
                worker: arriving.from.clone(),
            }));
        }
        let state = self.state();
        let blocks: Vec<&str> = machine
            .shape
            .iter()
            .flat_map(|shape| &shape.devices)
            .filter_map(|device| match &device.kind {
                Some(device::Kind::Block(block)) => Some(block.disk.as_str()),
                _ => None,
            })
            .collect();
        if let Some(not_let_go) = blocks
            .iter()
            .find_map(|disk| virtax_cluster::apply::not_let_go(&state, disk))
        {
            return Err(failure::refused(&not_let_go));
        }
        if let Some(not_whole) = blocks
            .iter()
            .find_map(|disk| virtax_cluster::apply::not_whole(&state, disk))
        {
            return Err(failure::refused(&not_whole));
        }
        self.propose(Change::CaptureMachine(CaptureMachine {
            machine: request.machine,
            point: new_id(Kind::Point),
            made: Some(now()),
            described: request.described,
            disks,
        }))
        .await
        .map(Response::new)
    }

    async fn r#move(&self, request: Request<MoveRequest>) -> Result<Response<Placed>, Status> {
        let request = request.into_inner();
        self.machine(&request.machine)?;
        let held_still_at_most = held_still(request.held_still_at_most)?;
        self.propose(Change::MoveMachine(MoveMachine {
            machine: request.machine,
            to: request.to.unwrap_or_default(),
            held_still_at_most,
        }))
        .await
        .map(Response::new)
    }

    async fn back(&self, request: Request<BackRequest>) -> Result<Response<Placed>, Status> {
        let request = request.into_inner();
        let machine = self.machine(&request.machine)?;
        let state = self.state();
        if !virtax_cluster::rules::second(&state) {
            return Err(self.rules_not_agreed(&state, 2));
        }
        let (Some(_), Some(on)) = (machine.arriving.as_ref(), machine.on.clone()) else {
            return Err(failure::failure(
                Code::FailedPrecondition,
                "the machine is not between two workers",
                "virtax.control.machine.NotArriving",
                &NotArriving {
                    machine: request.machine,
                },
            ));
        };
        let silent = request.silent.unwrap_or(false);
        let (at, _) = self.cluster.repository().agreed();
        let heard = self.runs_on(&on, &request.machine, at.0, silent).await;
        let back = judged(heard, silent);
        tracing::info!(
            machine = %request.machine,
            on = %on,
            at = at.0,
            silent,
            ?heard,
            ?back,
            "the worker the machine moved to was asked whether it runs the machine"
        );
        match back {
            Back::Bring => {}
            Back::RunsThere => {
                return Err(failure::failure(
                    Code::FailedPrecondition,
                    "the worker the machine moved to runs it",
                    "virtax.cluster.RunsThere",
                    &virtax_cluster::proto::RunsThere {
                        machine: request.machine,
                        on,
                    },
                ));
            }
            Back::NotSettled => {
                return Err(failure::failure(
                    Code::Unavailable,
                    "the worker the machine moved to answers and cannot say yet whether it runs the machine",
                    "virtax.control.machine.NotSettled",
                    &NotSettled {
                        machine: request.machine,
                        on,
                    },
                ));
            }
            Back::NotHeard => {
                return Err(failure::failure(
                    Code::FailedPrecondition,
                    "the worker the machine moved to has not said whether it runs the machine",
                    "virtax.control.machine.NotHeard",
                    &NotHeard {
                        machine: request.machine,
                        on,
                    },
                ));
            }
        }
        self.propose(Change::BringBack(virtax_cluster::proto::BringBack {
            machine: request.machine,
        }))
        .await
        .map(Response::new)
    }

    async fn resize(&self, request: Request<ResizeRequest>) -> Result<Response<Placed>, Status> {
        let request = request.into_inner();
        self.propose(Change::ResizeMachine(ResizeMachine {
            machine: request.machine,
            cpus: request.cpus,
            memory: request.memory,
        }))
        .await
        .map(Response::new)
    }

    async fn plug(&self, request: Request<PlugRequest>) -> Result<Response<Placed>, Status> {
        let request = request.into_inner();
        crate::limits::devices(&request.device)?;
        let state = self.state();
        let device = self
            .new_devices(&state, request.device.into_iter().collect())?
            .pop();
        self.propose(Change::PlugDevice(PlugDevice {
            machine: request.machine,
            device,
        }))
        .await
        .map(Response::new)
    }

    async fn unplug(&self, request: Request<UnplugRequest>) -> Result<Response<Placed>, Status> {
        let request = request.into_inner();
        self.propose(Change::UnplugDevice(UnplugDevice {
            machine: request.machine,
            name: request.name,
        }))
        .await
        .map(Response::new)
    }

    async fn names(&self, request: Request<NamesRequest>) -> Result<Response<Placed>, Status> {
        let request = request.into_inner();
        let names = crate::limits::names(&request.names)?;
        self.propose(Change::SetNames(SetNames {
            machine: request.machine,
            net: request.net,
            names,
        }))
        .await
        .map(Response::new)
    }

    async fn egress(&self, request: Request<EgressRequest>) -> Result<Response<Placed>, Status> {
        let request = request.into_inner();
        crate::limits::rules(request.egress.as_ref())?;
        self.propose(Change::SetEgress(SetEgress {
            machine: request.machine,
            net: request.net,
            egress: request.egress,
        }))
        .await
        .map(Response::new)
    }

    async fn moving(
        &self,
        request: Request<MovingRequest>,
    ) -> Result<Response<crate::reach::Progress>, Status> {
        let machine = request.into_inner().machine;
        let progress = self.progress(&machine).await?;
        Ok(Response::new(Box::pin(self.ending(progress))))
    }

    async fn console(
        &self,
        request: Request<Streaming<ConsoleRequest>>,
    ) -> Result<Response<Typed>, Status> {
        let mut incoming = request.into_inner();
        let Some(console_request::Request::Machine(machine)) =
            incoming.message().await?.and_then(|first| first.request)
        else {
            return Err(Status::invalid_argument(
                "a console starts with the machine it is of",
            ));
        };
        let typed: crate::reach::Pieces = Box::pin(incoming.filter_map(|piece| match piece {
            Ok(ConsoleRequest {
                request: Some(console_request::Request::Typed(chunk)),
            }) => Some(Ok(chunk.bytes)),
            Ok(_) => None,
            Err(status) => Some(Err(status)),
        }));
        let written = self.serial(&machine, typed).await?;
        Ok(Response::new(Box::pin(self.ending(
            written.map(|piece| piece.map(|bytes| Chunk { bytes })),
        ))))
    }
}

/// The longest a move may hold its machine still, as the cluster keeps it:
/// a span of more than nothing, or none when not asked for.
pub fn held_still(span: Option<i64>) -> Result<Option<u64>, Status> {
    match span {
        None => Ok(None),
        Some(span) => u64::try_from(span)
            .ok()
            .filter(|span| *span > 0)
            .map(Some)
            .ok_or_else(|| {
                crate::failure::failure(
                    tonic::Code::InvalidArgument,
                    "the longest a machine may be held still is more than nothing",
                    "virtax.control.machine.NotASpan",
                    &virtax_control_api::machine::NotASpan {
                        held_still_at_most: span,
                    },
                )
            }),
    }
}

#[cfg(test)]
mod held_still_tests;

/// What `back` does on what the worker the machine moved to said.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Back {
    Bring,
    RunsThere,
    NotSettled,
    NotHeard,
}

/// Only a worker that answers nothing is taken on the caller's word that it
/// does not run the machine; one that answers and cannot settle it yet is
/// asked again later, whatever the caller says.
pub(crate) fn judged(heard: crate::reach::Heard, silent: bool) -> Back {
    use crate::reach::Heard;
    match heard {
        Heard::Said(false) => Back::Bring,
        Heard::Said(true) => Back::RunsThere,
        Heard::Unsettled { .. } => Back::NotSettled,
        Heard::Silent if silent => Back::Bring,
        Heard::Silent => Back::NotHeard,
    }
}

#[cfg(test)]
mod back_tests;
