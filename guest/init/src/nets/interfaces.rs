use std::ffi::{CStr, c_char, c_short, c_ulong};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};

use nix::sys::socket::{AddressFamily, SockFlag, SockType, socket};

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Net {
    pub name: String,
    pub index: u32,
}

impl std::fmt::Display for Net {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.name)
    }
}

pub fn nets() -> io::Result<Vec<Net>> {
    // SAFETY: if_nameindex returns a list ending in a zero index, or null on failure.
    let list = unsafe { libc::if_nameindex() };
    if list.is_null() {
        return Err(io::Error::last_os_error());
    }
    let mut names = Vec::new();
    let mut at = list;
    // SAFETY: every entry up to the one with index zero is valid, with a NUL-terminated name.
    while let Some(entry) = unsafe { at.as_ref() }
        && entry.if_index != 0
    {
        // SAFETY: as above.
        let name = unsafe { CStr::from_ptr(entry.if_name) };
        names.push(Net {
            name: name.to_string_lossy().into_owned(),
            index: entry.if_index,
        });
        // SAFETY: the entry is not the last, so the next one is in the list.
        at = unsafe { at.add(1) };
    }
    // SAFETY: the list came from if_nameindex and is freed once.
    unsafe { libc::if_freenameindex(list) };
    let control = control()?;
    Ok(names
        .into_iter()
        .filter(|net| {
            flags(&control, net)
                .is_ok_and(|flags| flags & c_short::try_from(libc::IFF_LOOPBACK).unwrap_or(0) == 0)
        })
        .collect())
}

fn control() -> io::Result<OwnedFd> {
    socket(
        AddressFamily::Inet,
        SockType::Datagram,
        SockFlag::SOCK_CLOEXEC,
        None,
    )
    .map_err(io::Error::from)
}

fn named(net: &Net) -> io::Result<libc::ifreq> {
    // SAFETY: ifreq is plain data, valid when zeroed.
    let mut request: libc::ifreq = unsafe { std::mem::zeroed() };
    let name = net.name.as_bytes();
    if name.len() >= request.ifr_name.len() {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    for (to, from) in request.ifr_name.iter_mut().zip(name) {
        *to = c_char::from_ne_bytes([*from]);
    }
    Ok(request)
}

fn ask<T>(control: &OwnedFd, request: c_ulong, value: &mut T) -> io::Result<()> {
    // SAFETY: each request this module makes takes a pointer to the structure it is given.
    match unsafe { libc::ioctl(control.as_raw_fd(), request, std::ptr::from_mut(value)) } {
        -1 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

fn flags(control: &OwnedFd, net: &Net) -> io::Result<c_short> {
    let mut request = named(net)?;
    ask(control, libc::SIOCGIFFLAGS, &mut request)?;
    // SAFETY: SIOCGIFFLAGS fills the flags.
    Ok(unsafe { request.ifr_ifru.ifru_flags })
}

pub fn is_up(net: &Net) -> io::Result<bool> {
    let control = control()?;
    Ok(flags(&control, net)? & c_short::try_from(libc::IFF_UP).unwrap_or(1) != 0)
}

pub fn up(net: &Net) -> io::Result<()> {
    let control = control()?;
    let mut request = named(net)?;
    let flags = flags(&control, net)?;
    request.ifr_ifru.ifru_flags = flags | c_short::try_from(libc::IFF_UP).unwrap_or(1);
    ask(&control, libc::SIOCSIFFLAGS, &mut request)
}

/// The name of the driver behind `net`, as the kernel tells it (ethtool's
/// driver information): `virtio_net` for one of the machine's own nets.
pub fn driver(net: &Net) -> io::Result<String> {
    const SIOCETHTOOL: c_ulong = 0x8946;
    const ETHTOOL_GDRVINFO: u32 = 0x3;
    /// struct ethtool_drvinfo.
    #[repr(C)]
    struct DriverInfo {
        cmd: u32,
        driver: [u8; 32],
        rest: [u8; 160],
    }
    let control = control()?;
    let mut info = DriverInfo {
        cmd: ETHTOOL_GDRVINFO,
        driver: [0; 32],
        rest: [0; 160],
    };
    let mut request = named(net)?;
    request.ifr_ifru.ifru_data = std::ptr::from_mut(&mut info).cast();
    ask(&control, SIOCETHTOOL, &mut request)?;
    let end = info
        .driver
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(info.driver.len());
    Ok(String::from_utf8_lossy(&info.driver[..end]).into_owned())
}

pub fn loopback() -> io::Result<()> {
    up(&Net {
        name: "lo".to_owned(),
        index: 0,
    })
}

pub fn hardware(net: &Net) -> io::Result<[u8; 6]> {
    let control = control()?;
    let mut request = named(net)?;
    ask(&control, libc::SIOCGIFHWADDR, &mut request)?;
    // SAFETY: SIOCGIFHWADDR fills the hardware address.
    let data = unsafe { request.ifr_ifru.ifru_hwaddr }.sa_data;
    let mut hardware = [0; 6];
    for (to, from) in hardware.iter_mut().zip(data) {
        *to = from.to_ne_bytes()[0];
    }
    Ok(hardware)
}
