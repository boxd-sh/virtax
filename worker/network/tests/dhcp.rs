use std::ffi::CString;
use std::io;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::ffi::OsStrExt;

use aya::EbpfLoader;
use aya::maps::{Array, HashMap};
use aya::programs::SchedClassifier;
use virtax_network_maps::{Address, Config, Hardware, Tap, hardware, names};

const BPF_PROG_TEST_RUN: libc::c_long = 10;
const TC_ACT_SHOT: u32 = 2;
const TC_ACT_REDIRECT: u32 = 7;
// BPF_PROG_TEST_RUN runs a tc program on a packet that arrives on the loopback device.
const LOOPBACK: u32 = 1;

const GATEWAY: Address = [10, 10, 0, 1];
const ADDRESS: Address = [10, 10, 3, 7];
const NAME_SERVERS: [Address; 2] = [[10, 10, 0, 53], [9, 9, 9, 9]];
const MTU: u16 = 1450;
const XID: [u8; 4] = [0xde, 0xad, 0xbe, 0xef];

const DISCOVER: u8 = 1;
const OFFER: u8 = 2;
const REQUEST: u8 = 3;
const ACK: u8 = 5;
const NAK: u8 = 6;
const RELEASE: u8 = 7;

const ANSWER: usize = 342;
const BOOTP: usize = 42;
const OPTIONS: usize = BOOTP + 240;

#[repr(C)]
#[derive(Default)]
struct TestRun {
    prog_fd: u32,
    retval: u32,
    data_size_in: u32,
    data_size_out: u32,
    data_in: u64,
    data_out: u64,
    repeat: u32,
    duration: u32,
    ctx_size_in: u32,
    ctx_size_out: u32,
    ctx_in: u64,
    ctx_out: u64,
    flags: u32,
    cpu: u32,
    batch_size: u32,
    _pad: u32,
}

struct Ran {
    action: u32,
    packet: Vec<u8>,
}

#[derive(Clone, Copy)]
enum Delivery {
    Unicast,
    Broadcast,
}

struct Question {
    kind: u8,
    delivery: Delivery,
    requested: Option<Address>,
    ciaddr: Address,
    size: usize,
}

impl Question {
    fn packet(&self) -> Vec<u8> {
        let client = hardware(ADDRESS);
        let mut packet = vec![0u8; self.size];
        packet[..6].copy_from_slice(&[0xff; 6]);
        packet[6..12].copy_from_slice(&client);
        packet[12..14].copy_from_slice(&[0x08, 0x00]);
        packet[14] = 0x45;
        packet[16..18].copy_from_slice(&u16::try_from(self.size - 14).unwrap_or(0).to_be_bytes());
        packet[22] = 64;
        packet[23] = 17;
        packet[30..34].copy_from_slice(&[255; 4]);
        packet[34..36].copy_from_slice(&68u16.to_be_bytes());
        packet[36..38].copy_from_slice(&67u16.to_be_bytes());
        packet[38..40].copy_from_slice(&u16::try_from(self.size - 34).unwrap_or(0).to_be_bytes());
        packet[BOOTP..BOOTP + 3].copy_from_slice(&[1, 1, 6]);
        packet[BOOTP + 4..BOOTP + 8].copy_from_slice(&XID);
        if let Delivery::Broadcast = self.delivery {
            packet[BOOTP + 10] = 0x80;
        }
        packet[BOOTP + 12..BOOTP + 16].copy_from_slice(&self.ciaddr);
        packet[BOOTP + 28..BOOTP + 34].copy_from_slice(&client);
        packet[BOOTP + 236..OPTIONS].copy_from_slice(&[99, 130, 83, 99]);
        let mut options = vec![53, 1, self.kind, 61, 7, 1];
        options.extend_from_slice(&client);
        options.extend_from_slice(&[0, 0, 12, 4, b'v', b'x', b'-', b'1', 55, 4, 1, 3, 6, 26]);
        if let Some(requested) = self.requested {
            options.extend_from_slice(&[50, 4]);
            options.extend_from_slice(&requested);
        }
        options.push(255);
        packet[OPTIONS..OPTIONS + options.len()].copy_from_slice(&options);
        packet
    }
}

fn discover(delivery: Delivery) -> Question {
    Question {
        kind: DISCOVER,
        delivery,
        requested: None,
        ciaddr: [0; 4],
        size: 590,
    }
}

fn request(requested: Address) -> Question {
    Question {
        kind: REQUEST,
        delivery: Delivery::Unicast,
        requested: Some(requested),
        ciaddr: [0; 4],
        size: 320,
    }
}

fn config(gateway: Address) -> Config {
    let mut name_servers = [[0; 4]; 4];
    name_servers[..NAME_SERVERS.len()].copy_from_slice(&NAME_SERVERS);
    Config {
        gateway,
        this: [192, 168, 0, 2],
        tunnel: 0,
        mtu: MTU,
        servers: 2,
        flags: 0,
        name_servers,
    }
}

struct Pins {
    directory: tempfile::TempDir,
    path: CString,
}

impl Pins {
    fn mount() -> io::Result<Self> {
        let directory = tempfile::tempdir()?;
        let path = CString::new(directory.path().as_os_str().as_bytes())?;
        // SAFETY: every argument is a NUL-terminated string that outlives the call.
        let mounted = unsafe {
            libc::mount(
                c"bpf".as_ptr(),
                path.as_ptr(),
                c"bpf".as_ptr(),
                0,
                std::ptr::null(),
            )
        };
        if mounted != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { directory, path })
    }
}

impl Drop for Pins {
    fn drop(&mut self) {
        // SAFETY: the path is a NUL-terminated string that outlives the call.
        unsafe { libc::umount2(self.path.as_ptr(), libc::MNT_DETACH) };
    }
}

fn run(config: Config, address: Address, question: &Question) -> io::Result<Ran> {
    let pins = Pins::mount()?;
    let mut ebpf = EbpfLoader::new()
        .default_map_pin_directory(pins.directory.path())
        .load(virtax_network::programs())
        .map_err(io::Error::other)?;
    Array::<_, Config>::try_from(ebpf.map_mut(names::CONFIG).ok_or_else(missing)?)
        .map_err(io::Error::other)?
        .set(0, &config, 0)
        .map_err(io::Error::other)?;
    HashMap::<_, u32, Tap>::try_from(ebpf.map_mut(names::TAPS).ok_or_else(missing)?)
        .map_err(io::Error::other)?
        .insert(&LOOPBACK, &Tap { address }, 0)
        .map_err(io::Error::other)?;
    let program: &mut SchedClassifier = ebpf
        .program_mut("at_the_machine")
        .ok_or_else(missing)?
        .try_into()
        .map_err(io::Error::other)?;
    program.load().map_err(io::Error::other)?;
    let fd = program.fd().map_err(io::Error::other)?.as_fd().as_raw_fd();
    test_run(fd, &question.packet())
}

fn missing() -> io::Error {
    io::Error::from(io::ErrorKind::NotFound)
}

fn test_run(fd: i32, packet: &[u8]) -> io::Result<Ran> {
    let mut out = vec![0u8; 2048];
    let mut attr = TestRun {
        prog_fd: u32::try_from(fd).map_err(io::Error::other)?,
        data_size_in: u32::try_from(packet.len()).map_err(io::Error::other)?,
        data_size_out: u32::try_from(out.len()).map_err(io::Error::other)?,
        data_in: packet.as_ptr().addr() as u64,
        data_out: out.as_mut_ptr().addr() as u64,
        repeat: 1,
        ..TestRun::default()
    };
    // SAFETY: attr is a whole BPF_PROG_TEST_RUN attribute with its padding zeroed, and the buffers it points at outlive the call.
    let done = unsafe {
        libc::syscall(
            libc::SYS_bpf,
            BPF_PROG_TEST_RUN,
            &raw mut attr,
            size_of::<TestRun>(),
        )
    };
    if done < 0 {
        return Err(io::Error::last_os_error());
    }
    out.truncate(attr.data_size_out as usize);
    Ok(Ran {
        action: attr.retval,
        packet: out,
    })
}

fn options(packet: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut found = Vec::new();
    let mut at = OPTIONS;
    while let Some(&code) = packet.get(at) {
        match code {
            0 => at += 1,
            255 => break,
            _ => {
                let length = usize::from(packet[at + 1]);
                found.push((code, packet[at + 2..at + 2 + length].to_vec()));
                at += 2 + length;
            }
        }
    }
    found
}

fn header_sum(header: &[u8]) -> u32 {
    let mut sum: u32 = header
        .chunks(2)
        .map(|pair| u32::from(u16::from_be_bytes([pair[0], pair[1]])))
        .sum();
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    sum
}

fn assert_answer(packet: &[u8], to: Hardware, toward: Address, yiaddr: Address) {
    assert_eq!(packet.len(), ANSWER);
    assert_eq!(packet[..6], to);
    assert_eq!(packet[6..12], hardware(GATEWAY));
    assert_eq!(packet[12..14], [0x08, 0x00]);
    assert_eq!(packet[14], 0x45);
    assert_eq!(packet[16..18], 328u16.to_be_bytes());
    assert_eq!(packet[23], 17);
    assert_eq!(header_sum(&packet[14..34]), 0xffff);
    assert_eq!(packet[26..30], GATEWAY);
    assert_eq!(packet[30..34], toward);
    assert_eq!(packet[34..36], 67u16.to_be_bytes());
    assert_eq!(packet[36..38], 68u16.to_be_bytes());
    assert_eq!(packet[38..40], 308u16.to_be_bytes());
    assert_eq!(packet[BOOTP..BOOTP + 4], [2, 1, 6, 0]);
    assert_eq!(packet[BOOTP + 4..BOOTP + 8], XID);
    assert_eq!(packet[BOOTP + 16..BOOTP + 20], yiaddr);
    assert_eq!(packet[BOOTP + 20..BOOTP + 28], [0; 8]);
    assert_eq!(packet[BOOTP + 28..BOOTP + 34], hardware(ADDRESS));
    assert!(
        packet[BOOTP + 34..BOOTP + 236]
            .iter()
            .all(|&byte| byte == 0)
    );
    assert_eq!(packet[BOOTP + 236..OPTIONS], [99, 130, 83, 99]);
}

fn settings(kind: u8, mask: Address) -> Vec<(u8, Vec<u8>)> {
    let mut servers = NAME_SERVERS[0].to_vec();
    servers.extend_from_slice(&NAME_SERVERS[1]);
    vec![
        (53, vec![kind]),
        (54, GATEWAY.to_vec()),
        (51, vec![0xff; 4]),
        (1, mask.to_vec()),
        (3, GATEWAY.to_vec()),
        (26, MTU.to_be_bytes().to_vec()),
        (6, servers),
    ]
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn a_discover_is_offered_the_nets_settings_by_unicast() -> io::Result<()> {
    let ran = run(config(GATEWAY), ADDRESS, &discover(Delivery::Unicast))?;
    assert_eq!(ran.action, TC_ACT_REDIRECT);
    assert_answer(&ran.packet, hardware(ADDRESS), ADDRESS, ADDRESS);
    assert_eq!(ran.packet[BOOTP + 12..BOOTP + 16], [0; 4]);
    assert_eq!(options(&ran.packet), settings(OFFER, [255, 255, 252, 0]));
    Ok(())
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn a_discover_asking_for_broadcast_is_offered_by_broadcast() -> io::Result<()> {
    let ran = run(config(GATEWAY), ADDRESS, &discover(Delivery::Broadcast))?;
    assert_eq!(ran.action, TC_ACT_REDIRECT);
    assert_answer(&ran.packet, [0xff; 6], [255; 4], ADDRESS);
    assert_eq!(ran.packet[BOOTP + 10..BOOTP + 12], [0x80, 0]);
    assert_eq!(options(&ran.packet), settings(OFFER, [255, 255, 252, 0]));
    Ok(())
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn a_request_for_the_nets_address_is_acknowledged() -> io::Result<()> {
    let ran = run(config(GATEWAY), ADDRESS, &request(ADDRESS))?;
    assert_eq!(ran.action, TC_ACT_REDIRECT);
    assert_answer(&ran.packet, hardware(ADDRESS), ADDRESS, ADDRESS);
    assert_eq!(options(&ran.packet), settings(ACK, [255, 255, 252, 0]));
    Ok(())
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn a_renewal_from_the_nets_address_is_acknowledged() -> io::Result<()> {
    let question = Question {
        requested: None,
        ciaddr: ADDRESS,
        ..request(ADDRESS)
    };
    let ran = run(config(GATEWAY), ADDRESS, &question)?;
    assert_eq!(ran.action, TC_ACT_REDIRECT);
    assert_answer(&ran.packet, hardware(ADDRESS), ADDRESS, ADDRESS);
    assert_eq!(ran.packet[BOOTP + 12..BOOTP + 16], ADDRESS);
    assert_eq!(options(&ran.packet), settings(ACK, [255, 255, 252, 0]));
    Ok(())
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn a_request_for_another_address_is_refused_by_broadcast() -> io::Result<()> {
    let ran = run(config(GATEWAY), ADDRESS, &request([10, 10, 3, 8]))?;
    assert_eq!(ran.action, TC_ACT_REDIRECT);
    assert_answer(&ran.packet, [0xff; 6], [255; 4], [0; 4]);
    assert_eq!(
        options(&ran.packet),
        vec![(53, vec![NAK]), (54, GATEWAY.to_vec())]
    );
    Ok(())
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn any_other_question_is_dropped() -> io::Result<()> {
    let question = Question {
        kind: RELEASE,
        ..request(ADDRESS)
    };
    let ran = run(config(GATEWAY), ADDRESS, &question)?;
    assert_eq!(ran.action, TC_ACT_SHOT);
    Ok(())
}

#[test]
#[ignore = "needs CAP_BPF: ./check runs it with sudo"]
fn the_mask_is_the_longest_that_holds_the_address_and_the_gateway() -> io::Result<()> {
    for (gateway, address, mask) in [
        ([10, 0, 0, 1], [10, 0, 0, 2], [255, 255, 255, 252]),
        ([10, 0, 0, 1], [10, 0, 0, 3], [255, 255, 255, 248]),
        ([10, 0, 0, 1], [10, 0, 0, 4], [255, 255, 255, 248]),
        ([10, 0, 0, 1], [10, 0, 1, 0], [255, 255, 254, 0]),
        ([10, 0, 0, 1], [10, 1, 2, 3], [255, 254, 0, 0]),
        ([169, 254, 0, 1], [10, 1, 2, 3], [0, 0, 0, 0]),
    ] {
        let ran = run(config(gateway), address, &discover(Delivery::Unicast))?;
        assert_eq!(ran.action, TC_ACT_REDIRECT);
        assert_eq!(ran.packet[BOOTP + 16..BOOTP + 20], address);
        let found = options(&ran.packet);
        assert!(
            found.contains(&(1, mask.to_vec())),
            "{gateway:?} {address:?}: {found:?}"
        );
    }
    Ok(())
}
