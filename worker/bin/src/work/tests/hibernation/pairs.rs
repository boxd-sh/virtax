//! Every pair of operations that can meet on one machine: the first is asked,
//! and the second either at once, while the first is under way, or the
//! instant the first is carried out. Whatever the cluster lets through, the
//! machine settles in a phase the spec allows, with its memory when it is
//! hibernated, and no point of it is left behind.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Hibernate,
    Wake,
    Pause,
    Resume,
    Stop,
    Start,
    Capture,
    Remove,
}

const OPS: [Op; 8] = [
    Op::Hibernate,
    Op::Wake,
    Op::Pause,
    Op::Resume,
    Op::Stop,
    Op::Start,
    Op::Capture,
    Op::Remove,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum When {
    UnderWay,
    Ended,
}

impl Op {
    /// The phase the machine is brought to before the operation is asked.
    fn from(self) -> model::Phase {
        match self {
            Op::Hibernate | Op::Pause | Op::Stop | Op::Capture => model::Phase::Running,
            Op::Wake => model::Phase::Hibernated,
            Op::Resume => model::Phase::Paused,
            Op::Start | Op::Remove => model::Phase::Stopped,
        }
    }

    /// The phase the operation leaves the machine in once carried out, if it
    /// moves it.
    fn to(self) -> Option<model::Phase> {
        match self {
            Op::Hibernate => Some(model::Phase::Hibernated),
            Op::Wake | Op::Resume | Op::Start => Some(model::Phase::Running),
            Op::Pause => Some(model::Phase::Paused),
            Op::Stop => Some(model::Phase::Stopped),
            Op::Capture | Op::Remove => None,
        }
    }
}

impl Staged {
    async fn try_propose(&self, proposed: cluster::change::Change) -> Result<(), String> {
        let proposed = change(proposed);
        tokio::time::timeout(PATIENCE, async {
            loop {
                match self.control.proposer().propose(proposed.clone()).await {
                    Ok((_, Some(virtax_cluster::apply::Outcome::Refused(refusal)))) => {
                        return Err(refusal.reason);
                    }
                    Ok((_, _)) => return Ok(()),
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                }
            }
        })
        .await
        .unwrap_or_else(|_| Err(String::from("not agreed in time")))
    }

    fn boot_disk(&self, machine: &str) -> Option<String> {
        self.placed(machine)?
            .shape?
            .devices
            .into_iter()
            .find_map(|device| match device.kind? {
                model::device::Kind::Block(block) => Some(block.name),
                _ => None,
            })
    }

    async fn ask(&self, machine: &str, op: Op, round: &str) -> Result<(), String> {
        use cluster::change::Change as C;
        let machine_id = String::from(machine);
        let change = match op {
            Op::Hibernate => C::HibernateMachine(cluster::HibernateMachine {
                machine: machine_id,
            }),
            Op::Wake => C::WakeMachine(cluster::WakeMachine {
                machine: machine_id,
                on: String::new(),
            }),
            Op::Pause => C::PauseMachine(cluster::PauseMachine {
                machine: machine_id,
            }),
            Op::Resume => C::ResumeMachine(cluster::ResumeMachine {
                machine: machine_id,
            }),
            Op::Stop => C::StopMachine(cluster::StopMachine {
                machine: machine_id,
                force: true,
                grace: 0,
            }),
            Op::Start => C::StartMachine(cluster::StartMachine {
                machine: machine_id,
                on: String::new(),
            }),
            Op::Capture => C::CaptureMachine(cluster::CaptureMachine {
                machine: machine_id,
                point: format!("pnt-{round}"),
                made: None,
                described: None,
                disks: self
                    .boot_disk(machine)
                    .into_iter()
                    .map(|name| cluster::CapturedDisk {
                        name,
                        disk: format!("dsk-{round}-copy"),
                        live: format!("lyr-{round}-copy"),
                    })
                    .collect(),
            }),
            Op::Remove => C::RemoveMachine(cluster::RemoveMachine {
                machine: machine_id,
            }),
        };
        self.try_propose(change).await
    }

    /// Brings `machine` to `phase` by the plain operations, one at a time.
    async fn bring_to(
        &self,
        machine: &str,
        phase: model::Phase,
        round: &str,
    ) -> Result<(), String> {
        use model::Phase as P;
        for _ in 0..4 {
            let now = self
                .placed(machine)
                .map(|placed| placed.phase())
                .ok_or_else(|| format!("{machine} is gone"))?;
            if now == phase {
                return Ok(());
            }
            let op = match (now, phase) {
                (P::Running, P::Hibernated) => Op::Hibernate,
                (P::Running, P::Paused) => Op::Pause,
                (P::Running | P::Paused, P::Stopped) => Op::Stop,
                (P::Paused, _) => Op::Resume,
                (P::Hibernated, _) => Op::Wake,
                (P::Stopped, _) => Op::Start,
                (P::Running, P::Running) => return Ok(()),
            };
            self.ask(machine, op, round).await?;
            self.settle(machine).await?;
        }
        Err(format!("{machine} does not reach {phase:?}"))
    }

    /// Waits until `machine` is in the phase it is wanted in, and stays so a
    /// moment; says which phase, or that it is gone.
    async fn settle(&self, machine: &str) -> Result<Option<model::Phase>, String> {
        let mut since = None;
        let settled = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                match self.placed(machine) {
                    None => return None,
                    Some(placed) if placed.phase() == placed.wanted() => {
                        let at = *since.get_or_insert_with(std::time::Instant::now);
                        if at.elapsed() > Duration::from_millis(300) {
                            return Some(placed.phase());
                        }
                    }
                    Some(_) => since = None,
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        settled.map_err(|_| {
            let placed = self.placed(machine);
            format!(
                "{machine} never settles: {:?} wanted {:?}, its worker says {:?}",
                placed.as_ref().map(cluster::Placed::phase),
                placed.as_ref().map(cluster::Placed::wanted),
                worker_says(machine)
            )
        })
    }

    /// What is wrong with `machine` once it has settled in `phase`.
    async fn check(&self, machine: &str, phase: Option<model::Phase>) -> Result<(), String> {
        let (_, agreed) = self.control.repository().agreed();
        let points: BTreeSet<&str> = agreed
            .points
            .iter()
            .map(|point| point.id.as_str())
            .collect();
        let from = self.placed(machine).and_then(|placed| placed.from);
        let left: Vec<&str> = agreed
            .taken
            .iter()
            .filter(|taken| taken.machine == machine)
            .map(|taken| taken.point.as_str())
            .filter(|point| !points.contains(point) && from.as_deref() != Some(*point))
            .collect();
        if !left.is_empty() {
            return Err(format!(
                "{machine} in {phase:?} leaves points behind: {left:?}"
            ));
        }
        if phase == Some(model::Phase::Hibernated) {
            if from.is_none() {
                return Err(format!(
                    "{machine} is hibernated with no point to wake from"
                ));
            }
            let restored = self.states.restored_of(machine).len();
            let hibernated_with = self.states.last(machine);
            self.ask(machine, Op::Wake, "check").await?;
            match self.settle(machine).await? {
                Some(model::Phase::Running) => {}
                other => return Err(format!("{machine} woken ends {other:?}")),
            }
            let restored_now = self.states.restored_of(machine);
            if restored_now.len() != restored + 1 || restored_now.last() != hibernated_with.as_ref()
            {
                return Err(format!("{machine} woke without the last state saved of it"));
            }
            let wrong = self.memories.wrong();
            if !wrong.is_empty() {
                return Err(format!("{machine} woke with other memory: {wrong:?}"));
            }
        }
        Ok(())
    }

    /// One pair on a machine of its own: what goes wrong, if anything.
    async fn pair(&self, first: Op, second: Op, when: When, n: usize) -> Result<String, String> {
        let machine = format!("mch-pair-{n}");
        let round = format!("{n}");
        self.machine(&machine, SMALL).await;
        self.bring_to(&machine, first.from(), &round).await?;
        let asked_first = self.ask(&machine, first, &round).await;
        if when == When::Ended {
            match first.to() {
                Some(to) if asked_first.is_ok() => {
                    let reached = tokio::time::timeout(Duration::from_secs(30), async {
                        while self
                            .placed(&machine)
                            .is_some_and(|placed| placed.phase() != to)
                        {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                    })
                    .await;
                    if reached.is_err() {
                        return Err(format!("{first:?} never carried out"));
                    }
                }
                _ => {}
            }
        }
        let asked_second = self.ask(&machine, second, &round).await;
        let phase = self.settle(&machine).await?;
        self.check(&machine, phase).await?;
        Ok(format!(
            "{first:?} {} then {second:?} {}: {phase:?}",
            if asked_first.is_ok() { "ok" } else { "refused" },
            if asked_second.is_ok() {
                "ok"
            } else {
                "refused"
            },
        ))
    }
}

async fn every_pair(place: u8, when: When, of: &[Op]) {
    let staged = Staged::up(place).await;
    let mut failed = Vec::new();
    let mut n = usize::from(place) * 1000;
    for first in of {
        for second in OPS {
            n += 1;
            match staged.pair(*first, second, when, n).await {
                Ok(seen) => tracing::warn!("PAIR {when:?} {seen}"),
                Err(why) => {
                    tracing::error!("PAIR FAILED {when:?} {first:?} then {second:?}: {why}");
                    failed.push(format!("{first:?} then {second:?} ({when:?}): {why}"));
                }
            }
        }
    }
    staged.down().await;
    assert!(failed.is_empty(), "pairs that fail:\n{}", failed.join("\n"));
}

#[tokio::test(flavor = "multi_thread")]
async fn every_pair_from_a_running_machine_asked_while_the_first_is_under_way() {
    every_pair(
        20,
        When::UnderWay,
        &[Op::Hibernate, Op::Pause, Op::Stop, Op::Capture],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn every_pair_from_a_resting_machine_asked_while_the_first_is_under_way() {
    every_pair(
        21,
        When::UnderWay,
        &[Op::Wake, Op::Resume, Op::Start, Op::Remove],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn every_pair_from_a_running_machine_asked_the_instant_the_first_is_done() {
    every_pair(
        22,
        When::Ended,
        &[Op::Hibernate, Op::Pause, Op::Stop, Op::Capture],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn every_pair_from_a_resting_machine_asked_the_instant_the_first_is_done() {
    every_pair(
        23,
        When::Ended,
        &[Op::Wake, Op::Resume, Op::Start, Op::Remove],
    )
    .await;
}
