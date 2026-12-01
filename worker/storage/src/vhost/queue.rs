use std::os::fd::AsRawFd;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use virtio_queue::desc::split::Descriptor;
use virtio_queue::{Queue, QueueT};
use vm_memory::GuestMemoryMmap;
use vmm_sys_util::eventfd::{EFD_NONBLOCK, EventFd};

use super::Block;
use super::request::{self, ID_BYTES, Order};
use super::room::{Gate, Waiting};
use super::workers::Workers;

pub type Call = Arc<Mutex<Option<EventFd>>>;

pub struct Serving<B> {
    pub disk: Arc<B>,
    pub id: [u8; ID_BYTES],
    pub memory: Arc<GuestMemoryMmap>,
    pub workers: Arc<Workers>,
    pub gate: Arc<Gate>,
}

struct Shared<B> {
    index: usize,
    serving: Serving<B>,
    queue: Mutex<Queue>,
    call: Call,
    in_flight: Mutex<usize>,
    settled: Condvar,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<B: Block> Shared<B> {
    fn answer(&self, head: u16, written: u32) {
        let memory = self.serving.memory.as_ref();
        {
            let mut queue = locked(&self.queue);
            if let Err(error) = queue.add_used(memory, head, written) {
                tracing::warn!(queue = self.index, %error, "cannot answer a request");
            }
            match queue.needs_notification(memory) {
                Ok(false) => {}
                Ok(true) | Err(_) => {
                    if let Some(call) = locked(&self.call).as_ref()
                        && let Err(error) = call.write(1)
                    {
                        tracing::warn!(queue = self.index, %error, "cannot call the frontend");
                    }
                }
            }
        }
        self.settle_one();
    }

    fn settle_one(&self) {
        let mut in_flight = locked(&self.in_flight);
        *in_flight -= 1;
        if *in_flight == 0 {
            self.settled.notify_all();
        }
    }

    fn carry_out(
        self: &Arc<Self>,
        head: u16,
        descriptors: Vec<Descriptor>,
        done: Option<Box<dyn FnOnce() + Send>>,
    ) {
        let shared = self.clone();
        self.serving.workers.run(move || {
            let serving = &shared.serving;
            let answer = request::handle(
                serving.memory.as_ref(),
                serving.disk.as_ref(),
                &serving.id,
                &descriptors,
            );
            shared.answer(head, answer.written);
            if let Some(done) = done {
                done();
            }
        });
    }

    fn take(self: &Arc<Self>) -> Result<bool, virtio_queue::Error> {
        let memory = self.serving.memory.as_ref();
        let mut taken: Vec<(u16, Vec<Descriptor>)> = Vec::new();
        let more = {
            let mut queue = locked(&self.queue);
            queue.disable_notification(memory)?;
            while let Some(chain) = queue.pop_descriptor_chain(memory) {
                taken.push((chain.head_index(), chain.collect()));
            }
            queue.enable_notification(memory)?
        };
        *locked(&self.in_flight) += taken.len();
        for (head, descriptors) in taken {
            match request::order(memory, &descriptors) {
                Order::Goes => self.carry_out(head, descriptors, None),
                Order::Changes { flush } => {
                    let waiting = Box::new(Held {
                        shared: self.clone(),
                        head,
                        descriptors,
                        flush,
                    });
                    if let Some(now) = self.serving.gate.admit(waiting) {
                        now.go(Box::new(|| {}));
                    }
                }
            }
        }
        Ok(more)
    }

    fn settle(&self) {
        let mut in_flight = locked(&self.in_flight);
        while *in_flight > 0 {
            in_flight = self
                .settled
                .wait(in_flight)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

struct Held<B> {
    shared: Arc<Shared<B>>,
    head: u16,
    descriptors: Vec<Descriptor>,
    flush: bool,
}

impl<B: Block> Waiting for Held<B> {
    fn flush(&self) -> bool {
        self.flush
    }

    fn go(self: Box<Self>, done: Box<dyn FnOnce() + Send>) {
        let Self {
            shared,
            head,
            descriptors,
            ..
        } = *self;
        shared.carry_out(head, descriptors, Some(done));
    }

    fn drop_unanswered(self: Box<Self>) {
        self.shared.settle_one();
    }
}

pub struct Running {
    stop: EventFd,
    thread: JoinHandle<u16>,
}

impl Running {
    pub fn start<B: Block>(
        index: usize,
        queue: Queue,
        kick: EventFd,
        call: Call,
        serving: Serving<B>,
    ) -> std::io::Result<Self> {
        let stop = EventFd::new(EFD_NONBLOCK)?;
        let shared = Arc::new(Shared {
            index,
            serving,
            queue: Mutex::new(queue),
            call,
            in_flight: Mutex::new(0),
            settled: Condvar::new(),
        });
        let stopping = stop.try_clone()?;
        let thread = std::thread::Builder::new()
            .name(format!("virtax-blk-q{index}"))
            .spawn(move || run(&shared, &kick, &stopping))?;
        Ok(Self { stop, thread })
    }

    pub fn stop(self) -> u16 {
        if let Err(error) = self.stop.write(1) {
            tracing::error!(%error, "cannot stop a queue");
        }
        self.thread.join().unwrap_or_else(|_| {
            tracing::error!("a queue's thread panicked");
            0
        })
    }
}

fn run<B: Block>(shared: &Arc<Shared<B>>, kick: &EventFd, stop: &EventFd) -> u16 {
    let mut ready = true;
    loop {
        while ready {
            match shared.take() {
                Ok(more) => ready = more,
                Err(error) => {
                    tracing::warn!(queue = shared.index, %error, "the queue is broken");
                    ready = false;
                }
            }
        }
        let mut polled = [
            libc::pollfd {
                fd: kick.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: stop.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: polled is an array of two pollfd that outlives the call.
        let polling = unsafe { libc::poll(polled.as_mut_ptr(), 2, -1) };
        if polling < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            tracing::error!(queue = shared.index, "cannot wait for the queue");
            break;
        }
        if polled[1].revents != 0 {
            break;
        }
        if polled[0].revents != 0 {
            let _ = kick.read();
            ready = true;
        }
    }
    shared.settle();
    locked(&shared.queue).next_avail()
}
