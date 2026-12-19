use serde_json::json;
use virtax::{Client, Doing, Machine, NodeName, Phase};
use virtax_client::api::cluster::{self as cluster_api, event::What, machine_called_off};

use crate::failure::{Class, Failure};
use crate::json::Json;
use crate::out::{Out, Status, View};

type Cluster = cluster_api::cluster_client::ClusterClient<virtax_client::Link>;

/// What a wait ends at: a phase, or a move that has landed.
#[derive(Clone)]
pub enum Until {
    Phase(Phase),
    /// A move, as its answer said it: from the worker the machine was on, to
    /// the one it was going to (`None` when the answer did not say).
    Moved {
        from: Option<NodeName>,
        to: Option<NodeName>,
    },
}

/// The cluster's events, followed from before the operation is asked for so that none is missed: about one machine,
/// or about every machine until the one asked for is known (a machine being made has no id before it is made).
pub struct Following {
    client: Client,
    cluster: Cluster,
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

pub async fn follow(client: &Client, machine: &str) -> Result<Following, Failure> {
    let cluster = client.services().cluster.clone();
    Ok(Following {
        client: client.clone(),
        events: start(&cluster, Some(machine)).await?,
        cluster,
        machine: machine.to_owned(),
        last: None,
    })
}

/// Every machine's events, for a wait whose machine is known only once it is asked for.
pub async fn follow_all(client: &Client) -> Result<Following, Failure> {
    let cluster = client.services().cluster.clone();
    Ok(Following {
        client: client.clone(),
        events: start(&cluster, None).await?,
        cluster,
        machine: String::new(),
        last: None,
    })
}

async fn start(cluster: &Cluster, machine: Option<&str>) -> Result<Events, Failure> {
    let mut cluster = cluster.clone();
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
    cluster: &mut Cluster,
    machine: Option<&str>,
    after: Option<u64>,
) -> Result<tonic::Streaming<cluster_api::Event>, Failure> {
    let request = cluster_api::EventsRequest {
        after,
        follow: Some(true),
        machine: machine.map(str::to_owned),
        node: None,
    };
    Ok(cluster.events(request).await?.into_inner())
}

/// A machine once it is where it was asked to be.
pub struct Arrived(pub Machine);

impl Arrived {
    pub fn json(&self) -> Json {
        let mut answer = json!({ "machine": self.0.id.as_str(), "phase": self.0.phase.as_str() });
        if let Some(on) = &self.0.on {
            answer["on"] = on.as_str().into();
        }
        Json::from(answer)
    }

    pub fn phase_view(&self) -> View {
        View::Text(format!("The machine {} is {}.", self.0.id, self.0.phase))
    }

    pub fn on_view(&self) -> View {
        View::Text(format!(
            "The machine {} is on {}.",
            self.0.id,
            self.0.on.as_ref().map_or("no worker", |on| on.as_str())
        ))
    }
}

impl Until {
    fn called_off_by(&self) -> Option<Doing> {
        match self {
            Self::Moved { .. } => Some(Doing::Move),
            Self::Phase(Phase::Hibernated) => Some(Doing::Hibernation),
            Self::Phase(Phase::Running) => Some(Doing::Start),
            Self::Phase(_) => None,
        }
    }
}

fn arrived(machine: &Machine, until: &Until) -> bool {
    match until {
        Until::Phase(wanted) => machine.phase == *wanted,
        Until::Moved { .. } => {
            machine.moving.is_none()
                && machine.arriving.is_none()
                && matches!(machine.phase, Phase::Running | Phase::Paused)
        }
    }
}

/// Whether a read shows the move to `to` landed: the machine on `to` and no longer arriving there, so that the move
/// can no longer be undone, whether or not a later move takes it on from there; or already arriving elsewhere from
/// `to`, which it can only be once it had landed there.
fn landed(machine: &Machine, to: &NodeName) -> bool {
    let there = machine.on.as_ref() == Some(to) && machine.arriving.is_none();
    there || machine.arriving.as_ref() == Some(to)
}

/// A move over without the machine on the worker it was going to: nothing
/// under way, nothing arriving and no call-off recorded, yet not on `to`.
/// Back on the worker it was on when the move was asked, the move was undone
/// by a bring-back no call-off records, as a cluster below rules 9 leaves it.
/// On a third worker it moved on from there, or was placed again, before a
/// read saw it land: the wait says where it is now, with no error. On no
/// worker it is being placed again, and is read again.
fn not_there(machine: &Machine, until: &Until) -> Option<NotThere> {
    let Until::Moved { from, to: Some(to) } = until else {
        return None;
    };
    match machine.on.as_ref() {
        Some(on) if on == to => None,
        Some(on) if Some(on) == from.as_ref() => Some(NotThere::Undone(on.clone())),
        Some(_) => Some(NotThere::Elsewhere),
        None => Some(NotThere::Unplaced),
    }
}

enum NotThere {
    Undone(NodeName),
    Elsewhere,
    Unplaced,
}

/// A move undone by a bring-back that no call-off records, as a cluster below
/// rules 9 leaves it: the machine back on the worker it was on when the move
/// was asked, with no move under way and no arrival. The move's answer had it
/// moving, and it stays so until the switch or a call-off, so no read after
/// the answer shows this record before the move was tried.
fn undone(machine: &str, from: &NodeName) -> Failure {
    called_off_as(
        machine,
        Doing::Move,
        format!("the move was undone: the machine is on {from} again"),
    )
}

fn called_off(machine: &str, off: &cluster_api::MachineCalledOff) -> Failure {
    let doing = match off.doing() {
        machine_called_off::Doing::Move => Doing::Move,
        machine_called_off::Doing::Hibernation => Doing::Hibernation,
        machine_called_off::Doing::Start => Doing::Start,
    };
    called_off_as(machine, doing, off.why.clone())
}

fn called_off_as(machine: &str, doing: Doing, why: String) -> Failure {
    Failure::new(Class::Conflict, "the operation was called off")
        .detail("machine", machine)
        .detail("doing", doing.as_str())
        .detail("why", why)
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
    ///
    /// A move is over only by a read that shows it landed: the machine on the worker it was going to and no longer
    /// arriving there, or arriving elsewhere from there. The event that it moved there is
    /// said at the switch, while the worker it came from can still bring it back, so it only has the machine read
    /// again: a move brought back ends in its call-off, never as landed. A drain or another move that takes it on
    /// from there does not undo a move that landed, and its own call-off is not this move's.
    pub async fn until(mut self, out: Out, doing: &str, until: Until) -> Result<Arrived, Failure> {
        out.status(Status::Doing, doing);
        let mut said: Option<String> = None;
        loop {
            let mut machine = self.client.machines().get(self.machine.as_str()).await?;
            if let Until::Moved { to: Some(to), .. } = &until
                && landed(&machine, to)
            {
                machine.on = Some(to.clone());
                return Ok(Arrived(machine));
            }
            let arriving_there = matches!(&until, Until::Moved { to: Some(to), .. } if machine.on.as_ref() == Some(to));
            if let Some(off) = &machine.called_off
                && until.called_off_by() == Some(off.doing)
                && !arriving_there
            {
                return Err(called_off_as(&self.machine, off.doing, off.why.clone()));
            }
            if arrived(&machine, &until) {
                match not_there(&machine, &until) {
                    Some(NotThere::Undone(from)) => return Err(undone(&self.machine, &from)),
                    Some(NotThere::Unplaced) => {}
                    Some(NotThere::Elsewhere) | None => return Ok(Arrived(machine)),
                }
            }
            if machine.waiting.is_some() && machine.waiting != said {
                said.clone_from(&machine.waiting);
                if let Some(waiting) = &said {
                    out.status(Status::Doing, &format!("Waiting for: {waiting}"));
                }
            }
            self.next().await?;
        }
    }

    /// Waits for the next event about the machine; a call-off ends the wait.
    async fn next(&mut self) -> Result<(), Failure> {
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
                        open(&mut self.cluster, Some(&self.machine), self.last).await?,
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
