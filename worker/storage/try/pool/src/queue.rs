use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use crate::pdu::{self, Cqe, DataHeader, Header, IcResp, Sgl, Sqe};

#[derive(Debug)]
pub enum Data {
    None,
    Read(Vec<u8>),
    Write(Arc<Vec<u8>>, usize, usize),
}

impl Data {
    fn len(&self) -> usize {
        match self {
            Data::None => 0,
            Data::Read(b) => b.len(),
            Data::Write(_, _, len) => *len,
        }
    }
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum Broken {
    #[error("connection lost: {0}")]
    Lost(String),
    #[error("target ended the connection: fatal error status {0:#x}")]
    Terminated(u16),
    #[error("protocol: {0}")]
    Protocol(String),
}

#[derive(Debug)]
pub struct Done {
    pub queue: usize,
    pub cid: u16,
    pub result: Result<Cqe, Broken>,
    pub data: Data,
}

struct Pending {
    data: Data,
}

struct Shared {
    writer: Mutex<TcpStream>,
    pending: Mutex<HashMap<u16, Pending>>,
    broken: AtomicBool,
    done: Mutex<Sender<Done>>,
}

impl Shared {
    fn send(&self, d: Done) {
        let _ = self.done.lock().unwrap_or_else(|e| e.into_inner()).send(d);
    }

    fn writer(&self) -> MutexGuard<'_, TcpStream> {
        self.writer.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn pending(&self) -> MutexGuard<'_, HashMap<u16, Pending>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }
}

struct Send2h {
    cid: u16,
    ttag: u16,
    offset: u32,
    len: u32,
    buf: Arc<Vec<u8>>,
    start: usize,
}

pub struct Queue {
    pub index: usize,
    pub addr: SocketAddr,
    pub ic: IcResp,
    pub in_capsule: usize,
    shared: Arc<Shared>,
    stream: TcpStream,
}

impl Queue {
    pub fn open(addr: SocketAddr, index: usize, done: Sender<Done>) -> io::Result<Self> {
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
        stream.set_nodelay(true)?;
        stream.write_all(&pdu::ic_req())?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut resp = [0u8; 128];
        stream.read_exact(&mut resp)?;
        stream.set_read_timeout(None)?;
        let h = Header::parse(&[
            resp[0], resp[1], resp[2], resp[3], resp[4], resp[5], resp[6], resp[7],
        ]);
        if h.kind != pdu::IC_RESP {
            return Err(io::Error::other(format!(
                "expected ICResp, got PDU type {:#x}",
                h.kind
            )));
        }
        let ic = IcResp::parse(&resp);
        let shared = Arc::new(Shared {
            writer: Mutex::new(stream.try_clone()?),
            pending: Mutex::new(HashMap::new()),
            broken: AtomicBool::new(false),
            done: Mutex::new(done),
        });
        let (h2c_tx, h2c_rx) = mpsc::channel::<Send2h>();
        let pdo = pdu::align_up(24, (usize::from(ic.cpda) + 1) * 4) as u8;
        {
            let shared = shared.clone();
            let max = ic.max_h2c_data;
            thread::Builder::new()
                .name(format!("h2c-{index}"))
                .spawn(move || send_h2c(&shared, &h2c_rx, max, pdo))?;
        }
        {
            let shared = shared.clone();
            let stream = stream.try_clone()?;
            thread::Builder::new()
                .name(format!("rx-{index}"))
                .spawn(move || receive(index, stream, &shared, &h2c_tx))?;
        }
        Ok(Self {
            index,
            addr,
            ic,
            in_capsule: 8192,
            shared,
            stream,
        })
    }

    pub fn is_broken(&self) -> bool {
        self.shared.broken.load(Ordering::Acquire)
    }

    pub fn submit(&self, cid: u16, mut sqe: Sqe, data: Data) -> Result<(), Broken> {
        if self.is_broken() {
            return Err(Broken::Lost("queue is broken".into()));
        }
        sqe.set_cid(cid);
        let len = data.len();
        let inline = match &data {
            Data::Write(buf, start, len) if *len <= self.in_capsule => {
                Some((buf.clone(), *start, *len))
            }
            _ => None,
        };
        let sqe = match inline {
            Some(_) => sqe.sgl(Sgl::InCapsule, len as u32),
            None => sqe.sgl(Sgl::Transport, len as u32),
        };
        let pdo = pdu::align_up(pdu::CAPSULE_HLEN, (usize::from(self.ic.cpda) + 1) * 4) as u8;
        let mut pdu_bytes = pdu::capsule(&sqe, inline.as_ref().map_or(0, |i| i.2), pdo);
        if let Some((buf, start, len)) = &inline {
            pdu_bytes.extend_from_slice(&buf[*start..*start + *len]);
        }
        self.shared.pending().insert(cid, Pending { data });
        let r = self.shared.writer().write_all(&pdu_bytes);
        r.map_err(|e| Broken::Lost(e.to_string()))
    }

    pub fn retarget(&self, done: Sender<Done>) {
        *self.shared.done.lock().unwrap_or_else(|e| e.into_inner()) = done;
    }

    pub fn kill(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        self.kill();
    }
}

fn send_h2c(shared: &Shared, rx: &Receiver<Send2h>, max: u32, pdo: u8) {
    while let Ok(job) = rx.recv() {
        let max = if max == 0 { job.len } else { max };
        let mut done = 0u32;
        let mut w = shared.writer();
        while done < job.len {
            let n = (job.len - done).min(max);
            let last = done + n == job.len;
            let head = pdu::h2c_data(job.cid, job.ttag, job.offset + done, n, last, pdo);
            let at = job.start + (job.offset + done) as usize;
            let ok = w
                .write_all(&head)
                .and_then(|()| w.write_all(&job.buf[at..at + n as usize]));
            if ok.is_err() {
                return;
            }
            done += n;
        }
    }
}

fn receive(index: usize, mut stream: TcpStream, shared: &Shared, h2c: &Sender<Send2h>) {
    let mut local: HashMap<u16, Pending> = HashMap::new();
    let err = loop {
        match step(&mut stream, shared, &mut local, index, h2c) {
            Ok(()) => {}
            Err(e) => break e,
        }
    };
    shared.broken.store(true, Ordering::Release);
    let _ = stream.shutdown(Shutdown::Both);
    let rest: Vec<(u16, Pending)> = local.drain().chain(shared.pending().drain()).collect();
    for (cid, p) in rest {
        shared.send(Done {
            queue: index,
            cid,
            result: Err(err.clone()),
            data: p.data,
        });
    }
}

fn take<'a>(
    local: &'a mut HashMap<u16, Pending>,
    shared: &Shared,
    cid: u16,
) -> Result<&'a mut Pending, Broken> {
    match local.entry(cid) {
        std::collections::hash_map::Entry::Occupied(e) => Ok(e.into_mut()),
        std::collections::hash_map::Entry::Vacant(e) => {
            let p = shared
                .pending()
                .remove(&cid)
                .ok_or_else(|| Broken::Protocol(format!("PDU for unknown command {cid}")))?;
            Ok(e.insert(p))
        }
    }
}

fn step(
    s: &mut TcpStream,
    shared: &Shared,
    local: &mut HashMap<u16, Pending>,
    index: usize,
    h2c: &Sender<Send2h>,
) -> Result<(), Broken> {
    let lost = |e: io::Error| Broken::Lost(e.to_string());
    let h = pdu::read_header(s).map_err(lost)?;
    let mut head = [0u8; 128];
    let hlen = usize::from(h.hlen);
    if !(8..=128).contains(&hlen) || h.plen < u32::from(h.hlen) {
        return Err(Broken::Protocol(format!("bad header {h:?}")));
    }
    s.read_exact(&mut head[8..hlen]).map_err(lost)?;
    if h.flags & pdu::FLAG_HDGST != 0 || h.flags & pdu::FLAG_DDGST != 0 {
        return Err(Broken::Protocol("digest present but not negotiated".into()));
    }
    match h.kind {
        pdu::CAPSULE_RESP => {
            let cqe = Cqe::parse(&head[8..24]);
            let p = match local.remove(&cqe.cid) {
                Some(p) => p,
                None => shared.pending().remove(&cqe.cid).ok_or_else(|| {
                    Broken::Protocol(format!("response for unknown command {}", cqe.cid))
                })?,
            };
            shared.send(Done {
                queue: index,
                cid: cqe.cid,
                result: Ok(cqe),
                data: p.data,
            });
        }
        pdu::C2H_DATA => {
            let d = DataHeader::parse(&head);
            let pad = usize::from(h.pdo).saturating_sub(hlen);
            if pad > 0 {
                let mut skip = vec![0u8; pad];
                s.read_exact(&mut skip).map_err(lost)?;
            }
            let p = take(local, shared, d.cid)?;
            let Data::Read(buf) = &mut p.data else {
                return Err(Broken::Protocol(format!(
                    "data for command {} that reads nothing",
                    d.cid
                )));
            };
            let (at, len) = (d.offset as usize, d.len as usize);
            if at + len > buf.len() {
                return Err(Broken::Protocol(format!(
                    "data {at}+{len} past buffer {}",
                    buf.len()
                )));
            }
            s.read_exact(&mut buf[at..at + len]).map_err(lost)?;
            if h.flags & pdu::FLAG_SUCCESS != 0 {
                let p = local.remove(&d.cid).ok_or_else(|| {
                    Broken::Protocol(format!("lost command {} after its data", d.cid))
                })?;
                let mut fake = [0u8; 16];
                fake[12..14].copy_from_slice(&d.cid.to_le_bytes());
                shared.send(Done {
                    queue: index,
                    cid: d.cid,
                    result: Ok(Cqe::parse(&fake)),
                    data: p.data,
                });
            }
        }
        pdu::R2T => {
            let d = DataHeader::parse(&head);
            let p = take(local, shared, d.cid)?;
            let Data::Write(buf, start, len) = &p.data else {
                return Err(Broken::Protocol(format!(
                    "R2T for command {} that writes nothing",
                    d.cid
                )));
            };
            if (d.offset + d.len) as usize > *len {
                return Err(Broken::Protocol("R2T past the data".into()));
            }
            let _ = h2c.send(Send2h {
                cid: d.cid,
                ttag: d.ttag,
                offset: d.offset,
                len: d.len,
                buf: buf.clone(),
                start: *start,
            });
        }
        pdu::C2H_TERM_REQ => {
            return Err(Broken::Terminated(pdu::le16(&head, 8)));
        }
        other => {
            return Err(Broken::Protocol(format!("unexpected PDU type {other:#x}")));
        }
    }
    Ok(())
}
