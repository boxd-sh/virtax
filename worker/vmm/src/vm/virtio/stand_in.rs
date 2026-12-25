//! A device that stands in for one a machine's state has and its record no
//! longer does, as a state kept by a build before while the device's unplug
//! was still under way: it takes the device's place in the state, as the
//! guest knew it, and does nothing until the worker takes it away. A block
//! fails every request; a net carries nothing, and answers its driver's
//! commands so that the driver never waits on them.

use std::os::fd::AsRawFd;
use std::thread::JoinHandle;

use anyhow::Context;
use virtio_queue::{Queue, QueueT};
use vm_memory::{Bytes, GuestMemoryMmap};

use super::ring::{self, Stop};
use super::{Activation, Active, Backend, Ending, Interrupt, Position, Positions, VERSION_1};
use crate::proto::saved;

const QUEUE_SIZE: u16 = 256;
/// The net's driver has a queue for its commands, the last of its queues.
const CONTROL_QUEUE: u64 = 1 << 17;
/// What a block answers each request with: an I/O error.
const FAILED: u8 = 1;
/// What a net answers each command of its driver with: done.
const DONE: u8 = 0;

/// What a queue of the stand-in does with what its driver puts on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// A block's request: answered failed.
    Fails,
    /// A net's command: answered done, and nothing done.
    Answers,
    /// A packet a net sends: taken, and sent nowhere.
    Drops,
    /// A buffer a net receives into: kept, and never filled.
    Keeps,
}

struct Worker {
    index: usize,
    stop: Stop,
    thread: JoinHandle<Queue>,
}

pub struct StandIn {
    kind: saved::Kind,
    features: u64,
    queues: u16,
    queue_size: u16,
    config: Vec<u8>,
    workers: Vec<Worker>,
}

impl StandIn {
    /// One for `device` as the state has it: offering what its driver took,
    /// with its queues and its configuration.
    pub fn of(device: &saved::Device) -> anyhow::Result<Self> {
        let kind = device.kind();
        anyhow::ensure!(
            matches!(kind, saved::Kind::Block | saved::Kind::Net),
            "nothing stands in for the {kind:?} {}",
            device.name
        );
        let transport = device
            .transport
            .as_ref()
            .with_context(|| format!("the state of {} has no transport", device.name))?;
        let queue_size = transport
            .queues
            .iter()
            .filter_map(|queue| u16::try_from(queue.size).ok())
            .max()
            .filter(|size| *size > 0)
            .unwrap_or(QUEUE_SIZE);
        Ok(Self {
            kind,
            features: transport.driver_features | VERSION_1,
            queues: u16::try_from(transport.queues.len())
                .context("the state's device has too many queues")?,
            queue_size,
            config: device.device_config.clone(),
            workers: Vec::new(),
        })
    }

    fn role(&self, index: usize) -> Role {
        match self.kind {
            saved::Kind::Net
                if self.features & CONTROL_QUEUE != 0 && index + 1 == usize::from(self.queues) =>
            {
                Role::Answers
            }
            saved::Kind::Net if index % 2 == 1 => Role::Drops,
            saved::Kind::Net => Role::Keeps,
            _ => Role::Fails,
        }
    }
}

impl Backend for StandIn {
    fn id(&self) -> u16 {
        match self.kind {
            saved::Kind::Net => 1,
            _ => 2,
        }
    }

    fn class(&self) -> u32 {
        match self.kind {
            saved::Kind::Net => 0x02_00_00,
            _ => 0x01_80_00,
        }
    }

    fn features(&self) -> u64 {
        self.features
    }

    fn queues(&self) -> u16 {
        self.queues
    }

    fn queue_size(&self) -> u16 {
        self.queue_size
    }

    fn read_config(&self, offset: u64, data: &mut [u8]) {
        for (index, byte) in data.iter_mut().enumerate() {
            *byte = usize::try_from(offset)
                .ok()
                .and_then(|offset| self.config.get(offset + index))
                .copied()
                .unwrap_or(0);
        }
    }

    fn activate(&mut self, activation: Activation) -> anyhow::Result<()> {
        self.reset().end();
        for (index, active) in activation.queues.into_iter().enumerate() {
            let Some(active) = active else {
                continue;
            };
            let stop = Stop::new()?;
            let serving = Serving {
                memory: activation.memory.clone(),
                role: self.role(index),
                stop: stop.clone(),
                active,
            };
            let thread = std::thread::Builder::new()
                .name("virtax-stand-in".into())
                .spawn(move || serving.run())?;
            self.workers.push(Worker {
                index,
                stop,
                thread,
            });
        }
        Ok(())
    }

    fn quiesce(&mut self) -> anyhow::Result<Positions> {
        let mut positions = vec![None; usize::from(self.queues)];
        for worker in self.workers.drain(..) {
            worker.stop.set();
            let queue = worker
                .thread
                .join()
                .map_err(|_| anyhow::anyhow!("a stand-in queue's thread panicked"))?;
            if let Some(position) = positions.get_mut(worker.index) {
                *position = Some(Position::of(&queue));
            }
        }
        Ok(positions)
    }

    fn reset(&mut self) -> Ending {
        let mut ending = Ending::default();
        for worker in self.workers.drain(..) {
            worker.stop.set();
            ending.join(worker.thread);
        }
        ending
    }
}

impl Drop for StandIn {
    fn drop(&mut self) {
        self.reset().end();
    }
}

struct Serving {
    memory: GuestMemoryMmap,
    role: Role,
    stop: Stop,
    active: Active,
}

impl Serving {
    fn run(mut self) -> Queue {
        if let Err(error) = self.serve() {
            tracing::warn!(%error, "a stand-in queue failed");
        }
        loop {
            let mut polled = [
                libc::pollfd {
                    fd: self.active.kick.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: self.stop.fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            // SAFETY: polled is a valid array of two pollfd that outlives the call.
            let ready = unsafe { libc::poll(polled.as_mut_ptr(), 2, -1) };
            if ready < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            if polled[1].revents != 0 {
                break;
            }
            if polled[0].revents != 0 {
                let _ = self.active.kick.read();
                if let Err(error) = self.serve() {
                    tracing::warn!(%error, "a stand-in queue failed");
                    break;
                }
            }
        }
        self.active.queue
    }

    fn serve(&mut self) -> Result<(), virtio_queue::Error> {
        if self.role == Role::Keeps {
            return Ok(());
        }
        let memory = &self.memory;
        let queue: &mut Queue = &mut self.active.queue;
        loop {
            queue.disable_notification(memory)?;
            if !ring::reachable(queue, memory) {
                return Ok(());
            }
            let mut pass = ring::Pass::new(&self.stop);
            while let Some(chain) = pass.next(queue, memory) {
                let head = chain.head_index();
                let Some(descriptors) = ring::parts(chain, queue.size()) else {
                    ring::wrong(
                        queue,
                        "a request links more parts than the queue has places",
                    );
                    return Ok(());
                };
                let answer = match self.role {
                    Role::Fails => Some(FAILED),
                    Role::Answers => Some(DONE),
                    Role::Drops | Role::Keeps => None,
                };
                let written = match (answer, descriptors.last()) {
                    (Some(answer), Some(last)) if last.is_write_only() => {
                        match memory.write_obj(answer, last.addr()) {
                            Ok(()) => 1,
                            Err(_) => 0,
                        }
                    }
                    _ => 0,
                };
                queue.add_used(memory, head, written)?;
            }
            if self.stop.is_set() {
                break;
            }
            if !queue.enable_notification(memory)? {
                break;
            }
        }
        if queue.needs_notification(memory)? {
            notify(&self.active.interrupt);
        }
        Ok(())
    }
}

fn notify(interrupt: &Interrupt) {
    interrupt.trigger();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(kind: saved::Kind, queues: usize, features: u64) -> saved::Device {
        saved::Device {
            kind: kind.into(),
            name: String::from("data"),
            transport: Some(saved::Transport {
                driver_features: features,
                queues: (0..queues)
                    .map(|_| saved::Queue {
                        size: 128,
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            }),
            device_config: vec![7, 0, 0, 0, 0, 0, 0, 0],
            ..Default::default()
        }
    }

    #[test]
    fn a_stand_in_offers_what_its_driver_took_with_its_queues_and_configuration() {
        let block = StandIn::of(&device(saved::Kind::Block, 2, 1 << 9)).unwrap();
        assert_eq!(
            (
                block.id(),
                block.features(),
                block.queues(),
                block.queue_size()
            ),
            (2, (1 << 9) | VERSION_1, 2, 128)
        );
        let mut config = [0u8; 8];
        block.read_config(0, &mut config);
        assert_eq!(config, [7, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!((block.role(0), block.role(1)), (Role::Fails, Role::Fails));
    }

    #[test]
    fn a_stand_in_net_keeps_its_receive_queues_drops_what_it_sends_and_answers_commands() {
        let net = StandIn::of(&device(saved::Kind::Net, 5, CONTROL_QUEUE)).unwrap();
        assert_eq!(net.id(), 1);
        assert_eq!(
            (0..5).map(|index| net.role(index)).collect::<Vec<_>>(),
            [
                Role::Keeps,
                Role::Drops,
                Role::Keeps,
                Role::Drops,
                Role::Answers
            ]
        );
        let plain = StandIn::of(&device(saved::Kind::Net, 2, 0)).unwrap();
        assert_eq!((plain.role(0), plain.role(1)), (Role::Keeps, Role::Drops));
    }

    #[test]
    fn nothing_stands_in_for_a_device_of_another_kind() {
        assert!(StandIn::of(&device(saved::Kind::Vsock, 3, 0)).is_err());
    }
}
