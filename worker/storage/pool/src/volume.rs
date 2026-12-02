use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use bytes::Bytes;

use crate::Target;
use crate::class::{Class, Queues};
use crate::command::{Command, Job, Op, Session, Work, completions, lock};
use crate::controller::Controller;
use crate::error::{Fault, PoolError};
use crate::link::{Link, Outcome};
use crate::pdu::NamespaceIdentity;

pub(crate) const QUEUES: u16 = 2;
pub(crate) const DEPTH: u16 = 32;
pub(crate) const LARGEST_COMMAND: u64 = 1 << 20;
pub(crate) const ATTEMPTS: u32 = 5;
pub(crate) const KATO: Duration = Duration::from_secs(30);
const KEEP_ALIVE_EVERY: Duration = Duration::from_millis(2500);
const TICK: Duration = Duration::from_millis(50);
const QUEUE_FAILURES: u32 = 3;
const BACKOFF_FIRST: Duration = Duration::from_millis(100);
const BACKOFF_MOST: Duration = Duration::from_secs(5);
const ZEROES_MOST_BLOCKS: u64 = 1 << 16;
const COMPLETION_THREADS: usize = 4;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Namespace {
    pub nsid: u32,
    pub nguid: [u8; 16],
    pub shift: u8,
    pub size: u64,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Zeroes {
    Command { largest: u64 },
    Written,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    pub transfer: u64,
    pub zeroes: Zeroes,
}

impl Limits {
    pub fn of(controllers: &[&Controller], shift: u8) -> Self {
        let block = 1u64 << shift;
        let floor = |n: u64| (n / block * block).max(block);
        let transfer = controllers
            .iter()
            .filter_map(|c| c.largest_transfer())
            .fold(LARGEST_COMMAND, u64::min);
        let zeroes = match controllers.iter().all(|c| c.identity.writes_zeroes()) {
            true => Zeroes::Command {
                largest: floor(
                    controllers
                        .iter()
                        .map(|c| c.largest_zeroes().unwrap_or(LARGEST_COMMAND))
                        .fold(ZEROES_MOST_BLOCKS << shift, u64::min),
                ),
            },
            false => Zeroes::Written,
        };
        Self {
            transfer: floor(transfer),
            zeroes,
        }
    }
}

struct Lane {
    link: RwLock<Option<Arc<Link>>>,
}

impl Lane {
    fn get(&self) -> Option<Arc<Link>> {
        self.link
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn set(&self, link: Option<Arc<Link>>) -> Option<Arc<Link>> {
        std::mem::replace(
            &mut *self
                .link
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            link,
        )
    }
}

#[derive(Default)]
struct Wake {
    pending: Mutex<bool>,
    signal: Condvar,
}

impl Wake {
    fn notify(&self) {
        *lock(&self.pending) = true;
        self.signal.notify_one();
    }

    fn wait(&self, at_most: Duration) {
        let pending = lock(&self.pending);
        let (mut pending, _) = self
            .signal
            .wait_timeout_while(pending, at_most, |p| !*p)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *pending = false;
    }
}

enum Placed {
    Sent,
    Full(Command),
    Failed(Command, PoolError),
}

pub(crate) struct Shared {
    pub target: Target,
    pub timeout: Duration,
    pub namespace: Namespace,
    size: AtomicU64,
    asked: Mutex<Vec<mpsc::Sender<Result<u64, Fault>>>>,
    pub limits: Limits,
    pub zeroes: Bytes,
    pub completions: mpsc::Sender<Job>,
    lanes: Vec<Lane>,
    next: AtomicUsize,
    backlog: Mutex<Queues<Command>>,
    freed: AtomicU64,
    dirty: Mutex<Vec<Arc<Session>>>,
    closing: AtomicBool,
    wakes: Vec<Wake>,
    sessions: AtomicU64,
}

pub(crate) struct Up {
    controller: Controller,
    session: Arc<Session>,
    path: usize,
    keep_alive_at: Instant,
    failures: u32,
}

enum State {
    Down {
        attempt: u32,
        at: Instant,
        path: usize,
    },
    Up(Box<Up>),
}

fn backoff(attempt: u32) -> Duration {
    BACKOFF_FIRST
        .saturating_mul(1u32 << attempt.min(16))
        .min(BACKOFF_MOST)
}

impl Shared {
    pub fn new(
        target: Target,
        timeout: Duration,
        namespace: Namespace,
        limits: Limits,
        controllers: usize,
    ) -> std::io::Result<Arc<Self>> {
        let zeroes = match limits.zeroes {
            Zeroes::Written => Bytes::from(vec![0u8; limits.transfer as usize]),
            Zeroes::Command { .. } => Bytes::new(),
        };
        Ok(Arc::new(Self {
            target,
            timeout,
            size: AtomicU64::new(namespace.size),
            asked: Mutex::new(Vec::new()),
            namespace,
            limits,
            zeroes,
            completions: completions(controllers.max(COMPLETION_THREADS))?,
            lanes: (0..controllers * usize::from(QUEUES))
                .map(|_| Lane {
                    link: RwLock::new(None),
                })
                .collect(),
            next: AtomicUsize::new(0),
            backlog: Mutex::new(Queues::default()),
            freed: AtomicU64::new(0),
            dirty: Mutex::new(Vec::new()),
            closing: AtomicBool::new(false),
            wakes: (0..controllers).map(|_| Wake::default()).collect(),
            sessions: AtomicU64::new(0),
        }))
    }

    pub fn is_closing(&self) -> bool {
        self.closing.load(Ordering::SeqCst)
    }

    fn lanes_of(controller: usize) -> Range<usize> {
        let q = usize::from(QUEUES);
        controller * q..controller * q + q
    }

    pub fn wake(&self, controller: usize) {
        if let Some(w) = self.wakes.get(controller) {
            w.notify();
        }
    }

    pub fn dispatch(&self, command: Command) {
        if self.is_closing() {
            return self.fail(command, PoolError::Closed);
        }
        let behind = {
            let backlog = lock(&self.backlog);
            match command.class {
                Class::Waited => backlog.waits(Class::Waited),
                Class::Background => !backlog.is_empty(),
            }
        };
        if behind {
            lock(&self.backlog).push_back(command.class, command);
            return self.drain();
        }
        match self.place(command) {
            Placed::Sent => {}
            Placed::Failed(command, error) => self.fail(command, error),
            Placed::Full(command) => {
                lock(&self.backlog).push_back(command.class, command);
                self.drain();
            }
        }
    }

    fn place(&self, mut command: Command) -> Placed {
        let (range, session) = match &command.work {
            Work::Flush { session } if !session.is_alive() => {
                return Placed::Failed(command, PoolError::Unflushed);
            }
            Work::Flush { session } => (Self::lanes_of(session.controller), Some(session.id)),
            _ => (0..self.lanes.len(), None),
        };
        let n = range.len();
        let start = self.next.fetch_add(1, Ordering::Relaxed);
        for i in 0..n {
            let lane = &self.lanes[range.start + (start + i) % n];
            let Some(link) = lane.get() else { continue };
            if session.is_some_and(|id| id != link.session.id) {
                continue;
            }
            match link.try_send(command) {
                Ok(()) => return Placed::Sent,
                Err(back) => command = back,
            }
        }
        Placed::Full(command)
    }

    pub fn drain(&self) {
        loop {
            let seen = self.freed.load(Ordering::SeqCst);
            let Some((_, command)) = lock(&self.backlog).pop() else {
                return;
            };
            if self.is_closing() {
                self.fail(command, PoolError::Closed);
                continue;
            }
            match self.place(command) {
                Placed::Sent => {}
                Placed::Failed(command, error) => self.fail(command, error),
                Placed::Full(command) => {
                    lock(&self.backlog).push_front(command.class, command);
                    if self.freed.load(Ordering::SeqCst) == seen {
                        return;
                    }
                }
            }
        }
    }

    fn fail(&self, command: Command, error: PoolError) {
        if let Work::Flush { session } = &command.work
            && !matches!(error, PoolError::Unflushed)
        {
            self.soil(session);
        }
        command.op.settle(command.index, Err(error));
    }

    fn soil(&self, session: &Arc<Session>) {
        if session.soil() {
            lock(&self.dirty).push(session.clone());
        }
    }

    pub fn settle(&self, command: Command, outcome: Outcome, session: &Arc<Session>) {
        self.freed.fetch_add(1, Ordering::SeqCst);
        let retry = |command: Command, error: PoolError| {
            let mut command = command;
            command.attempts += 1;
            match command.attempts < ATTEMPTS {
                true => self.dispatch(command),
                false => self.fail(command, error),
            }
        };
        match outcome {
            Outcome::Done => {
                if command.work.writes() {
                    self.soil(session);
                }
                let (op, index, piece) = command.into_piece();
                op.settle(index, Ok(piece));
            }
            Outcome::Refused(status) if status.do_not_retry() => {
                self.fail(command, PoolError::Refused(status));
            }
            Outcome::Refused(status) => {
                tracing::debug!(%status, attempt = command.attempts, "pool command refused, retrying");
                retry(command, PoolError::Refused(status));
            }
            Outcome::Broken(Fault::Closing) => self.fail(command, PoolError::Closed),
            Outcome::Broken(Fault::Stalled) => {
                retry(command, PoolError::TimedOut(self.timeout));
            }
            Outcome::Broken(fault) => retry(command, PoolError::Lost(fault)),
        }
    }

    pub fn submit(&self, op: &Arc<Op>, works: Vec<Work>) {
        for (index, work) in works.into_iter().enumerate() {
            let class = match work {
                Work::Flush { .. } => Class::Waited,
                _ => crate::class::class(),
            };
            self.dispatch(Command {
                op: op.clone(),
                index,
                work,
                attempts: 0,
                class,
            });
        }
    }

    pub fn flush_works(&self) -> Vec<Work> {
        let sessions = std::mem::take(&mut *lock(&self.dirty));
        sessions
            .into_iter()
            .map(|session| {
                session.clean();
                Work::Flush { session }
            })
            .collect()
    }

    #[cfg(test)]
    pub fn kill_lane(&self, lane: usize) -> bool {
        match self.lanes.get(lane).and_then(Lane::get) {
            Some(link) if !link.is_broken() => {
                link.kill(Fault::Closed);
                true
            }
            _ => false,
        }
    }

    pub fn lanes_up(&self) -> usize {
        self.lanes
            .iter()
            .filter_map(Lane::get)
            .filter(|l| !l.is_broken())
            .count()
    }

    pub fn close(&self) {
        self.closing.store(true, Ordering::SeqCst);
        for lane in &self.lanes {
            if let Some(link) = lane.get() {
                link.kill(Fault::Closing);
            }
        }
        for w in &self.wakes {
            w.notify();
        }
        self.drain();
    }

    fn new_session(&self, index: usize, controller: &Controller) -> Arc<Session> {
        Session::new(
            self.sessions.fetch_add(1, Ordering::Relaxed),
            index,
            controller.cntlid,
            controller.path(),
        )
    }

    fn connect_controller(&self, path: usize) -> Result<Controller, Fault> {
        let paths = &self.target.paths;
        let path = paths[path % paths.len()];
        let mut controller = Controller::connect(&self.target, path, KATO, self.timeout, QUEUES)?;
        let found = controller.namespace(self.namespace.nsid)?;
        check_namespace(&self.namespace, &found)?;
        self.grown(found.bytes());
        Ok(controller)
    }

    pub fn size(&self) -> u64 {
        self.size.load(Ordering::Acquire)
    }

    /// Takes a size the target gave for the namespace: a larger one from now
    /// on, a smaller one never.
    pub fn grown(&self, bytes: u64) -> u64 {
        let was = self.size.fetch_max(bytes, Ordering::AcqRel);
        if bytes > was {
            tracing::info!(
                nsid = self.namespace.nsid,
                from = was,
                to = bytes,
                "the pool volume is larger"
            );
        } else if bytes < was {
            tracing::error!(
                nsid = self.namespace.nsid,
                size = was,
                said = bytes,
                "the pool volume says it is smaller than it was; the larger size is kept"
            );
        }
        was.max(bytes)
    }

    /// Asks a controller that is up for the namespace's size again, and waits
    /// for its answer.
    pub fn refresh(&self) -> Result<u64, PoolError> {
        let (answer, answered) = mpsc::channel();
        lock(&self.asked).push(answer);
        for wake in &self.wakes {
            wake.notify();
        }
        match answered.recv_timeout(self.timeout) {
            Ok(Ok(size)) => Ok(size),
            Ok(Err(fault)) => Err(PoolError::Lost(fault)),
            Err(_) => Err(PoolError::Unavailable(self.timeout)),
        }
    }

    fn answer_asked(&self, up: &mut Up) -> Result<(), Fault> {
        let asked: Vec<_> = lock(&self.asked).drain(..).collect();
        if asked.is_empty() {
            return Ok(());
        }
        let found = up
            .controller
            .namespace(self.namespace.nsid)
            .and_then(|found| check_namespace(&self.namespace, &found).map(|()| found));
        let answer = found.as_ref().map(|found| self.grown(found.bytes()));
        for asking in asked {
            let _ = asking.send(answer.map_err(Clone::clone));
        }
        found.map(|_| ())
    }

    fn open_lane(self: &Arc<Self>, up: &Up, queue: u16) -> Result<(), Fault> {
        let lane = Self::lanes_of(up.session.controller).start + usize::from(queue);
        let depth = DEPTH.min(up.controller.depth());
        let wire = up
            .controller
            .io_queue(&self.target, queue + 1, depth, self.timeout)?;
        let link = Link::start(
            wire,
            up.session.clone(),
            lane,
            depth,
            up.controller.identity.in_capsule(),
            self,
        )?;
        if let Some(old) = self.lanes[lane].set(Some(link)) {
            old.kill(Fault::Closed);
        }
        if self.is_closing()
            && let Some(link) = self.lanes[lane].get()
        {
            link.kill(Fault::Closing);
        }
        tracing::debug!(lane, path = %up.session.path, controller = up.session.cntlid, "pool connection up");
        self.drain();
        Ok(())
    }

    fn adopt(
        self: &Arc<Self>,
        index: usize,
        path: usize,
        controller: Controller,
    ) -> (Box<Up>, Option<Fault>) {
        let session = self.new_session(index, &controller);
        let mut up = Box::new(Up {
            controller,
            session,
            path,
            keep_alive_at: Instant::now() + KEEP_ALIVE_EVERY,
            failures: 0,
        });
        let mut last = None;
        for queue in 0..up.controller.queues {
            if let Err(fault) = self.open_lane(&up, queue) {
                tracing::warn!(controller = index, queue, %fault, "pool queue did not connect");
                up.failures += 1;
                last = Some(fault);
            }
        }
        (up, last)
    }

    fn tend(self: &Arc<Self>, up: &mut Up) -> Result<(), Fault> {
        self.answer_asked(up)?;
        let now = Instant::now();
        if now >= up.keep_alive_at {
            up.controller.keep_alive()?;
            up.keep_alive_at = now + KEEP_ALIVE_EVERY;
        }
        let lanes = Self::lanes_of(up.session.controller);
        for queue in 0..up.controller.queues {
            let lane = &self.lanes[lanes.start + usize::from(queue)];
            if lane.get().is_some_and(|l| !l.is_broken()) {
                continue;
            }
            match self.open_lane(up, queue) {
                Ok(()) => up.failures = 0,
                Err(fault) => {
                    up.failures += 1;
                    tracing::warn!(controller = up.session.controller, queue, %fault, failures = up.failures, "pool queue did not reconnect");
                    if up.failures >= QUEUE_FAILURES {
                        return Err(fault);
                    }
                }
            }
        }
        Ok(())
    }

    fn teardown(&self, up: &Up, why: &Fault) {
        up.session.end();
        for lane in Self::lanes_of(up.session.controller) {
            if let Some(link) = self.lanes[lane].set(None) {
                link.kill(why.clone());
            }
        }
        self.drain();
    }

    fn supervise(self: Arc<Self>, index: usize, mut state: State) {
        loop {
            if self.is_closing() {
                if let State::Up(mut up) = state {
                    self.teardown(&up, &Fault::Closing);
                    up.controller.shut_down();
                }
                return;
            }
            let now = Instant::now();
            state = match state {
                State::Down { attempt, at, path } if now < at => State::Down { attempt, at, path },
                State::Down { attempt, path, .. } => match self.connect_controller(path) {
                    Ok(controller) => {
                        tracing::info!(controller = index, path = %controller.path(), cntlid = controller.cntlid, "pool controller up");
                        State::Up(self.adopt(index, path, controller).0)
                    }
                    Err(fault) => {
                        tracing::warn!(controller = index, attempt, %fault, "pool controller did not come up");
                        State::Down {
                            attempt: attempt + 1,
                            at: now + backoff(attempt),
                            path: path + 1,
                        }
                    }
                },
                State::Up(mut up) => match self.tend(&mut up) {
                    Ok(()) => State::Up(up),
                    Err(fault) => {
                        tracing::warn!(controller = index, path = %up.session.path, %fault, "pool controller lost");
                        self.teardown(&up, &fault);
                        State::Down {
                            attempt: 0,
                            at: now + BACKOFF_FIRST,
                            path: up.path + 1,
                        }
                    }
                },
            };
            self.wakes[index].wait(TICK);
        }
    }

    fn watch(self: Arc<Self>) {
        let mut down_since: Option<Instant> = None;
        while !self.is_closing() {
            thread::sleep(TICK);
            let now = Instant::now();
            let mut any = false;
            for lane in &self.lanes {
                let Some(link) = lane.get() else { continue };
                if link.is_broken() {
                    continue;
                }
                any = true;
                if link.overdue(now) {
                    tracing::warn!(lane = link.lane, path = %link.session.path, "pool command overdue, dropping its connection");
                    link.kill(Fault::Stalled);
                }
            }
            down_since = match (any, down_since) {
                (true, _) => None,
                (false, None) => Some(now),
                (false, Some(since)) => Some(since),
            };
            if down_since.is_some_and(|since| now - since >= self.timeout) {
                let waiting: Vec<Command> = lock(&self.backlog).take_all();
                for command in waiting {
                    self.fail(command, PoolError::Unavailable(self.timeout));
                }
            }
            self.drain();
        }
        self.drain();
    }
}

/// Whether `got` is the namespace `want` names: the same NGUID and block size.
/// Its size may have grown since; [`Shared::grown`] takes that.
pub(crate) fn check_namespace(want: &Namespace, got: &NamespaceIdentity) -> Result<(), Fault> {
    if got.nguid != want.nguid {
        return Err(Fault::NoNamespace);
    }
    match got.block_shift == want.shift {
        true => Ok(()),
        false => Err(Fault::Mismatch {
            bytes: want.size,
            block: 1 << want.shift,
            got_bytes: got.bytes(),
            got_block: 1 << got.block_shift,
        }),
    }
}

pub(crate) fn start(
    shared: &Arc<Shared>,
    controllers: Vec<Result<Controller, Fault>>,
) -> Result<(), PoolError> {
    let now = Instant::now();
    let mut threads = Vec::with_capacity(controllers.len() + 1);
    let mut last = None;
    let mut states = Vec::with_capacity(controllers.len());
    for (index, controller) in controllers.into_iter().enumerate() {
        states.push(match controller {
            Ok(controller) => {
                let (up, fault) = shared.adopt(index, index, controller);
                if let Some(fault) = fault {
                    last = Some((up.session.path, fault));
                }
                State::Up(up)
            }
            Err(_) => State::Down {
                attempt: 0,
                at: now + BACKOFF_FIRST,
                path: index + 1,
            },
        });
    }
    if shared.lanes_up() == 0 {
        shared.close();
        let (path, fault) = last.unwrap_or((shared.target.paths[0], Fault::NoQueues));
        return Err(PoolError::Unreachable { path, fault });
    }
    for (index, state) in states.into_iter().enumerate() {
        let shared = shared.clone();
        threads.push(
            thread::Builder::new()
                .name(format!("virtax-pool-c{index}"))
                .spawn(move || shared.supervise(index, state)),
        );
    }
    let watcher = shared.clone();
    threads.push(
        thread::Builder::new()
            .name("virtax-pool-watch".to_owned())
            .spawn(move || watcher.watch()),
    );
    for t in threads {
        if let Err(e) = t {
            shared.close();
            return Err(PoolError::Unreachable {
                path: shared.target.paths[0],
                fault: Fault::from(e),
            });
        }
    }
    Ok(())
}
