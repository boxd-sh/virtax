use std::ffi::c_int;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::PathBuf;
use std::process::ExitCode;

use nix::sys::socket::{
    AddressFamily, Backlog, SockFlag, SockType, VsockAddr, bind, listen, socket,
};
use signal_hook::consts::{SIGINT, SIGTERM};

const CHANNEL_PORT: u32 = 7410;
const ENTRY: &[u8] = b"virtax_init_run";

type Run = unsafe extern "C" fn(c_int, c_int) -> c_int;

fn main() -> ExitCode {
    let library = match library() {
        Ok(library) => library,
        Err(problem) => {
            eprintln!("virtax-init: {problem}");
            return ExitCode::from(2);
        }
    };
    match run(&library) {
        Ok(0) => ExitCode::SUCCESS,
        Ok(code) => {
            eprintln!("virtax-init: the library ended with {code}");
            ExitCode::FAILURE
        }
        Err(problem) => {
            eprintln!("virtax-init: {problem}");
            ExitCode::FAILURE
        }
    }
}

fn library() -> Result<PathBuf, String> {
    let mut arguments = std::env::args_os().skip(1);
    match (arguments.next(), arguments.next(), arguments.next()) {
        (Some(flag), Some(path), None) if flag == "--library" => Ok(PathBuf::from(path)),
        _ => Err("usage: virtax-init --library PATH".to_owned()),
    }
}

fn run(library: &std::path::Path) -> Result<c_int, Box<dyn std::error::Error>> {
    let channel = channel()?;
    let (stop, stopping) = nix::unistd::pipe()?;
    for signal in [SIGTERM, SIGINT] {
        signal_hook::low_level::pipe::register(signal, stopping.try_clone()?)?;
    }
    // SAFETY: the library is virtax's own init library, whose initialisers have no preconditions.
    let library = unsafe { libloading::Library::new(library) }?;
    // SAFETY: the library exports its entry point with the `Run` signature.
    let entry = unsafe { library.get::<Run>(ENTRY) }?;
    // SAFETY: both descriptors stay open until the library returns.
    Ok(unsafe { entry(channel.as_raw_fd(), stop.as_raw_fd()) })
}

fn channel() -> nix::Result<OwnedFd> {
    let channel = socket(
        AddressFamily::Vsock,
        SockType::Stream,
        SockFlag::SOCK_CLOEXEC,
        None,
    )?;
    bind(
        channel.as_raw_fd(),
        &VsockAddr::new(nix::libc::VMADDR_CID_ANY, CHANNEL_PORT),
    )?;
    listen(&channel, Backlog::MAXCONN)?;
    Ok(channel)
}
