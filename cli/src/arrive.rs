use serde_json::json;
use virtax_client::api::cluster::{self as cluster_api, event::What, machine_called_off};
use virtax_client::api::machine as api;
use virtax_cluster::proto::Placed;
use virtax_machine::proto::Phase;

use crate::cx::Control;
use crate::failure::{Class, Failure};
use crate::json::Json;
use crate::machine::phase_word;
use crate::out::{Out, Status, View};

/// What a wait ends at: a phase, or a move that has landed.
#[derive(Clone, Copy)]
pub enum Until {
    Phase(Phase),
    Moved,
}

/// The cluster's events, followed from before the operation is asked for so that none is missed: about one machine,
/// or about every machine until the one asked for is known (a machine being made has no id before it is made).
pub struct Following {
    machine: String,
    events: Events,
    last: Option<u64>,
}

type Opened = Result<tonic::Streaming<cluster_api::Event>, tonic::Status>;

/// The stream of events: open, or still opening when the operation had to be asked for.
enum Events {
    Opening(tokio::task::JoinHandle<Opened>),
    Open(Box<tonic::Streaming<cluster_api::Event>>),
}

/// How long the operation waits for its stream of events to have started. A stream that starts later is followed
/// all the same, and the machine is read again once it has, so that nothing done in between is missed.
const STARTED_WITHIN: std::time::Duration = std::time::Duration::from_millis(250);

pub async fn follow(control: &mut Control, machine: &str) -> Result<Following, Failure> {
    Ok(Following {
        machine: machine.to_owned(),
        events: start(control, Some(machine)).await?,
        last: None,
    })
}

/// Every machine's events, for a wait whose machine is known only once it is asked for.
pub async fn follow_all(control: &mut Control) -> Result<Following, Failure> {
    Ok(Following {
        machine: String::new(),
        events: start(control, None).await?,
        last: None,
    })
}

async fn start(control: &mut Control, machine: Option<&str>) -> Result<Events, Failure> {
    let mut cluster = control.cluster.clone();
    let request = cluster_api::EventsRequest {
        after: None,
        follow: Some(true),
        machine: machine.map(str::to_owned),
        node: None,
    };
    let mut opening = tokio::spawn(async move {
        cluster
            .events(request)
            .await
            .map(tonic::Response::into_inner)
    });
    match tokio::time::timeout(STARTED_WITHIN, &mut opening).await {
        Ok(Ok(opened)) => Ok(Events::Open(Box::new(opened?))),
        Ok(Err(_)) => Err(Failure::unavailable(
            "the cluster's events could not be followed",
        )),
        Err(_) => Ok(Events::Opening(opening)),
    }
}

async fn open(
    control: &mut Control,
    machine: Option<&str>,
    after: Option<u64>,
) -> Result<tonic::Streaming<cluster_api::Event>, Failure> {
    let request = cluster_api::EventsRequest {
        after,
        follow: Some(true),
        machine: machine.map(str::to_owned),
        node: None,
    };
    Ok(control.cluster.events(request).await?.into_inner())
}

/// A machine once it is where it was asked to be.
pub struct Arrived(pub Placed);

impl Arrived {
    pub fn json(&self) -> Json {
        let mut answer = json!({ "machine": self.0.id, "phase": phase_word(self.0.phase()) });
        if let Some(on) = &self.0.on {
            answer["on"] = on.clone().into();
        }
        Json::from(answer)
    }

    pub fn phase_view(&self) -> View {
        View::Text(format!(
            "The machine {} is {}.",
            self.0.id,
            phase_word(self.0.phase())
        ))
    }

    pub fn on_view(&self) -> View {
        View::Text(format!(
            "The machine {} is on {}.",
            self.0.id,
            self.0.on.as_deref().unwrap_or("no worker")
        ))
    }
}

fn arrived(placed: &Placed, until: Until) -> bool {
    match until {
        Until::Phase(wanted) => placed.phase() == wanted,
        Until::Moved => {
            placed.moving.is_none() && matches!(placed.phase(), Phase::Running | Phase::Paused)
        }
    }
}

fn called_off(machine: &str, off: &cluster_api::MachineCalledOff) -> Failure {
    let doing = match off.doing() {
        machine_called_off::Doing::Move => "move",
        machine_called_off::Doing::Hibernation => "hibernation",
        machine_called_off::Doing::Start => "start",
    };
    Failure::new(Class::Conflict, "the operation was called off")
        .detail("machine", machine)
        .detail("doing", doing)
        .detail("why", off.why.clone())
}

fn about(what: &What, machine: &str) -> bool {
    match what {
        What::MachineCreated(one) => one.machine == machine,
        What::MachineRemoved(one) => one.machine == machine,
        What::MachinePhase(one) => one.machine == machine,
        What::MachineMoved(one) => one.machine == machine,
        What::MachineCalledOff(one) => one.machine == machine,
        What::Changed(one) => one.id == machine,
        _ => false,
    }
}

impl Following {
    /// Narrows a following of every machine to the one that was made.
    pub fn of(mut self, machine: &str) -> Self {
        machine.clone_into(&mut self.machine);
        self
    }

    /// Waits until the machine is there, saying what is being done and, whenever it changes, what the machine waits
    /// for. The machine is read once at the start and again whenever an event about it arrives; a lost stream is
    /// followed again from the last event seen.
    pub async fn until(
        mut self,
        control: &mut Control,
        out: Out,
        doing: &str,
        until: Until,
    ) -> Result<Arrived, Failure> {
        out.status(Status::Doing, doing);
        let mut said: Option<String> = None;
        loop {
            let placed = self.read(control).await?;
            if arrived(&placed, until) {
                return Ok(Arrived(placed));
            }
            if placed.waiting.is_some() && placed.waiting != said {
                said.clone_from(&placed.waiting);
                if let Some(waiting) = &said {
                    out.status(Status::Doing, &format!("Waiting for: {waiting}"));
                }
            }
            self.next(control).await?;
        }
    }

    async fn read(&self, control: &mut Control) -> Result<Placed, Failure> {
        let request = api::GetRequest {
            machine: self.machine.clone(),
        };
        Ok(control.machine.get(request).await?.into_inner())
    }

    /// The next event about the machine; a call-off ends the wait.
    async fn next(&mut self, control: &mut Control) -> Result<(), Failure> {
        if let Events::Opening(opening) = &mut self.events {
            let opened = opening
                .await
                .map_err(|_| Failure::unavailable("the cluster's events could not be followed"))?;
            self.events = Events::Open(Box::new(opened?));
            return Ok(());
        }
        let Events::Open(events) = &mut self.events else {
            return Ok(());
        };
        loop {
            let event = match events.message().await {
                Ok(Some(event)) => event,
                Ok(None) | Err(_) => {
                    self.events = Events::Open(Box::new(
                        open(control, Some(&self.machine), self.last).await?,
                    ));
                    return Ok(());
                }
            };
            self.last = Some(event.at);
            match &event.what {
                Some(What::MachineCalledOff(off)) if off.machine == self.machine => {
                    return Err(called_off(&self.machine, off));
                }
                Some(what) if about(what, &self.machine) => return Ok(()),
                _ => {}
            }
        }
    }
}
