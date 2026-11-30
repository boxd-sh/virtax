use std::io::{self, Read};

pub const IC_REQ: u8 = 0x00;
pub const IC_RESP: u8 = 0x01;
pub const C2H_TERM_REQ: u8 = 0x03;
pub const CAPSULE_CMD: u8 = 0x04;
pub const CAPSULE_RESP: u8 = 0x05;
pub const H2C_DATA: u8 = 0x06;
pub const C2H_DATA: u8 = 0x07;
pub const R2T: u8 = 0x09;

pub const FLAG_HDGST: u8 = 0x01;
pub const FLAG_DDGST: u8 = 0x02;
pub const FLAG_LAST: u8 = 0x04;
pub const FLAG_SUCCESS: u8 = 0x08;

pub const SQE_LEN: usize = 64;
pub const CAPSULE_HLEN: usize = 8 + SQE_LEN;

#[derive(Clone, Copy, Debug)]
pub struct Header {
    pub kind: u8,
    pub flags: u8,
    pub hlen: u8,
    pub pdo: u8,
    pub plen: u32,
}

impl Header {
    pub fn parse(b: &[u8; 8]) -> Self {
        Self {
            kind: b[0],
            flags: b[1],
            hlen: b[2],
            pdo: b[3],
            plen: u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
        }
    }

    pub fn write(&self, out: &mut [u8]) {
        out[0] = self.kind;
        out[1] = self.flags;
        out[2] = self.hlen;
        out[3] = self.pdo;
        out[4..8].copy_from_slice(&self.plen.to_le_bytes());
    }
}

pub fn ic_req() -> [u8; 128] {
    let mut b = [0u8; 128];
    Header {
        kind: IC_REQ,
        flags: 0,
        hlen: 128,
        pdo: 0,
        plen: 128,
    }
    .write(&mut b);
    b
}

#[derive(Clone, Copy, Debug)]
pub struct IcResp {
    pub pfv: u16,
    pub cpda: u8,
    pub digests: u8,
    pub max_h2c_data: u32,
}

impl IcResp {
    pub fn parse(b: &[u8]) -> Self {
        Self {
            pfv: le16(b, 8),
            cpda: b[10],
            digests: b[11],
            max_h2c_data: le32(b, 12),
        }
    }
}

#[derive(Clone, Copy)]
pub struct Sqe(pub [u8; SQE_LEN]);

impl Sqe {
    pub fn new(opcode: u8) -> Self {
        let mut b = [0u8; SQE_LEN];
        b[0] = opcode;
        b[1] = 1 << 6;
        Self(b)
    }

    pub fn set_cid(&mut self, cid: u16) {
        self.0[2..4].copy_from_slice(&cid.to_le_bytes());
    }

    pub fn nsid(mut self, nsid: u32) -> Self {
        self.0[4..8].copy_from_slice(&nsid.to_le_bytes());
        self
    }

    pub fn byte(mut self, at: usize, v: u8) -> Self {
        self.0[at] = v;
        self
    }

    pub fn u16_at(mut self, at: usize, v: u16) -> Self {
        self.0[at..at + 2].copy_from_slice(&v.to_le_bytes());
        self
    }

    pub fn u32_at(mut self, at: usize, v: u32) -> Self {
        self.0[at..at + 4].copy_from_slice(&v.to_le_bytes());
        self
    }

    pub fn u64_at(mut self, at: usize, v: u64) -> Self {
        self.0[at..at + 8].copy_from_slice(&v.to_le_bytes());
        self
    }

    pub fn cdw(self, n: usize, v: u32) -> Self {
        self.u32_at(n * 4, v)
    }

    pub fn sgl(mut self, sgl: Sgl, len: u32) -> Self {
        let d = &mut self.0[24..40];
        d.fill(0);
        d[8..12].copy_from_slice(&len.to_le_bytes());
        d[15] = match sgl {
            Sgl::InCapsule => 0x01,
            Sgl::Transport => 0x5a,
        };
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sgl {
    InCapsule,
    Transport,
}

#[derive(Clone, Copy, Debug)]
pub struct Cqe {
    pub result: u64,
    pub sqhd: u16,
    pub sqid: u16,
    pub cid: u16,
    pub status: Status,
}

impl Cqe {
    pub fn parse(b: &[u8]) -> Self {
        Self {
            result: le64(b, 0),
            sqhd: le16(b, 8),
            sqid: le16(b, 10),
            cid: le16(b, 12),
            status: Status(le16(b, 14) >> 1),
        }
    }

    pub fn ok(&self) -> Result<u64, Status> {
        match self.status.0 & 0x7ff {
            0 => Ok(self.result),
            _ => Err(self.status),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("status type {:#x} code {:#04x}{}", self.kind(), self.code(), if self.dnr() { " (do not retry)" } else { "" })]
pub struct Status(pub u16);

impl Status {
    pub fn code(self) -> u8 {
        (self.0 & 0xff) as u8
    }

    pub fn kind(self) -> u8 {
        ((self.0 >> 8) & 0x7) as u8
    }

    pub fn dnr(self) -> bool {
        self.0 & (1 << 14) != 0
    }
}

impl std::fmt::Debug for Status {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct DataHeader {
    pub cid: u16,
    pub ttag: u16,
    pub offset: u32,
    pub len: u32,
}

impl DataHeader {
    pub fn parse(b: &[u8]) -> Self {
        Self {
            cid: le16(b, 8),
            ttag: le16(b, 10),
            offset: le32(b, 12),
            len: le32(b, 16),
        }
    }
}

pub fn h2c_data(cid: u16, ttag: u16, offset: u32, len: u32, last: bool, pdo: u8) -> Vec<u8> {
    let mut b = vec![0u8; usize::from(pdo)];
    Header {
        kind: H2C_DATA,
        flags: if last { FLAG_LAST } else { 0 },
        hlen: 24,
        pdo,
        plen: u32::from(pdo) + len,
    }
    .write(&mut b);
    b[8..10].copy_from_slice(&cid.to_le_bytes());
    b[10..12].copy_from_slice(&ttag.to_le_bytes());
    b[12..16].copy_from_slice(&offset.to_le_bytes());
    b[16..20].copy_from_slice(&len.to_le_bytes());
    b
}

pub fn capsule(sqe: &Sqe, data: usize, pdo: u8) -> Vec<u8> {
    let start = if data == 0 {
        CAPSULE_HLEN
    } else {
        usize::from(pdo)
    };
    let mut b = vec![0u8; start];
    Header {
        kind: CAPSULE_CMD,
        flags: 0,
        hlen: CAPSULE_HLEN as u8,
        pdo: if data == 0 { 0 } else { pdo },
        plen: (start + data) as u32,
    }
    .write(&mut b);
    b[8..CAPSULE_HLEN].copy_from_slice(&sqe.0);
    b
}

pub fn read_header(r: &mut impl Read) -> io::Result<Header> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(Header::parse(&b))
}

pub fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

pub fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

pub fn le64(b: &[u8], at: usize) -> u64 {
    u64::from(le32(b, at)) | (u64::from(le32(b, at + 4)) << 32)
}

pub fn align_up(n: usize, to: usize) -> usize {
    n.div_ceil(to) * to
}
