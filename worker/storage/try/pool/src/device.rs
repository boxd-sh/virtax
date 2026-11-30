use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::controller::{Controller, ControllerInfo, Error, Identity, Namespace, QueueSpec};
use crate::pdu::{Cqe, Sqe};
use crate::queue::{Broken, Data, Done, Queue};

#[derive(Clone, Debug)]
pub struct Options {
    pub addrs: Vec<SocketAddr>,
    pub subnqn: String,
    pub identity: Identity,
    pub nguid: [u8; 16],
    pub queues_per_path: u16,
    pub depth: u16,
    pub kato_ms: u32,
    pub max_transfer: Option<usize>,
}

#[derive(Debug)]
pub enum Io {
    Read {
        lba: u64,
        blocks: u32,
    },
    ReadInto {
        lba: u64,
        buf: Vec<u8>,
    },
    Write {
        lba: u64,
        data: Arc<Vec<u8>>,
        start: usize,
        len: usize,
        fua: bool,
    },
    WriteZeroes {
        lba: u64,
        blocks: u32,
        deallocate: bool,
    },
    Deallocate {
        ranges: Vec<(u64, u32)>,
    },
    Flush,
}

pub struct Path {
    pub addr: SocketAddr,
    pub cntlid: u16,
    pub queues: (u16, u16),
    pub alive: Arc<AtomicBool>,
    pub first_queue: usize,
    pub io_queues: usize,
    stop: Arc<AtomicBool>,
    keeper: Option<JoinHandle<()>>,
}

pub struct Device {
    pub ns: Namespace,
    pub info: ControllerInfo,
    pub cap: u64,
    pub max_bytes: usize,
    pub paths: Vec<Path>,
    pub queues: Vec<Queue>,
    free: Vec<Vec<u16>>,
    specs: Vec<(QueueSpec, u16)>,
    tx: mpsc::Sender<Done>,
    depth: u16,
    slots: Vec<Vec<(u64, Instant)>>,
    next: usize,
    done: Receiver<Done>,
    pub inflight: usize,
}

pub struct Completion {
    pub tag: u64,
    pub latency: Duration,
    pub queue: usize,
    pub result: Result<Cqe, Broken>,
    pub data: Data,
}

impl Device {
    pub fn open(o: &Options) -> Result<Self, Error> {
        let (tx, done) = mpsc::channel();
        let mut paths = Vec::new();
        let mut queues = Vec::new();
        let mut first: Option<(Namespace, ControllerInfo, u64)> = None;
        let mut depth_all = o.depth;
        let mut specs = Vec::new();
        for &addr in &o.addrs {
            let mut c = Controller::connect(addr, &o.subnqn, &o.identity, o.kato_ms)?;
            let ns = c
                .namespaces()?
                .into_iter()
                .find(|n| n.nguid == o.nguid)
                .ok_or_else(|| Error::Target(format!("no namespace with that NGUID at {addr}")))?;
            let got = c.set_queues(o.queues_per_path)?;
            let n = o.queues_per_path.min(got.0).min(got.1);
            let depth = o.depth.min(((c.cap & 0xffff) as u16).saturating_add(1));
            depth_all = depth_all.min(depth);
            for qid in 1..=n {
                let index = queues.len();
                queues.push(c.io_queue(qid, depth, index, tx.clone())?);
                specs.push((c.queue_spec(), qid));
            }
            if first.is_none() {
                first = Some((ns, c.info.clone(), c.cap));
            }
            let cntlid = c.cntlid;
            let alive = Arc::new(AtomicBool::new(true));
            let stop = Arc::new(AtomicBool::new(false));
            let keeper = keep_alive(c, alive.clone(), stop.clone());
            paths.push(Path {
                addr,
                cntlid,
                queues: got,
                alive,
                first_queue: queues.len() - usize::from(n),
                io_queues: usize::from(n),
                stop,
                keeper: Some(keeper),
            });
        }
        let (ns, info, cap) = first.ok_or_else(|| Error::Target("no addresses".into()))?;
        let page = 1usize << (12 + ((cap >> 48) & 0xf));
        let max_bytes = match (info.mdts, o.max_transfer) {
            (0, Some(m)) => m,
            (0, None) => 1 << 20,
            (m, Some(want)) => want.min(page << m),
            (m, None) => page << m,
        };
        let depth = usize::from(depth_all);
        let free = queues
            .iter()
            .map(|_| (0..depth as u16 - 1).rev().collect())
            .collect();
        let slots = queues
            .iter()
            .map(|_| vec![(0, Instant::now()); depth])
            .collect();
        Ok(Self {
            specs,
            tx,
            depth: depth_all,
            slots,
            ns,
            info,
            cap,
            max_bytes,
            paths,
            queues,
            free,
            next: 0,
            done,
            inflight: 0,
        })
    }

    pub fn block(&self) -> usize {
        1 << self.ns.lba_shift
    }

    pub fn bytes(&self) -> u64 {
        self.ns.blocks << self.ns.lba_shift
    }

    fn pick(&mut self) -> Option<usize> {
        let n = self.queues.len();
        for i in 0..n {
            let q = (self.next + i) % n;
            if !self.free[q].is_empty() && !self.queues[q].is_broken() {
                self.next = (q + 1) % n;
                return Some(q);
            }
        }
        None
    }

    pub fn has_room(&mut self) -> bool {
        let n = self.queues.len();
        (0..n).any(|q| !self.free[q].is_empty() && !self.queues[q].is_broken())
    }

    pub fn submit(&mut self, io: Io, tag: u64) -> Result<usize, Error> {
        let q = self
            .pick()
            .ok_or_else(|| Error::Target("no queue has room".into()))?;
        let nsid = self.ns.nsid;
        let (sqe, data) = match io {
            Io::Read { lba, blocks } => (
                rw(0x02, nsid, lba, blocks, false),
                Data::Read(vec![0u8; (blocks as usize) << self.ns.lba_shift]),
            ),
            Io::ReadInto { lba, buf } => {
                let blocks = (buf.len() >> self.ns.lba_shift) as u32;
                (rw(0x02, nsid, lba, blocks, false), Data::Read(buf))
            }
            Io::Write {
                lba,
                data,
                start,
                len,
                fua,
            } => {
                let blocks = (len >> self.ns.lba_shift) as u32;
                (
                    rw(0x01, nsid, lba, blocks, fua),
                    Data::Write(data, start, len),
                )
            }
            Io::WriteZeroes {
                lba,
                blocks,
                deallocate,
            } => {
                let mut cdw12 = blocks - 1;
                if deallocate {
                    cdw12 |= 1 << 25;
                }
                (
                    Sqe::new(0x08)
                        .nsid(nsid)
                        .cdw(10, lba as u32)
                        .cdw(11, (lba >> 32) as u32)
                        .cdw(12, cdw12),
                    Data::None,
                )
            }
            Io::Deallocate { ranges } => {
                let mut d = vec![0u8; ranges.len() * 16];
                for (i, (lba, blocks)) in ranges.iter().enumerate() {
                    d[i * 16 + 4..i * 16 + 8].copy_from_slice(&blocks.to_le_bytes());
                    d[i * 16 + 8..i * 16 + 16].copy_from_slice(&lba.to_le_bytes());
                }
                let len = d.len();
                (
                    Sqe::new(0x09)
                        .nsid(nsid)
                        .cdw(10, ranges.len() as u32 - 1)
                        .cdw(11, 1 << 2),
                    Data::Write(Arc::new(d), 0, len),
                )
            }
            Io::Flush => (Sqe::new(0x00).nsid(nsid), Data::None),
        };
        let cid = self.free[q]
            .pop()
            .ok_or_else(|| Error::Target("no command id free".into()))?;
        self.slots[q][usize::from(cid)] = (tag, Instant::now());
        self.inflight += 1;
        self.queues[q].submit(cid, sqe, data)?;
        Ok(q)
    }

    pub fn wait(&mut self, timeout: Duration) -> Result<Completion, Error> {
        match self.done.recv_timeout(timeout) {
            Ok(d) => {
                self.free[d.queue].push(d.cid);
                self.inflight -= 1;
                let (tag, at) = self.slots[d.queue][usize::from(d.cid)];
                Ok(Completion {
                    tag,
                    queue: d.queue,
                    latency: at.elapsed(),
                    result: d.result,
                    data: d.data,
                })
            }
            Err(RecvTimeoutError::Timeout) => Err(Error::Timeout("I/O")),
            Err(RecvTimeoutError::Disconnected) => {
                Err(Broken::Lost("all queues gone".into()).into())
            }
        }
    }

    pub fn run(&mut self, ios: Vec<Io>) -> Result<Vec<Data>, Error> {
        let n = ios.len();
        let mut out: Vec<Data> = (0..n).map(|_| Data::None).collect();
        let mut it = ios.into_iter().enumerate();
        let mut first_err = None;
        let mut left = n;
        while left > 0 {
            while first_err.is_none() && self.has_room() {
                let Some((i, io)) = it.next() else { break };
                if let Err(e) = self.submit(io, i as u64) {
                    first_err = Some(e);
                    left -= 1;
                }
            }
            if self.inflight == 0 {
                break;
            }
            let c = self.wait(Duration::from_secs(30))?;
            left -= 1;
            match c.result {
                Ok(cqe) => {
                    if let Err(status) = cqe.ok() {
                        first_err.get_or_insert(Error::Status {
                            what: "I/O",
                            status,
                        });
                    }
                }
                Err(b) => {
                    first_err.get_or_insert(Error::Broken(b));
                }
            }
            out[c.tag as usize] = c.data;
        }
        match first_err {
            Some(e) => Err(e),
            None => Ok(out),
        }
    }

    pub fn read_at(&mut self, offset: u64, len: usize) -> Result<Vec<u8>, Error> {
        let shift = self.ns.lba_shift;
        let step = self.max_bytes;
        let ios: Vec<Io> = (0..len)
            .step_by(step)
            .map(|at| Io::Read {
                lba: (offset + at as u64) >> shift,
                blocks: ((len - at).min(step) >> shift) as u32,
            })
            .collect();
        let mut out = Vec::with_capacity(len);
        for d in self.run(ios)? {
            if let Data::Read(b) = d {
                out.extend_from_slice(&b);
            }
        }
        Ok(out)
    }

    pub fn write_at(&mut self, offset: u64, data: Arc<Vec<u8>>) -> Result<(), Error> {
        let shift = self.ns.lba_shift;
        let step = self.max_bytes;
        let len = data.len();
        let ios: Vec<Io> = (0..len)
            .step_by(step)
            .map(|at| Io::Write {
                lba: (offset + at as u64) >> shift,
                data: data.clone(),
                start: at,
                len: (len - at).min(step),
                fua: false,
            })
            .collect();
        self.run(ios).map(|_| ())
    }

    pub fn reconnect_queue(&mut self, q: usize) -> Result<(), Error> {
        let (spec, qid) = self.specs[q].clone();
        let fresh = spec.connect(qid, self.depth, q, self.tx.clone())?;
        self.queues[q] = fresh;
        Ok(())
    }

    pub fn kill_queue(&self, q: usize) {
        if let Some(q) = self.queues.get(q) {
            q.kill();
        }
    }

    pub fn close(mut self) {
        for p in &self.paths {
            p.stop.store(true, Ordering::Release);
        }
        for p in &mut self.paths {
            if let Some(k) = p.keeper.take() {
                let _ = k.join();
            }
        }
    }
}

fn rw(op: u8, nsid: u32, lba: u64, blocks: u32, fua: bool) -> Sqe {
    let mut cdw12 = blocks - 1;
    if fua {
        cdw12 |= 1 << 30;
    }
    Sqe::new(op)
        .nsid(nsid)
        .cdw(10, lba as u32)
        .cdw(11, (lba >> 32) as u32)
        .cdw(12, cdw12)
}

fn keep_alive(c: Controller, alive: Arc<AtomicBool>, stop: Arc<AtomicBool>) -> JoinHandle<()> {
    let every = Duration::from_millis(u64::from(c.kato_ms.max(1000)) / 2);
    thread::spawn(move || {
        let mut c = c;
        let mut last = Instant::now();
        while !stop.load(Ordering::Acquire) {
            thread::sleep(Duration::from_millis(50));
            if last.elapsed() >= every {
                last = Instant::now();
                if c.keep_alive().is_err() {
                    alive.store(false, Ordering::Release);
                }
            }
        }
        let _ = c.shutdown();
    })
}
