mod connections;
mod packet;

use std::io;
use std::os::fd::AsRawFd;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::thread::JoinHandle;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use virtio_queue::desc::split::Descriptor;
use virtio_queue::{Queue, QueueOwnedT, QueueT};
use vm_memory::{Address, Bytes, GuestMemory, GuestMemoryMmap};
use vmm_sys_util::eventfd::{EFD_NONBLOCK, EventFd};

use super::ring::{self, Stop};
use super::{Activated, Activation, Active, Backend, Ending, Position, Positions, VERSION_1};
use crate::vm::bus::lock;
use connections::{Connections, Key, MOST_PAYLOAD};
use packet::{GUEST_CID, HEADER, Header};

const QUEUE_SIZE: u16 = 256;
const QUEUES: usize = 3;
const TRANSPORT_RESET: u32 = 0;
const CONNECTING: Duration = Duration::from_secs(5);
/// How long a connection waits for the machine to listen while it has never
/// listened yet, as when it is still booting.
const COMING_UP: Duration = Duration::from_secs(10);
/// How often a connection is tried again while the machine comes up and
/// gives no sign, as a machine whose init does not say that it listens.
const GUARD: Duration = Duration::from_millis(50);

struct Shared {
    connections: Mutex<Connections>,
    wake: EventFd,
    listened: std::sync::atomic::AtomicBool,
}

impl Shared {
    fn signal(&self) {
        if let Err(error) = self.wake.write(1) {
            tracing::warn!(%error, "cannot wake the vsock device");
        }
    }
}

struct Worker {
    stop: Stop,
    thread: JoinHandle<Vec<Option<Queue>>>,
}

pub struct Vsock {
    shared: Arc<Shared>,
    worker: Option<Worker>,
}

impl Vsock {
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            shared: Arc::new(Shared {
                connections: Mutex::new(Connections::default()),
                wake: EventFd::new(EFD_NONBLOCK)?,
                listened: std::sync::atomic::AtomicBool::new(false),
            }),
            worker: None,
        })
    }

    pub fn connector(&self) -> Connector {
        Connector {
            shared: self.shared.clone(),
        }
    }

    fn halt(&mut self) -> anyhow::Result<Vec<Option<Queue>>> {
        let Some(worker) = self.worker.take() else {
            return Ok(Vec::new());
        };
        worker.stop.set();
        worker
            .thread
            .join()
            .map_err(|_| anyhow::anyhow!("the vsock device's thread panicked"))
    }
}

impl Backend for Vsock {
    fn id(&self) -> u16 {
        19
    }

    fn class(&self) -> u32 {
        0x07_80_00
    }

    fn features(&self) -> u64 {
        VERSION_1
    }

    fn queues(&self) -> u16 {
        QUEUES as u16
    }

    fn queue_size(&self) -> u16 {
        QUEUE_SIZE
    }

    fn read_config(&self, offset: u64, data: &mut [u8]) {
        let config = GUEST_CID.to_le_bytes();
        for (index, byte) in data.iter_mut().enumerate() {
            *byte = usize::try_from(offset)
                .ok()
                .and_then(|offset| config.get(offset + index))
                .copied()
                .unwrap_or(0);
        }
    }

    fn activate(&mut self, activation: Activation) -> anyhow::Result<()> {
        self.halt()?;
        {
            let mut connections = lock(&self.shared.connections);
            if activation.activated != Activated::AfterPause {
                connections.reset();
            }
            connections.ready();
        }
        let stop = Stop::new()?;
        let mut queues = activation.queues.into_iter();
        let mut take = || queues.next().flatten();
        let device = Device {
            memory: activation.memory,
            rx: take(),
            tx: take(),
            event: take(),
            shared: self.shared.clone(),
            stop: stop.clone(),
            announce: match activation.activated {
                Activated::FromState => Announce::TransportReset,
                Activated::ByDriver | Activated::AfterPause => Announce::Nothing,
            },
            taking: Taking::Open,
        };
        let thread = std::thread::Builder::new()
            .name("virtax-vsock".into())
            .spawn(move || device.run())?;
        self.worker = Some(Worker { stop, thread });
        Ok(())
    }

    fn quiesce(&mut self) -> anyhow::Result<Positions> {
        let queues = self.halt()?;
        let mut positions: Positions = queues
            .iter()
            .map(|queue| queue.as_ref().map(Position::of))
            .collect();
        positions.resize(QUEUES, None);
        Ok(positions)
    }

    fn save_more(&self, device: &mut crate::proto::saved::Device) {
        device.next_port = lock(&self.shared.connections).next_port();
    }

    fn restore_more(&mut self, device: &crate::proto::saved::Device) -> anyhow::Result<()> {
        lock(&self.shared.connections).continue_from(device.next_port);
        Ok(())
    }

    fn reset(&mut self) -> Ending {
        let mut ending = Ending::default();
        match self.worker.take() {
            Some(worker) => {
                worker.stop.set();
                ending.join(worker.thread);
                let shared = self.shared.clone();
                ending.then(move || lock(&shared.connections).reset());
            }
            None => lock(&self.shared.connections).reset(),
        }
        ending
    }
}

impl Drop for Vsock {
    fn drop(&mut self) {
        Backend::reset(self).end();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Announce {
    Nothing,
    TransportReset,
    Awaiting {
        since: std::time::Instant,
        refilled: std::num::Wrapping<u16>,
    },
}

const HANDLED_PATIENCE: std::time::Duration = std::time::Duration::from_secs(1);

struct Device {
    memory: GuestMemoryMmap,
    rx: Option<Active>,
    tx: Option<Active>,
    event: Option<Active>,
    shared: Arc<Shared>,
    stop: Stop,
    announce: Announce,
    taking: Taking,
}

fn pollfd(fd: &impl AsRawFd) -> libc::pollfd {
    libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    }
}

fn interrupt(memory: &GuestMemoryMmap, active: &mut Active) {
    if active.queue.needs_notification(memory).unwrap_or(true) {
        active.interrupt.trigger();
    }
}

impl Device {
    fn run(mut self) -> Vec<Option<Queue>> {
        loop {
            match self.serve() {
                Ok(true) if !self.stop.is_set() => continue,
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(%error, "the vsock device failed");
                    break;
                }
            }
            let mut polled = vec![
                libc::pollfd {
                    fd: self.stop.fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                pollfd(&self.shared.wake),
            ];
            polled.extend(
                [&self.rx, &self.tx, &self.event]
                    .into_iter()
                    .flatten()
                    .map(|active| pollfd(&active.kick)),
            );
            let count = libc::nfds_t::try_from(polled.len()).unwrap_or(2);
            let wait = match self.announce {
                Announce::Nothing => -1,
                Announce::TransportReset | Announce::Awaiting { .. } => 50,
            };
            // SAFETY: polled is a valid array of count pollfd that outlives the call.
            let ready = unsafe { libc::poll(polled.as_mut_ptr(), count, wait) };
            if ready < 0 {
                if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            if polled[0].revents != 0 {
                break;
            }
            let _ = self.shared.wake.read();
            for active in [&self.rx, &self.tx, &self.event].into_iter().flatten() {
                let _ = active.kick.read();
            }
        }
        [self.rx, self.tx, self.event]
            .into_iter()
            .map(|active| active.map(|active| active.queue))
            .collect()
    }

    /// Serves the device's queues for one pass: whether a pass spent its
    /// budget, with requests maybe left for the next.
    fn serve(&mut self) -> Result<bool, virtio_queue::Error> {
        let memory = &self.memory;
        let mut spent = false;
        if let Some(tx) = &mut self.tx {
            let (used, more, taking) = transmitted(
                memory,
                &mut tx.queue,
                &self.shared.connections,
                self.taking,
                &self.stop,
            )?;
            self.taking = taking;
            spent |= more;
            // A pass that spent its budget goes around again at once: what it
            // used is told when a pass finds the ring empty, as before.
            if used && !more {
                interrupt(memory, tx);
            }
        }
        if self.announce == Announce::TransportReset
            && let Some(event) = &mut self.event
        {
            let before = event
                .queue
                .avail_idx(memory, std::sync::atomic::Ordering::Acquire)?;
            if announced(memory, &mut event.queue)? {
                self.announce = Announce::Awaiting {
                    since: std::time::Instant::now(),
                    refilled: before,
                };
                event.interrupt.trigger();
            }
        }
        if let Announce::Awaiting { since, refilled } = self.announce {
            let now = match &self.event {
                Some(event) => event
                    .queue
                    .avail_idx(memory, std::sync::atomic::Ordering::Acquire)?,
                None => refilled + std::num::Wrapping(1),
            };
            if now != refilled {
                tracing::debug!(took = ?since.elapsed(), "the machine has dropped its connections from before");
                self.announce = Announce::Nothing;
            } else if since.elapsed() < HANDLED_PATIENCE {
                if let Some(event) = &self.event {
                    event.interrupt.trigger();
                }
            } else {
                tracing::warn!(
                    "the machine did not say it dropped its connections from before; going on"
                );
                self.announce = Announce::Nothing;
            }
        }
        if self.announce == Announce::Nothing
            && let Some(rx) = &mut self.rx
        {
            let stopped = self.taking == Taking::Stopped;
            let (used, more, taking) =
                received(memory, &mut rx.queue, &self.shared.connections, &self.stop)?;
            self.taking = taking;
            spent |= more;
            if used && !more {
                interrupt(memory, rx);
            }
            if stopped
                && taking == Taking::Open
                && let Some(tx) = &mut self.tx
            {
                let (used, more, taking) = transmitted(
                    memory,
                    &mut tx.queue,
                    &self.shared.connections,
                    taking,
                    &self.stop,
                )?;
                self.taking = taking;
                spent |= more;
                if used && !more {
                    interrupt(memory, tx);
                }
            }
        }
        Ok(spent)
    }
}

fn gather<'a, M: GuestMemory>(
    memory: &M,
    descriptors: &[Descriptor],
    into: &'a mut [u8],
) -> &'a [u8] {
    let mut got = 0;
    for descriptor in descriptors
        .iter()
        .filter(|descriptor| !descriptor.is_write_only())
    {
        let length = usize::try_from(descriptor.len())
            .unwrap_or(usize::MAX)
            .min(into.len() - got);
        if memory
            .read_slice(&mut into[got..got + length], descriptor.addr())
            .is_err()
        {
            break;
        }
        got += length;
        if got == into.len() {
            break;
        }
    }
    &into[..got]
}

fn scatter<M: GuestMemory>(memory: &M, descriptors: &[Descriptor], parts: &[&[u8]]) -> usize {
    let mut parts = parts.iter().copied().filter(|part| !part.is_empty());
    let mut rest = parts.next().unwrap_or_default();
    let mut written = 0;
    for descriptor in descriptors
        .iter()
        .filter(|descriptor| descriptor.is_write_only())
    {
        let mut at = descriptor.addr();
        let mut room = usize::try_from(descriptor.len()).unwrap_or(usize::MAX);
        while room > 0 && !rest.is_empty() {
            let length = room.min(rest.len());
            if memory.write_slice(&rest[..length], at).is_err() {
                return written;
            }
            written += length;
            room -= length;
            rest = &rest[length..];
            let Some(next) = u64::try_from(length)
                .ok()
                .and_then(|length| at.checked_add(length))
            else {
                return written;
            };
            at = next;
            if rest.is_empty() {
                rest = parts.next().unwrap_or_default();
            }
        }
        if rest.is_empty() {
            break;
        }
    }
    written
}

fn room(descriptors: &[Descriptor]) -> usize {
    descriptors
        .iter()
        .filter(|descriptor| descriptor.is_write_only())
        .map(|descriptor| usize::try_from(descriptor.len()).unwrap_or(0))
        .sum()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Taking {
    Open,
    Stopped,
}

/// Takes what the machine sent for one pass, from `taking` as the pass
/// before left it: whether buffers were used, whether the pass spent its
/// budget, and whether the connections take more.
fn transmitted<M: GuestMemory>(
    memory: &M,
    queue: &mut Queue,
    connections: &Mutex<Connections>,
    taking: Taking,
    stop: &Stop,
) -> Result<(bool, bool, Taking), virtio_queue::Error> {
    let mut used = false;
    let mut buffer = Vec::new();
    if !ring::reachable(queue, memory) {
        return Ok((false, false, taking));
    }
    let owed = usize::from(QUEUE_SIZE);
    let mut more = taking == Taking::Open;
    let mut pass = ring::Pass::budgeted(stop, queue);
    while more && let Some(chain) = pass.next(queue, memory) {
        let head = chain.head_index();
        let Some(descriptors) = ring::parts(chain, queue.size()) else {
            ring::wrong(
                queue,
                "a request links more parts than the queue has places",
            );
            return Ok((used, false, taking_of(more)));
        };
        if buffer.is_empty() {
            buffer = vec![0; HEADER + MOST_PAYLOAD];
        }
        let bytes = gather(memory, &descriptors, &mut buffer);
        match Header::parse(bytes) {
            Some(header) => {
                let length = usize::try_from(header.len).unwrap_or(usize::MAX);
                let payload = &bytes[HEADER..];
                let payload = &payload[..length.min(payload.len())];
                let mut connections = lock(connections);
                connections.receive(&header, payload);
                more = connections.takes_more(owed);
            }
            None => tracing::debug!("a vsock packet too short for its header"),
        }
        queue.add_used(memory, head, 0)?;
        used = true;
    }
    Ok((used, pass.spent(), taking_of(more)))
}

fn taking_of(more: bool) -> Taking {
    match more {
        true => Taking::Open,
        false => Taking::Stopped,
    }
}

/// Gives the machine what waits for it, for one pass: whether buffers were
/// used, whether the pass spent its budget, and whether the connections take
/// more.
fn received<M: GuestMemory>(
    memory: &M,
    queue: &mut Queue,
    connections: &Mutex<Connections>,
    stop: &Stop,
) -> Result<(bool, bool, Taking), virtio_queue::Error> {
    let mut used = false;
    let mut connections = lock(connections);
    let taking = |connections: &Connections| match connections.takes_more(usize::from(QUEUE_SIZE)) {
        true => Taking::Open,
        false => Taking::Stopped,
    };
    if !ring::reachable(queue, memory) {
        return Ok((false, false, taking(&connections)));
    }
    let mut pass = ring::Pass::budgeted(stop, queue);
    while let Some(chain) = pass.next(queue, memory) {
        let head = chain.head_index();
        let Some(descriptors) = ring::parts(chain, queue.size()) else {
            ring::wrong(
                queue,
                "a request links more parts than the queue has places",
            );
            return Ok((used, false, taking(&connections)));
        };
        let Some(payload_room) = room(&descriptors).checked_sub(HEADER) else {
            tracing::debug!("a vsock receive buffer too small for a header");
            queue.add_used(memory, head, 0)?;
            used = true;
            continue;
        };
        let Some((header, payload)) = connections.next(payload_room) else {
            queue.go_to_previous_position();
            break;
        };
        let written = scatter(memory, &descriptors, &[&header.bytes(), &payload]);
        queue.add_used(memory, head, u32::try_from(written).unwrap_or(u32::MAX))?;
        used = true;
    }
    Ok((used, pass.spent(), taking(&connections)))
}

fn announced<M: GuestMemory>(memory: &M, queue: &mut Queue) -> Result<bool, virtio_queue::Error> {
    if !ring::reachable(queue, memory) {
        return Ok(false);
    }
    let Some(chain) = queue.pop_descriptor_chain(memory) else {
        return Ok(false);
    };
    let head = chain.head_index();
    let Some(descriptors) = ring::parts(chain, queue.size()) else {
        ring::wrong(
            queue,
            "a request links more parts than the queue has places",
        );
        return Ok(false);
    };
    let written = scatter(memory, &descriptors, &[&TRANSPORT_RESET.to_le_bytes()]);
    queue.add_used(memory, head, u32::try_from(written).unwrap_or(0))?;
    Ok(true)
}

#[derive(Clone)]
pub struct Connector {
    shared: Arc<Shared>,
}

impl Connector {
    /// Connects to `port` in the machine. While the machine has never
    /// listened, as when it is still coming up, a refused connection is tried
    /// again the moment the machine gives a sign, at the latest after
    /// [`GUARD`], for [`COMING_UP`]; once it has listened, a refusal is
    /// final at once.
    pub async fn connect_when_listening(&self, port: u32) -> io::Result<Stream> {
        self.connect_within(port, GUARD).await
    }

    async fn connect_within(&self, port: u32, guard: Duration) -> io::Result<Stream> {
        use std::sync::atomic::Ordering;
        let started = tokio::time::Instant::now();
        let mut signs = lock(&self.shared.connections).signs();
        loop {
            signs.mark_unchanged();
            match self.connect(port).await {
                Ok(stream) => {
                    self.shared.listened.store(true, Ordering::Relaxed);
                    return Ok(stream);
                }
                Err(error)
                    if !self.shared.listened.load(Ordering::Relaxed)
                        && started.elapsed() < COMING_UP
                        && matches!(
                            error.kind(),
                            io::ErrorKind::NotConnected | io::ErrorKind::ConnectionRefused
                        ) =>
                {
                    tokio::select! {
                        _ = signs.changed() => {}
                        () = tokio::time::sleep(guard) => {}
                    }
                }
                Err(error) => return Err(error),
            }
        }
    }

    pub async fn connect(&self, port: u32) -> io::Result<Stream> {
        let key = lock(&self.shared.connections).connect(port)?;
        self.shared.signal();
        let stream = Stream {
            shared: self.shared.clone(),
            key,
        };
        let connected = std::future::poll_fn(|context| {
            lock(&self.shared.connections).poll_connected(key, context)
        });
        tokio::time::timeout(CONNECTING, connected)
            .await
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the machine did not answer the connection",
                )
            })??;
        Ok(stream)
    }
}

pub struct Stream {
    shared: Arc<Shared>,
    key: Key,
}

impl Stream {
    fn with<T>(&self, work: impl FnOnce(&mut Connections, Key) -> Poll<T>) -> Poll<T> {
        let polled = work(&mut lock(&self.shared.connections), self.key);
        if polled.is_ready() {
            self.shared.signal();
        }
        polled
    }
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.with(|connections, key| connections.poll_read(key, context, buffer))
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.with(|connections, key| connections.poll_write(key, context, data))
    }

    fn poll_flush(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.with(|connections, key| connections.poll_flush(key, context))
    }

    fn poll_shutdown(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        let polled = self.with(|connections, key| connections.poll_shutdown(key, context));
        if polled.is_pending() {
            self.shared.signal();
        }
        polled
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        lock(&self.shared.connections).release(self.key);
        self.shared.signal();
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    use prost::Message;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, WriteHalf};
    use tokio::sync::mpsc;
    use tokio_stream::StreamExt;
    use tokio_stream::wrappers::ReceiverStream;
    use tonic::metadata::MetadataValue;
    use virtax_init_proto::init::root_server::{Root, RootServer};
    use virtax_init_proto::init::{ReplaceAnswer, ReplaceRequest, WhichAnswer, WhichRequest};

    use super::packet::{HOST_CID, Op, SHUTDOWN_SEND, STREAM};
    use super::*;
    use crate::call::{self, PORT};
    use crate::proto::{CallRequest, Characters};

    const LIBRARY: &str = "0123abcd";

    trait MessageBytes {
        fn bytes(&self) -> Vec<u8>;
    }

    impl<T: Message> MessageBytes for T {
        fn bytes(&self) -> Vec<u8> {
            self.encode_to_vec()
        }
    }

    struct Answering;

    #[tonic::async_trait]
    impl Root for Answering {
        async fn which(
            &self,
            _request: tonic::Request<WhichRequest>,
        ) -> Result<tonic::Response<WhichAnswer>, tonic::Status> {
            Ok(tonic::Response::new(WhichAnswer {
                library: LIBRARY.into(),
            }))
        }

        async fn replace(
            &self,
            request: tonic::Request<ReplaceRequest>,
        ) -> Result<tonic::Response<ReplaceAnswer>, tonic::Status> {
            let mut status = tonic::Status::with_details(
                tonic::Code::NotFound,
                format!("no library {}", request.into_inner().library),
                bytes::Bytes::from_static(b"details as they were"),
            );
            status
                .metadata_mut()
                .insert("x-virtax-why", MetadataValue::from_static("testing"));
            Err(status)
        }
    }

    fn from_guest(key: Key, op: Op, flags: u32, len: usize, forwarded: u32) -> Header {
        Header {
            src_cid: GUEST_CID,
            dst_cid: HOST_CID,
            src_port: key.guest,
            dst_port: key.host,
            len: u32::try_from(len).expect("a small packet"),
            kind: STREAM,
            op: op as u16,
            flags,
            buf_alloc: 1 << 20,
            fwd_cnt: forwarded,
        }
    }

    struct Accepted {
        writing: WriteHalf<DuplexStream>,
        forwarded: Arc<AtomicU32>,
    }

    async fn machine(shared: Arc<Shared>, serving: mpsc::Sender<Result<DuplexStream, io::Error>>) {
        machine_listening(shared, serving, Arc::new(AtomicBool::new(true))).await;
    }

    async fn machine_listening(
        shared: Arc<Shared>,
        serving: mpsc::Sender<Result<DuplexStream, io::Error>>,
        listening: Arc<AtomicBool>,
    ) {
        let mut accepted: HashMap<Key, Accepted> = HashMap::new();
        loop {
            let packets: Vec<_> = {
                let mut connections = lock(&shared.connections);
                std::iter::from_fn(|| connections.next(4096)).collect()
            };
            for (header, payload) in packets {
                let key = Key {
                    host: header.src_port,
                    guest: header.dst_port,
                };
                let answer = |op: Op, forwarded: u32| {
                    lock(&shared.connections).receive(&from_guest(key, op, 0, 0, forwarded), &[]);
                };
                match Op::try_from(header.op).expect("a known op") {
                    Op::Request if key.guest == PORT && listening.load(Ordering::Relaxed) => {
                        let (theirs, ours) = tokio::io::duplex(1 << 20);
                        let (mut reading, writing) = tokio::io::split(ours);
                        let forwarded = Arc::new(AtomicU32::new(0));
                        accepted.insert(
                            key,
                            Accepted {
                                writing,
                                forwarded: forwarded.clone(),
                            },
                        );
                        answer(Op::Response, 0);
                        serving.send(Ok(theirs)).await.expect("the server runs");
                        let shared = shared.clone();
                        tokio::spawn(async move {
                            let mut bytes = vec![0; 4096];
                            while let Ok(length) = reading.read(&mut bytes).await
                                && length > 0
                            {
                                let header = from_guest(
                                    key,
                                    Op::Rw,
                                    0,
                                    length,
                                    forwarded.load(Ordering::Relaxed),
                                );
                                lock(&shared.connections).receive(&header, &bytes[..length]);
                            }
                            let header = from_guest(key, Op::Shutdown, SHUTDOWN_SEND, 0, 0);
                            lock(&shared.connections).receive(&header, &[]);
                        });
                    }
                    Op::Request => answer(Op::Rst, 0),
                    Op::Rw => {
                        let Some(accepted) = accepted.get_mut(&key) else {
                            continue;
                        };
                        accepted
                            .writing
                            .write_all(&payload)
                            .await
                            .expect("the server reads");
                        let length = u32::try_from(payload.len()).expect("a small packet");
                        accepted.forwarded.fetch_add(length, Ordering::Relaxed);
                    }
                    Op::CreditRequest => {
                        let forwarded = accepted
                            .get(&key)
                            .map_or(0, |accepted| accepted.forwarded.load(Ordering::Relaxed));
                        answer(Op::CreditUpdate, forwarded);
                    }
                    Op::Shutdown => {
                        if let Some(mut accepted) = accepted.remove(&key) {
                            let _ = accepted.writing.shutdown().await;
                        }
                        answer(Op::Rst, 0);
                    }
                    Op::Rst => {
                        accepted.remove(&key);
                    }
                    Op::Response | Op::CreditUpdate => {}
                }
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    fn started() -> Vsock {
        let vsock = Vsock::new().expect("an eventfd");
        lock(&vsock.shared.connections).ready();
        let (serving, incoming) = mpsc::channel(4);
        tokio::spawn(
            tonic::transport::Server::builder()
                .add_service(RootServer::new(Answering))
                .serve_with_incoming(ReceiverStream::new(incoming)),
        );
        tokio::spawn(machine(vsock.shared.clone(), serving));
        vsock
    }

    fn coming_up() -> (Vsock, Arc<AtomicBool>) {
        let vsock = Vsock::new().expect("an eventfd");
        let listening = Arc::new(AtomicBool::new(false));
        let (serving, incoming) = mpsc::channel(4);
        tokio::spawn(
            tonic::transport::Server::builder()
                .add_service(RootServer::new(Answering))
                .serve_with_incoming(ReceiverStream::new(incoming)),
        );
        tokio::spawn(machine_listening(
            vsock.shared.clone(),
            serving,
            listening.clone(),
        ));
        (vsock, listening)
    }

    fn knock(vsock: &Vsock) {
        let key = Key {
            host: PORT,
            guest: 50_000,
        };
        lock(&vsock.shared.connections).receive(&from_guest(key, Op::Request, 0, 0, 0), &[]);
    }

    const LONG: Duration = Duration::from_secs(30);

    #[tokio::test]
    async fn a_connection_asked_while_the_machine_comes_up_is_made_the_moment_init_knocks() {
        let (vsock, listening) = coming_up();
        let connector = vsock.connector();
        let connecting = tokio::spawn(async move { connector.connect_within(PORT, LONG).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        lock(&vsock.shared.connections).ready();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!connecting.is_finished(), "nothing listens yet");
        listening.store(true, Ordering::Relaxed);
        let knocked = std::time::Instant::now();
        knock(&vsock);
        tokio::time::timeout(Duration::from_secs(2), connecting)
            .await
            .expect("the knock, not the guard, makes the connection")
            .expect("the task ends")
            .expect("the connection is made");
        assert!(knocked.elapsed() < Duration::from_secs(2));
    }

    #[tokio::test]
    async fn a_machine_that_never_knocks_is_connected_to_within_the_guard() {
        let (vsock, listening) = coming_up();
        lock(&vsock.shared.connections).ready();
        let connector = vsock.connector();
        let connecting = tokio::spawn(async move {
            connector
                .connect_within(PORT, Duration::from_millis(50))
                .await
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!connecting.is_finished(), "nothing listens yet");
        listening.store(true, Ordering::Relaxed);
        tokio::time::timeout(Duration::from_secs(2), connecting)
            .await
            .expect("the guard tries again")
            .expect("the task ends")
            .expect("the connection is made");
    }

    #[tokio::test]
    async fn once_the_machine_has_listened_a_refusal_is_final_at_once() {
        let (vsock, listening) = coming_up();
        lock(&vsock.shared.connections).ready();
        listening.store(true, Ordering::Relaxed);
        let connector = vsock.connector();
        drop(
            connector
                .connect_within(PORT, LONG)
                .await
                .expect("the machine listens"),
        );
        listening.store(false, Ordering::Relaxed);
        let refused =
            tokio::time::timeout(Duration::from_secs(2), connector.connect_within(PORT, LONG))
                .await
                .expect("a machine that listened is not waited for");
        assert_eq!(
            refused.err().map(|error| error.kind()),
            Some(io::ErrorKind::ConnectionRefused)
        );
    }

    fn calling(
        method: &str,
        said: &dyn MessageBytes,
    ) -> impl tokio_stream::Stream<Item = Result<CallRequest, tonic::Status>> + use<> {
        tokio_stream::iter([Ok(CallRequest {
            method: method.into(),
            said: Some(Characters {
                bytes: said.bytes(),
            }),
        })])
    }

    #[tokio::test]
    async fn a_call_reaches_the_machine_and_its_answer_comes_back() {
        let vsock = started();
        let channel = call::channel(vsock.connector());
        for _ in 0..3 {
            let answers: Vec<_> = call::call(
                channel.clone(),
                calling("/virtax.init.Root/Which", &WhichRequest {}),
            )
            .await
            .expect("the machine answers")
            .into_inner()
            .collect()
            .await;
            let [Ok(answer)] = answers.as_slice() else {
                panic!("one answer, not {answers:?}");
            };
            assert_eq!(
                WhichAnswer::decode(answer.bytes.as_slice()).expect("an answer to which"),
                WhichAnswer {
                    library: LIBRARY.into()
                }
            );
        }
    }

    #[tokio::test]
    async fn the_machines_failure_comes_back_untouched() {
        let vsock = started();
        let channel = call::channel(vsock.connector());
        let failed = match call::call(
            channel,
            calling(
                "/virtax.init.Root/Replace",
                &ReplaceRequest {
                    library: "next".into(),
                },
            ),
        )
        .await
        {
            Err(status) => status,
            Ok(answer) => {
                let answers: Vec<_> = answer.into_inner().collect().await;
                let [Err(status)] = answers.as_slice() else {
                    panic!("a failure, not {answers:?}");
                };
                status.clone()
            }
        };
        assert_eq!(failed.code(), tonic::Code::NotFound);
        assert_eq!(failed.message(), "no library next");
        assert_eq!(failed.details(), b"details as they were");
        assert_eq!(
            failed
                .metadata()
                .get("x-virtax-why")
                .map(|value| value.to_str().ok()),
            Some(Some("testing"))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_to_a_machine_without_a_driver_is_unavailable() {
        let vsock = Vsock::new().expect("an eventfd");
        let channel = call::channel(vsock.connector());
        let failed = call::call(
            channel,
            calling("/virtax.init.Root/Which", &WhichRequest {}),
        )
        .await
        .err()
        .map(|status| status.code());
        assert_eq!(failed, Some(tonic::Code::Unavailable));
    }

    #[tokio::test]
    async fn a_port_nothing_listens_on_is_refused() {
        let vsock = started();
        let refused = vsock
            .connector()
            .connect(PORT + 1)
            .await
            .err()
            .map(|error| error.kind());
        assert_eq!(refused, Some(io::ErrorKind::ConnectionRefused));
    }

    mod queues {
        use virtio_queue::QueueT;
        use virtio_queue::desc::RawDescriptor;
        use virtio_queue::desc::split::Descriptor as Split;
        use virtio_queue::mock::MockSplitQueue;
        use vm_memory::{Bytes, GuestAddress, GuestMemoryMmap};

        use super::super::packet::{GUEST_CID, HEADER, HOST_CID, Header, Op, STREAM};
        use super::super::{Connections, Mutex, Taking, announced, received, transmitted};

        const NEXT: u16 = 1;
        const WRITE: u16 = 2;
        const BUFFER: u64 = 0x10_0000;

        fn memory() -> GuestMemoryMmap {
            GuestMemoryMmap::from_ranges(&[(GuestAddress(0), 0x20_0000)]).expect("memory")
        }

        fn used(queue: &MockSplitQueue<'_, GuestMemoryMmap>) -> Vec<u32> {
            let count = queue.used().idx().load();
            (0..count)
                .map(|index| {
                    queue
                        .used()
                        .ring()
                        .ref_at(usize::from(index))
                        .expect("a used element")
                        .load()
                        .len()
                })
                .collect()
        }

        #[test]
        fn the_machine_s_packets_are_taken_until_the_answers_owed_fill_its_queue_and_stay_untaken_across_passes()
         {
            let memory = memory();
            let connections = Mutex::new(Connections::default());
            let stop = super::super::Stop::new().expect("a stop");
            connections.lock().expect("unpoisoned").ready();
            let tx = MockSplitQueue::create(&memory, GuestAddress(0), 1024);
            let chains: Vec<RawDescriptor> = (0..600u16)
                .map(|port| {
                    let at = BUFFER + u64::from(port) * 64;
                    let request = Header {
                        src_cid: GUEST_CID,
                        dst_cid: HOST_CID,
                        src_port: 5000 + u32::from(port),
                        dst_port: 99,
                        kind: STREAM,
                        op: Op::Request as u16,
                        buf_alloc: 1 << 16,
                        ..Header::default()
                    };
                    memory
                        .write_slice(&request.bytes(), GuestAddress(at))
                        .expect("room");
                    RawDescriptor::from(Split::new(at, HEADER as u32, 0, 0))
                })
                .collect();
            tx.add_desc_chains(&chains, 0).expect("the chains");
            let mut tx_queue = tx.create_queue().expect("a queue");
            let owed = usize::from(super::super::QUEUE_SIZE);

            let (used, _, taking) =
                transmitted(&memory, &mut tx_queue, &connections, Taking::Open, &stop)
                    .expect("served");
            assert!(used);
            assert_eq!(taking, Taking::Stopped);
            assert_eq!(usize::from(tx_queue.next_avail()), owed);

            let (used, _, taking) =
                transmitted(&memory, &mut tx_queue, &connections, taking, &stop).expect("served");
            assert!(
                !used,
                "nothing more is taken while the answers owed fill the queue"
            );
            assert_eq!(taking, Taking::Stopped);
            assert_eq!(usize::from(tx_queue.next_avail()), owed);

            let (_, _, taking) =
                transmitted(&memory, &mut tx_queue, &connections, Taking::Open, &stop)
                    .expect("served");
            assert_eq!(taking, Taking::Stopped);
            assert_eq!(usize::from(tx_queue.next_avail()), owed + 1);
        }

        #[test]
        fn a_request_from_the_machine_is_answered_with_a_reset_in_its_receive_buffers() {
            let memory = memory();
            let connections = Mutex::new(Connections::default());
            let stop = super::super::Stop::new().expect("a stop");
            connections.lock().expect("unpoisoned").ready();

            let tx = MockSplitQueue::create(&memory, GuestAddress(0), 16);
            let request = Header {
                src_cid: GUEST_CID,
                dst_cid: HOST_CID,
                src_port: 4321,
                dst_port: 99,
                kind: STREAM,
                op: Op::Request as u16,
                buf_alloc: 1 << 16,
                ..Header::default()
            };
            memory
                .write_slice(&request.bytes(), GuestAddress(BUFFER))
                .expect("room");
            tx.add_desc_chains(
                &[RawDescriptor::from(Split::new(BUFFER, HEADER as u32, 0, 0))],
                0,
            )
            .expect("a chain");
            let mut tx_queue = tx.create_queue().expect("a queue");
            assert!(
                transmitted(&memory, &mut tx_queue, &connections, Taking::Open, &stop)
                    .expect("served")
                    .0
            );
            assert_eq!(used(&tx), vec![0]);

            let rx = MockSplitQueue::create(&memory, GuestAddress(0x1_0000), 16);
            let mut rx_queue = rx.create_queue().expect("a queue");
            assert!(
                !received(&memory, &mut rx_queue, &connections, &stop)
                    .expect("served")
                    .0
            );
            rx.add_desc_chains(
                &[
                    RawDescriptor::from(Split::new(BUFFER + 0x1000, 20, WRITE | NEXT, 1)),
                    RawDescriptor::from(Split::new(BUFFER + 0x2000, 4096, WRITE, 0)),
                ],
                0,
            )
            .expect("a chain");
            let mut rx_queue = rx.create_queue().expect("a queue");
            assert!(
                received(&memory, &mut rx_queue, &connections, &stop)
                    .expect("served")
                    .0
            );
            assert_eq!(used(&rx), vec![HEADER as u32]);
            let mut bytes = [0u8; HEADER];
            memory
                .read_slice(&mut bytes[..20], GuestAddress(BUFFER + 0x1000))
                .expect("room");
            memory
                .read_slice(&mut bytes[20..], GuestAddress(BUFFER + 0x2000))
                .expect("room");
            let reset = Header::parse(&bytes).expect("a header");
            assert_eq!(reset.op, Op::Rst as u16);
            assert_eq!((reset.src_cid, reset.dst_cid), (HOST_CID, GUEST_CID));
            assert_eq!((reset.src_port, reset.dst_port), (99, 4321));
            assert!(
                !received(&memory, &mut rx_queue, &connections, &stop)
                    .expect("served")
                    .0
            );
            assert_eq!(rx_queue.next_avail(), 1);
        }

        #[test]
        fn the_event_queue_carries_a_transport_reset() {
            let memory = memory();
            let event = MockSplitQueue::create(&memory, GuestAddress(0), 16);
            let mut queue = event.create_queue().expect("a queue");
            assert!(!announced(&memory, &mut queue).expect("served"));
            memory
                .write_obj(0xffff_ffffu32, GuestAddress(BUFFER))
                .expect("room");
            event
                .add_desc_chains(&[RawDescriptor::from(Split::new(BUFFER, 4, WRITE, 0))], 0)
                .expect("a chain");
            let mut queue = event.create_queue().expect("a queue");
            assert!(announced(&memory, &mut queue).expect("served"));
            assert_eq!(used(&event), vec![4]);
            assert_eq!(
                memory.read_obj::<u32>(GuestAddress(BUFFER)).expect("room"),
                0
            );
        }
    }
}
