use std::cell::Cell;
use std::os::unix::thread::JoinHandleExt;
use std::ptr::null_mut;
use std::sync::{Arc, Condvar, Mutex, Once};
use std::thread::JoinHandle;
use std::time::Duration;

use kvm_bindings::kvm_run;
use kvm_ioctls::{VcpuExit, VcpuFd};
use tokio::sync::mpsc::UnboundedSender;

use super::Ending;
use super::bus::{Bus, lock};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wanted {
    Run,
    Pause,
    Stop,
}

struct GateState {
    wanted: Wanted,
    parked: usize,
}

pub struct Gate {
    state: Mutex<GateState>,
    changed: Condvar,
}

impl Gate {
    pub fn new(wanted: Wanted) -> Self {
        Self {
            state: Mutex::new(GateState { wanted, parked: 0 }),
            changed: Condvar::new(),
        }
    }

    pub fn set(&self, wanted: Wanted) {
        lock(&self.state).wanted = wanted;
        self.changed.notify_all();
    }

    fn wanted(&self) -> Wanted {
        lock(&self.state).wanted
    }

    fn park(&self) -> Wanted {
        let mut state = lock(&self.state);
        state.parked += 1;
        self.changed.notify_all();
        while state.wanted == Wanted::Pause {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        state.parked -= 1;
        self.changed.notify_all();
        state.wanted
    }

    fn all_parked(&self, count: usize, patience: Duration) -> bool {
        let state = lock(&self.state);
        let (state, _) = self
            .changed
            .wait_timeout_while(state, patience, |state| {
                state.wanted == Wanted::Pause && state.parked < count
            })
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.parked >= count
    }
}

thread_local! {
    static RUN: Cell<*mut kvm_run> = const { Cell::new(null_mut()) };
}

extern "C" fn kicked(_: libc::c_int) {
    RUN.with(|run| {
        let run = run.get();
        if !run.is_null() {
            // SAFETY: the pointer is this thread's own mapping of its vcpu's kvm_run, set while the vcpu runs on it.
            unsafe { (*run).immediate_exit = 1 };
        }
    });
}

fn kick_signal() -> libc::c_int {
    libc::SIGRTMIN() + 4
}

fn install() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: a zeroed sigaction is valid, and the handler only writes through a thread-local pointer.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = kicked as *const () as usize;
            libc::sigemptyset(&raw mut action.sa_mask);
            libc::sigaction(kick_signal(), &raw const action, null_mut());
        }
    });
}

pub struct Buses {
    pub ports: Bus,
    pub memory: Bus,
}

pub struct Processor {
    thread: JoinHandle<()>,
}

pub struct Processors {
    gate: Arc<Gate>,
    running: Vec<Processor>,
}

impl Processors {
    pub fn start(
        vcpus: Vec<VcpuFd>,
        buses: Arc<Buses>,
        endings: UnboundedSender<Ending>,
    ) -> std::io::Result<Self> {
        install();
        let gate = Arc::new(Gate::new(Wanted::Run));
        let mut running = Vec::with_capacity(vcpus.len());
        for (id, vcpu) in vcpus.into_iter().enumerate() {
            let gate = gate.clone();
            let buses = buses.clone();
            let endings = endings.clone();
            let thread = std::thread::Builder::new()
                .name(format!("virtax-cpu-{id}"))
                .spawn(move || run(vcpu, &gate, &buses, &endings))?;
            running.push(Processor { thread });
        }
        Ok(Self { gate, running })
    }

    fn kick(&self) {
        for processor in &self.running {
            // SAFETY: the thread has not been joined, so its pthread_t is valid; the signal's handler is installed.
            unsafe { libc::pthread_kill(processor.thread.as_pthread_t(), kick_signal()) };
        }
    }

    pub fn pause(&self) {
        self.gate.set(Wanted::Pause);
        while !self
            .gate
            .all_parked(self.running.len(), Duration::from_millis(20))
        {
            if self.gate.wanted() != Wanted::Pause {
                return;
            }
            self.kick();
        }
    }

    pub fn resume(&self) {
        self.gate.set(Wanted::Run);
    }
}

impl Drop for Processors {
    fn drop(&mut self) {
        self.gate.set(Wanted::Stop);
        for processor in std::mem::take(&mut self.running) {
            while !processor.thread.is_finished() {
                // SAFETY: the thread has not been joined, so its pthread_t is valid; the signal's handler is installed.
                unsafe { libc::pthread_kill(processor.thread.as_pthread_t(), kick_signal()) };
                std::thread::sleep(Duration::from_millis(5));
            }
            let _ = processor.thread.join();
        }
    }
}

fn run(mut vcpu: VcpuFd, gate: &Gate, buses: &Buses, endings: &UnboundedSender<Ending>) {
    RUN.with(|run| run.set(vcpu.get_kvm_run()));
    let ending = loop {
        match gate.wanted() {
            Wanted::Run => {}
            Wanted::Pause => match gate.park() {
                Wanted::Stop => break None,
                _ => continue,
            },
            Wanted::Stop => break None,
        }
        match vcpu.run() {
            Ok(VcpuExit::IoIn(port, data)) => buses.ports.read(u64::from(port), data),
            Ok(VcpuExit::IoOut(port, data)) => buses.ports.write(u64::from(port), data),
            Ok(VcpuExit::MmioRead(address, data)) => buses.memory.read(address, data),
            Ok(VcpuExit::MmioWrite(address, data)) => buses.memory.write(address, data),
            Ok(VcpuExit::Shutdown) => break Some(Ending::Reset),
            Ok(VcpuExit::SystemEvent(kind, _)) => match kind {
                kvm_bindings::KVM_SYSTEM_EVENT_SHUTDOWN => break Some(Ending::PowerOff),
                kvm_bindings::KVM_SYSTEM_EVENT_RESET => break Some(Ending::Reset),
                other => break Some(Ending::Crash(format!("system event {other}"))),
            },
            Ok(VcpuExit::Hlt) => std::thread::yield_now(),
            Ok(VcpuExit::FailEntry(reason, cpu)) => {
                break Some(Ending::Crash(format!(
                    "entry failed on cpu {cpu}: {reason:#x}"
                )));
            }
            Ok(VcpuExit::InternalError) => break Some(Ending::Crash("KVM internal error".into())),
            Ok(other) => tracing::debug!(exit = ?other, "unhandled exit"),
            Err(error) if matches!(error.errno(), libc::EINTR | libc::EAGAIN) => {
                vcpu.set_kvm_immediate_exit(0);
            }
            Err(error) => break Some(Ending::Crash(format!("cannot run a processor: {error}"))),
        }
    };
    RUN.with(|run| run.set(null_mut()));
    tracing::debug!(?ending, "a processor stops");
    if let Some(ending) = ending {
        let _ = endings.send(ending);
    }
}
