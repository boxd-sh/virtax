use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;

const TUNSETIFF: libc::c_ulong = 0x4004_54ca;
const TUNSETOFFLOAD: libc::c_ulong = 0x4004_54d0;
const TUNSETVNETHDRSZ: libc::c_ulong = 0x4004_54d8;
const IFF_TAP: i16 = 0x0002;
const IFF_NO_PI: i16 = 0x1000;
const IFF_VNET_HDR: i16 = 0x4000;
const IFF_MULTI_QUEUE: i16 = 0x0100;
pub const HEADER: i32 = 12;

pub const OFFLOAD_CSUM: u32 = 0x01;
pub const OFFLOAD_TSO4: u32 = 0x02;
pub const OFFLOAD_TSO6: u32 = 0x04;
pub const OFFLOAD_TSO_ECN: u32 = 0x08;

#[repr(C)]
struct Request {
    name: [u8; 16],
    flags: i16,
    padding: [u8; 22],
}

pub struct Queues(pub Vec<File>);

fn attach(name: &str, multi: bool) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open("/dev/net/tun")?;
    let mut request = Request {
        name: [0; 16],
        flags: IFF_TAP | IFF_NO_PI | IFF_VNET_HDR | if multi { IFF_MULTI_QUEUE } else { 0 },
        padding: [0; 22],
    };
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() >= request.name.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("not a tap name: {name}"),
        ));
    }
    request.name[..bytes.len()].copy_from_slice(bytes);
    // SAFETY: the request is a valid ifreq for TUNSETIFF and outlives the call.
    if unsafe { libc::ioctl(file.as_raw_fd(), TUNSETIFF, &raw mut request) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let size: libc::c_int = HEADER;
    // SAFETY: TUNSETVNETHDRSZ reads one int through the pointer, which outlives the call.
    if unsafe { libc::ioctl(file.as_raw_fd(), TUNSETVNETHDRSZ, &raw const size) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(file)
}

impl Queues {
    pub fn open(name: &str, wanted: usize) -> io::Result<Self> {
        match attach(name, true) {
            Ok(first) => {
                let mut queues = vec![first];
                while queues.len() < wanted {
                    queues.push(attach(name, true)?);
                }
                Ok(Self(queues))
            }
            Err(error) if error.raw_os_error() == Some(libc::EINVAL) => {
                Ok(Self(vec![attach(name, false)?]))
            }
            Err(error) => Err(error),
        }
    }

    pub fn offload(&self, flags: u32) -> io::Result<()> {
        for file in &self.0 {
            // SAFETY: TUNSETOFFLOAD takes its argument by value; the descriptor is a tap.
            if unsafe { libc::ioctl(file.as_raw_fd(), TUNSETOFFLOAD, libc::c_ulong::from(flags)) }
                < 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}
