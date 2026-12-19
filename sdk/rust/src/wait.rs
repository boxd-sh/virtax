//! Waiting until a machine is where it was asked to be, and following a machine as it changes.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tonic::Streaming;
use virtax_client::api::cluster::{self as cluster_api, event::What};

use crate::client::Client;
use crate::ids::{MachineId, NodeName};
use crate::machine::{Doing, Machine, Phase};
use crate::{Error, Missing};

/// How a wait on a machine ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Arrival {
    /// The machine got there: it is as it is now.
    Arrived(Machine),
    /// What was asked was called off: the machine is where it was, and the cluster says why.
    CalledOff {
        /// The machine as it is now.
        machine: Machine,
        /// What was called off.
        doing: Doing,
        /// Why, in the cluster's own words.
        why: String,
    },
    /// Someone asked for something else of the machine meanwhile: it is now wanted otherwise, and the wait ended
    /// there. For a move, also a machine found on a third worker with nothing under way: it was moved on from where
    /// it went, or placed again, before a read saw it land.
    Overtaken(Machine),
}

impl Arrival {
    /// The machine as the wait left it, however it ended.
    #[must_use]
    pub fn machine(&self) -> &Machine {
        match self {
            Self::Arrived(machine) | Self::CalledOff { machine, .. } | Self::Overtaken(machine) => {
                machine
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Until {
    Phase(Phase),
    /// A move as its answer said it: from the worker the machine was on, to the one it was going to; either `None`
    /// only when the answer did not say.
    Moved {
        from: Option<NodeName>,
        to: Option<NodeName>,
    },
}

/// A call that waits until the machine is where it was asked to be: `.await` it for the [`Arrival`].
///
/// It follows the cluster's events from before the call is made, so that nothing is missed, and reads the machine
/// once the call is made and again whenever an event speaks of it. It has no time limit of its own: put one around
/// it with [`tokio::time::timeout`]. Dropping it gives up the wait only, never what was asked: that was asked before
/// the wait began.
///
/// ```no_run
/// # async fn example(client: virtax::Client, id: virtax::MachineId) -> Result<(), Box<dyn std::error::Error>> {
/// use std::time::Duration;
/// use virtax::Arrival;
///
/// match tokio::time::timeout(Duration::from_secs(120), client.machine(&id).wake().wait()).await?? {
///     Arrival::Arrived(machine) => println!("running on {:?}", machine.on),
///     Arrival::CalledOff { why, .. } => println!("not woken: {why}"),
///     Arrival::Overtaken(machine) => println!("now wanted {}", machine.wanted),
/// }
/// # Ok(())
/// # }
/// ```
#[must_use = "nothing is asked until this is awaited"]
pub struct Arriving(Pin<Box<dyn Future<Output = Result<Arrival, Error>> + Send>>);

impl fmt::Debug for Arriving {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Arriving")
    }
}

impl Future for Arriving {
    type Output = Result<Arrival, Error>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.0.as_mut().poll(cx)
    }
}

impl Arriving {
    pub(crate) fn refused(refused: Error) -> Self {
        Self(Box::pin(std::future::ready(Err(refused))))
    }

    pub(crate) fn new(
        client: Client,
        machine: Option<MachineId>,
        until: Until,
        asked: Option<Doing>,
        ask: impl Future<Output = Result<MachineId, Error>> + Send + 'static,
    ) -> Self {
        Self(Box::pin(arrive(client, machine, until, asked, ask)))
    }

    /// A move, waited for until the machine is on the worker the move's answer says it is going to.
    pub(crate) fn moving(
        client: Client,
        machine: MachineId,
        ask: impl Future<Output = Result<(Option<NodeName>, Option<NodeName>), Error>> + Send + 'static,
    ) -> Self {
        Self(Box::pin(async move {
            let mut events = Following::start(&client, Some(machine.clone())).await?;
            let (from, to) = ask.await?;
            settle(
                &client,
                &mut events,
                &machine,
                &Until::Moved { from, to },
                Some(Doing::Move),
            )
            .await
        }))
    }
}

async fn arrive(
    client: Client,
    machine: Option<MachineId>,
    until: Until,
    asked: Option<Doing>,
    ask: impl Future<Output = Result<MachineId, Error>> + Send,
) -> Result<Arrival, Error> {
    let mut events = Following::start(&client, machine).await?;
    let machine = ask.await?;
    events.of(machine.clone());
    settle(&client, &mut events, &machine, &until, asked).await
}

async fn settle(
    client: &Client,
    events: &mut Following,
    machine: &MachineId,
    until: &Until,
    asked: Option<Doing>,
) -> Result<Arrival, Error> {
    loop {
        let now = client.machines().get(machine).await?;
        if let Some(arrival) = judged(now, until, asked) {
            return Ok(arrival);
        }
        events.next(client).await?;
    }
}

/// Whether a read shows the move to `to` landed, whatever is asked of the machine afterwards: on `to` and no longer
/// arriving there, so the move can no longer be undone; or arriving elsewhere from `to`, which it can only be once it
/// had landed there.
fn landed(now: &Machine, to: &NodeName) -> bool {
    (now.on.as_ref() == Some(to) && now.arriving.is_none()) || now.arriving.as_ref() == Some(to)
}

/// A move's landing is judged before any call-off: a call-off that stands with the machine landed is a later
/// operation's, or this move's own before the worker it went to said it runs the machine there. While the machine is
/// still arriving where it went, nothing is decided, and a call-off ends the wait only once it is brought back.
fn judged(now: Machine, until: &Until, asked: Option<Doing>) -> Option<Arrival> {
    let arriving_there = match until {
        Until::Moved { to: Some(to), .. } if landed(&now, to) => {
            return Some(Arrival::Arrived(now));
        }
        Until::Moved { to: Some(to), .. } => now.on.as_ref() == Some(to),
        _ => false,
    };
    if let Some(off) = &now.called_off
        && Some(off.doing) == asked
        && !arriving_there
    {
        let (doing, why) = (off.doing, off.why.clone());
        return Some(Arrival::CalledOff {
            machine: now,
            doing,
            why,
        });
    }
    match until {
        Until::Phase(phase) if now.wanted != *phase => Some(Arrival::Overtaken(now)),
        Until::Phase(phase) if now.phase == *phase => Some(Arrival::Arrived(now)),
        Until::Phase(_) => None,
        Until::Moved { .. } if !matches!(now.wanted, Phase::Running | Phase::Paused) => {
            Some(Arrival::Overtaken(now))
        }
        Until::Moved { from, to: Some(to) } if settled_elsewhere(&now, to) => match from {
            Some(from) if now.on.as_ref() == Some(from) => {
                let why = format!("the move was undone: the machine is on {from} again");
                Some(Arrival::CalledOff {
                    machine: now,
                    doing: Doing::Move,
                    why,
                })
            }
            _ => Some(Arrival::Overtaken(now)),
        },
        Until::Moved { to: None, .. }
            if now.moving.is_none()
                && now.arriving.is_none()
                && matches!(now.phase, Phase::Running | Phase::Paused) =>
        {
            Some(Arrival::Arrived(now))
        }
        Until::Moved { .. } => None,
    }
}

/// A move over without the machine on the worker it was going to: on a worker, with nothing under way, nothing
/// arriving and no call-off recorded, yet not on `to`. Back on the worker it was on when the move was asked, the move
/// was undone by a bring-back no call-off records, as a cluster below rules 9 leaves it. On a third worker it moved on
/// from there, or was placed again, before a read saw it land. The move's answer had it moving, and it stays so until
/// the switch or a call-off, so no read after the answer shows this before the move was tried.
fn settled_elsewhere(now: &Machine, to: &NodeName) -> bool {
    now.on.is_some()
        && now.on.as_ref() != Some(to)
        && now.moving.is_none()
        && now.arriving.is_none()
}

const STARTED_WITHIN: Duration = Duration::from_millis(250);

type Opened = Result<Streaming<cluster_api::Event>, tonic::Status>;

enum Events {
    Opening(JoinHandle<Opened>),
    Open(Box<Streaming<cluster_api::Event>>),
}

/// The cluster's events about one machine, or about every machine until the one asked for is known: a machine being
/// made has no id before it is made.
struct Following {
    machine: Option<MachineId>,
    events: Events,
    last: Option<u64>,
}

enum Next {
    About,
    Removed,
}

impl Following {
    async fn start(client: &Client, machine: Option<MachineId>) -> Result<Self, Error> {
        let mut cluster = client.services.cluster.clone();
        let request = cluster_api::EventsRequest {
            after: None,
            follow: Some(true),
            machine: machine.clone().map(String::from),
            node: None,
        };
        let mut opening = tokio::spawn(async move {
            cluster
                .events(request)
                .await
                .map(tonic::Response::into_inner)
        });
        let events = match tokio::time::timeout(STARTED_WITHIN, &mut opening).await {
            Ok(Ok(opened)) => Events::Open(Box::new(opened?)),
            Ok(Err(stopped)) => {
                return Err(Error::Transport(crate::Transport::Broken {
                    source: Box::new(stopped),
                }));
            }
            Err(_) => Events::Opening(opening),
        };
        Ok(Self {
            machine,
            events,
            last: None,
        })
    }

    fn of(&mut self, machine: MachineId) {
        self.machine = Some(machine);
    }

    async fn reopen(&mut self, client: &Client) -> Result<(), Error> {
        let request = cluster_api::EventsRequest {
            after: self.last,
            follow: Some(true),
            machine: self.machine.clone().map(String::from),
            node: None,
        };
        let opened = client.services.cluster.clone().events(request).await?;
        self.events = Events::Open(Box::new(opened.into_inner()));
        Ok(())
    }

    /// Waits for the next event about the machine. A stream that has just opened, or that had to be followed again,
    /// counts as one: the machine is read again after it, so nothing done in between is missed.
    async fn next(&mut self, client: &Client) -> Result<Next, Error> {
        let events = match &mut self.events {
            Events::Opening(opening) => {
                let opened = opening.await.map_err(|stopped| {
                    Error::Transport(crate::Transport::Broken {
                        source: Box::new(stopped),
                    })
                })?;
                self.events = Events::Open(Box::new(opened?));
                return Ok(Next::About);
            }
            Events::Open(events) => events,
        };
        loop {
            let event = match events.message().await {
                Ok(Some(event)) => event,
                Ok(None) | Err(_) => {
                    self.reopen(client).await?;
                    return Ok(Next::About);
                }
            };
            self.last = Some(event.at);
            let Some(machine) = &self.machine else {
                continue;
            };
            match &event.what {
                Some(What::MachineRemoved(removed)) if removed.machine == machine.as_str() => {
                    return Ok(Next::Removed);
                }
                Some(What::Changed(changed)) if changed.id == machine.as_str() && changed.gone => {
                    return Ok(Next::Removed);
                }
                Some(what) if about(what, machine) => return Ok(Next::About),
                _ => {}
            }
        }
    }
}

fn about(what: &What, machine: &MachineId) -> bool {
    let id = machine.as_str();
    match what {
        What::MachineCreated(one) => one.machine == id,
        What::MachinePhase(one) => one.machine == id,
        What::MachineMoved(one) => one.machine == id,
        What::MachineCalledOff(one) => one.machine == id,
        What::Changed(one) => one.id == id,
        _ => false,
    }
}

/// A machine as it changes: [`MachineHandle::watch`](crate::MachineHandle::watch). Read it with
/// [`next`](Self::next), or as a [`Stream`](https://docs.rs/futures-core/latest/futures_core/stream/trait.Stream.html).
#[derive(Debug)]
#[must_use = "a watch does nothing unless it is read"]
pub struct Watch {
    changes: mpsc::Receiver<Result<Machine, Error>>,
}

impl Watch {
    pub(crate) fn start(client: Client, machine: MachineId) -> Self {
        let (tell, changes) = mpsc::channel(8);
        tokio::spawn(async move {
            let mut events = match Following::start(&client, Some(machine.clone())).await {
                Ok(events) => events,
                Err(failed) => {
                    let _ = tell.send(Err(failed)).await;
                    return;
                }
            };
            let mut given: Option<Machine> = None;
            loop {
                let read = match client.machines().get(&machine).await {
                    Err(Error::Missing(Missing::NoSuchMachine { .. })) => return,
                    read => read,
                };
                match read {
                    Ok(now) if given.as_ref() == Some(&now) => {}
                    Ok(now) => {
                        given = Some(now.clone());
                        if tell.send(Ok(now)).await.is_err() {
                            return;
                        }
                    }
                    Err(failed) => {
                        let _ = tell.send(Err(failed)).await;
                        return;
                    }
                }
                match events.next(&client).await {
                    Ok(Next::About) => {}
                    Ok(Next::Removed) => return,
                    Err(failed) => {
                        let _ = tell.send(Err(failed)).await;
                        return;
                    }
                }
            }
        });
        Self { changes }
    }

    /// The machine as it is the next time something of it changes; none once it has been removed. An event that
    /// changes nothing of the machine gives nothing. A failure ends the watch after it is given.
    pub async fn next(&mut self) -> Option<Result<Machine, Error>> {
        self.changes.recv().await
    }
}

impl tokio_stream::Stream for Watch {
    type Item = Result<Machine, Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.changes.poll_recv(cx)
    }
}
