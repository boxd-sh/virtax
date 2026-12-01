use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{broadcast, mpsc, watch};
use tokio_stream::wrappers::{BroadcastStream, WatchStream};
use tokio_stream::{Stream, StreamExt};
use tonic::{Code, Request, Response, Status, Streaming};
use virtax_machine::{CannotSave, CannotStart, Machine, NoBootBlock, Phase, WrongPhase};
use virtax_program::failure;

use crate::fitting::{Fittings, Mismatch, Saved};
use crate::proto::{self, vmm_server};
use crate::storage::Storage;
use crate::vm::bus::lock;
use crate::vm::{Backing, Beginning, Ending, Setup, Vm};

const CONSOLE_BACKLOG: usize = 4096;
const TYPING_PAUSE: Duration = Duration::from_millis(2);

struct Held {
    machine: Machine,
    fittings: Fittings,
    phase: Phase,
    run: u64,
    vm: Option<Vm>,
    channel: Option<(u64, tonic::transport::Channel)>,
}

enum Holding {
    Spare,
    Busy(Box<Held>),
}

struct Shared {
    storage: Storage,
    holding: Mutex<Holding>,
    changes: watch::Sender<proto::HoldingAnswer>,
    out: mpsc::UnboundedSender<Vec<u8>>,
    runs: std::sync::atomic::AtomicU64,
}

#[derive(Clone)]
pub struct Orders {
    shared: Arc<Shared>,
    console: broadcast::Sender<Vec<u8>>,
}

fn answer(holding: &Holding) -> proto::HoldingAnswer {
    proto::HoldingAnswer {
        holding: Some(match holding {
            Holding::Spare => proto::holding_answer::Holding::Spare(proto::Spare {}),
            Holding::Busy(held) => proto::holding_answer::Holding::Busy(busy(held)),
        }),
    }
}

fn busy(held: &Held) -> proto::Busy {
    proto::Busy {
        holding: Some(held.machine.clone().into()),
        phase: virtax_machine::proto::Phase::from(held.phase).into(),
    }
}

fn unoccupied() -> Status {
    failure(
        Code::FailedPrecondition,
        "this vmm has no machine",
        "virtax.vmm.Unoccupied",
        &proto::Unoccupied {},
    )
}

fn wrong_phase(phase: Phase) -> Status {
    failure(
        Code::FailedPrecondition,
        WrongPhase { phase },
        "virtax.machine.WrongPhase",
        &virtax_machine::proto::WrongPhase {
            phase: virtax_machine::proto::Phase::from(phase).into(),
        },
    )
}

fn cannot_start(why: String) -> Status {
    failure(
        Code::Unavailable,
        format!("{}: {why}", CannotStart { why: why.clone() }),
        "virtax.machine.CannotStart",
        &virtax_machine::proto::CannotStart { why },
    )
}

fn cannot_save(why: String) -> Status {
    failure(
        Code::Unavailable,
        format!("{}: {why}", CannotSave { why: why.clone() }),
        "virtax.machine.CannotSave",
        &virtax_machine::proto::CannotSave { why },
    )
}

fn unbuilt(what: &str) -> Status {
    Status::unimplemented(format!("{what} is not built"))
}

impl Orders {
    pub fn new(storage: Storage) -> Self {
        let (out, mut written) = mpsc::unbounded_channel::<Vec<u8>>();
        let (console, _) = broadcast::channel(CONSOLE_BACKLOG);
        let forwarding = console.clone();
        tokio::spawn(async move {
            while let Some(mut bytes) = written.recv().await {
                while let Ok(more) = written.try_recv() {
                    bytes.extend_from_slice(&more);
                }
                let _ = forwarding.send(bytes);
            }
        });
        let holding = Holding::Spare;
        let (changes, _) = watch::channel(answer(&holding));
        Self {
            shared: Arc::new(Shared {
                storage,
                holding: Mutex::new(holding),
                changes,
                out,
                runs: std::sync::atomic::AtomicU64::new(0),
            }),
            console,
        }
    }

    async fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Arc<Shared>) -> Result<T, Status> + Send + 'static,
    ) -> Result<T, Status> {
        let shared = self.shared.clone();
        tokio::task::spawn_blocking(move || work(&shared))
            .await
            .map_err(|error| Status::internal(format!("an order failed: {error}")))?
    }

    pub async fn finish(&self) {
        let _ = self
            .blocking(|shared| {
                if let Holding::Busy(held) = &mut *lock(&shared.holding)
                    && held.vm.take().is_some()
                {
                    tracing::info!(machine = %held.machine.id, "the vmm ends, and its machine with it");
                }
                Ok(())
            })
            .await;
    }
}

impl Shared {
    fn publish(&self, holding: &Holding) {
        let current = answer(holding);
        self.changes.send_if_modified(|seen| {
            let changed = *seen != current;
            *seen = current;
            changed
        });
    }

    fn boot(self: &Arc<Self>, held: &mut Held, state: Option<&Saved>) -> anyhow::Result<()> {
        let run = self.runs.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let (endings, mut ended) = mpsc::unbounded_channel();
        let memory = held
            .fittings
            .memory
            .clone()
            .map_or(Backing::Plain, Backing::Module);
        let setup = Setup {
            machine: &held.machine,
            fittings: &held.fittings,
            memory: &memory,
            storage: &self.storage,
            out: self.out.clone(),
            endings,
        };
        let vm = match state {
            None => Vm::start(setup, Beginning::Boot)?,
            Some(saved) => {
                let state = crate::saved::decode(&saved.0)
                    .map_err(|error| anyhow::anyhow!("the state cannot be read: {error}"))?;
                Vm::start(setup, Beginning::Carry(&state))?
            }
        };
        held.vm = Some(vm);
        held.run = run;
        let shared = self.clone();
        let runtime = tokio::runtime::Handle::current();
        runtime.spawn(async move {
            if let Some(ending) = ended.recv().await {
                let _ = tokio::task::spawn_blocking(move || shared.end(run, ending)).await;
            }
        });
        Ok(())
    }

    fn end(self: &Arc<Self>, run: u64, ending: Ending) {
        tracing::debug!(run, ?ending, "the machine ended");
        let mut holding = lock(&self.holding);
        let Holding::Busy(held) = &mut *holding else {
            return;
        };
        if held.run != run || held.vm.is_none() {
            return;
        }
        held.vm = None;
        match ending {
            Ending::Reset => {
                tracing::info!(machine = %held.machine.id, "the machine restarts itself");
                if let Err(error) = self.boot(held, None) {
                    tracing::error!(
                        error = format!("{error:#}"),
                        "the machine cannot start again"
                    );
                    held.phase = Phase::Stopped;
                }
            }
            Ending::PowerOff => {
                tracing::info!(machine = %held.machine.id, "the machine powered itself off");
                held.phase = Phase::Stopped;
            }
            Ending::Crash(reason) => {
                tracing::error!(machine = %held.machine.id, %reason, "the machine crashed");
                held.phase = Phase::Stopped;
            }
        }
        self.publish(&holding);
    }
}

type Answers<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

#[tonic::async_trait]
impl vmm_server::Vmm for Orders {
    async fn holding(
        &self,
        _request: Request<proto::HoldingRequest>,
    ) -> Result<Response<proto::HoldingAnswer>, Status> {
        Ok(Response::new(answer(&lock(&self.shared.holding))))
    }

    async fn take(
        &self,
        request: Request<proto::TakeRequest>,
    ) -> Result<Response<proto::Busy>, Status> {
        let request = request.into_inner();
        let machine = Machine::try_from(request.machine.unwrap_or_default())
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        let fittings = Fittings::try_from(request.fittings.unwrap_or_default())
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        let mut holding = lock(&self.shared.holding);
        if matches!(*holding, Holding::Busy(_)) {
            return Err(failure(
                Code::FailedPrecondition,
                "this vmm already has a machine",
                "virtax.vmm.Occupied",
                &proto::Occupied {},
            ));
        }
        if !machine
            .blocks
            .iter()
            .any(|block| block.name == machine.boot.block)
        {
            let block = machine.boot.block.clone();
            return Err(failure(
                Code::InvalidArgument,
                NoBootBlock {
                    block: block.clone(),
                },
                "virtax.machine.NoBootBlock",
                &virtax_machine::proto::NoBootBlock {
                    block: block.into(),
                },
            ));
        }
        match fittings.suit(&machine) {
            Ok(()) => {}
            Err(Mismatch::NoTap(missing)) => {
                let net = missing.net.to_string();
                return Err(failure(
                    Code::InvalidArgument,
                    missing,
                    "virtax.machine.NoTap",
                    &virtax_machine::proto::NoTap { net },
                ));
            }
            Err(Mismatch::WrongFittings(wrong)) => {
                return Err(failure(
                    Code::InvalidArgument,
                    wrong,
                    "virtax.machine.WrongFittings",
                    &virtax_machine::proto::WrongFittings {},
                ));
            }
        }
        let held = Held {
            machine,
            fittings,
            phase: Phase::Stopped,
            run: 0,
            vm: None,
            channel: None,
        };
        let reply = busy(&held);
        *holding = Holding::Busy(Box::new(held));
        self.shared.publish(&holding);
        Ok(Response::new(reply))
    }

    async fn start(
        &self,
        _request: Request<proto::StartRequest>,
    ) -> Result<Response<proto::Busy>, Status> {
        let runtime = tokio::runtime::Handle::current();
        self.blocking(move |shared| {
            let _entered = runtime.enter();
            let mut holding = lock(&shared.holding);
            let Holding::Busy(held) = &mut *holding else {
                return Err(unoccupied());
            };
            if held.phase != Phase::Stopped {
                return Err(wrong_phase(held.phase));
            }
            if matches!(held.fittings.boot, crate::fitting::Boot::Firmware { .. }) {
                return Err(unbuilt("booting by firmware"));
            }
            let state = held.fittings.state.take();
            if let Err(error) = shared.boot(held, state.as_ref()) {
                held.fittings.state = state;
                return Err(cannot_start(format!("{error:#}")));
            }
            held.phase = Phase::Running;
            let reply = busy(held);
            shared.publish(&holding);
            Ok(Response::new(reply))
        })
        .await
    }

    async fn stop(
        &self,
        _request: Request<proto::StopRequest>,
    ) -> Result<Response<proto::Busy>, Status> {
        self.blocking(|shared| {
            let mut holding = lock(&shared.holding);
            let Holding::Busy(held) = &mut *holding else {
                return Err(unoccupied());
            };
            if !matches!(held.phase, Phase::Running | Phase::Paused) {
                return Err(wrong_phase(held.phase));
            }
            held.vm = None;
            held.phase = Phase::Stopped;
            let reply = busy(held);
            shared.publish(&holding);
            Ok(Response::new(reply))
        })
        .await
    }

    async fn pause(
        &self,
        _request: Request<proto::PauseRequest>,
    ) -> Result<Response<proto::Busy>, Status> {
        self.blocking(|shared| {
            let mut holding = lock(&shared.holding);
            let Holding::Busy(held) = &mut *holding else {
                return Err(unoccupied());
            };
            let (Phase::Running, Some(vm)) = (held.phase, &held.vm) else {
                return Err(wrong_phase(held.phase));
            };
            vm.pause();
            held.phase = Phase::Paused;
            let reply = busy(held);
            shared.publish(&holding);
            Ok(Response::new(reply))
        })
        .await
    }

    async fn resume(
        &self,
        _request: Request<proto::ResumeRequest>,
    ) -> Result<Response<proto::Busy>, Status> {
        self.blocking(|shared| {
            let mut holding = lock(&shared.holding);
            let Holding::Busy(held) = &mut *holding else {
                return Err(unoccupied());
            };
            let (Phase::Paused, Some(vm)) = (held.phase, &held.vm) else {
                return Err(wrong_phase(held.phase));
            };
            vm.resume();
            held.phase = Phase::Running;
            let reply = busy(held);
            shared.publish(&holding);
            Ok(Response::new(reply))
        })
        .await
    }

    async fn save(
        &self,
        _request: Request<proto::SaveRequest>,
    ) -> Result<Response<proto::Saved>, Status> {
        self.blocking(|shared| {
            let holding = lock(&shared.holding);
            let Holding::Busy(held) = &*holding else {
                return Err(unoccupied());
            };
            let (Phase::Paused, Some(vm)) = (held.phase, &held.vm) else {
                return Err(wrong_phase(held.phase));
            };
            let started = std::time::Instant::now();
            let state = vm
                .save()
                .map_err(|error| cannot_save(format!("{error:#}")))?;
            let bytes = crate::saved::encode(&state);
            tracing::info!(machine = %held.machine.id, bytes = bytes.len(), took = ?started.elapsed(), "saved the machine's state");
            Ok(Response::new(proto::Saved { bytes }))
        })
        .await
    }

    async fn changes(
        &self,
        _request: Request<proto::ChangesRequest>,
    ) -> Result<Response<Answers<proto::ChangesAnswer>>, Status> {
        let stream = WatchStream::new(self.shared.changes.subscribe()).map(|answer| {
            Ok(proto::ChangesAnswer {
                holding: answer.holding.map(|holding| match holding {
                    proto::holding_answer::Holding::Spare(spare) => {
                        proto::changes_answer::Holding::Spare(spare)
                    }
                    proto::holding_answer::Holding::Busy(busy) => {
                        proto::changes_answer::Holding::Busy(busy)
                    }
                }),
            })
        });
        Ok(Response::new(Box::pin(stream)))
    }

    async fn console(
        &self,
        request: Request<Streaming<proto::ConsoleRequest>>,
    ) -> Result<Response<Answers<proto::Characters>>, Status> {
        let mut typed = request.into_inner();
        let shared = self.shared.clone();
        tokio::spawn(async move {
            while let Some(Ok(request)) = typed.next().await {
                let Some(characters) = request.typed else {
                    continue;
                };
                let mut rest: &[u8] = &characters.bytes;
                while !rest.is_empty() {
                    let taken = match &*lock(&shared.holding) {
                        Holding::Busy(held) => match &held.vm {
                            Some(vm) => vm.type_in(rest),
                            None => rest.len(),
                        },
                        Holding::Spare => rest.len(),
                    };
                    rest = &rest[taken..];
                    if !rest.is_empty() {
                        tokio::time::sleep(TYPING_PAUSE).await;
                    }
                }
            }
        });
        let stream = BroadcastStream::new(self.console.subscribe())
            .filter_map(|written| written.ok().map(|bytes| Ok(proto::Characters { bytes })));
        Ok(Response::new(Box::pin(stream)))
    }

    async fn call(
        &self,
        request: Request<Streaming<proto::CallRequest>>,
    ) -> Result<Response<Answers<proto::Characters>>, Status> {
        let channel = {
            let mut holding = lock(&self.shared.holding);
            let Holding::Busy(held) = &mut *holding else {
                return Err(unoccupied());
            };
            let (Phase::Running, Some(vm)) = (held.phase, &held.vm) else {
                return Err(wrong_phase(held.phase));
            };
            match &held.channel {
                Some((run, channel)) if *run == held.run => channel.clone(),
                _ => {
                    let channel = crate::call::channel(vm.connector());
                    held.channel = Some((held.run, channel.clone()));
                    channel
                }
            }
        };
        crate::call::call(channel, request.into_inner()).await
    }
}
