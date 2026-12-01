use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio::net::UnixStream;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status};
use virtax_init_proto::init::root_server::{Root, RootServer};
use virtax_init_proto::init::{WhichAnswer, WhichRequest};

const PORT: u32 = 7410;
const LIBRARY: &str = "virtax-try-channel";

struct Answering;

#[tonic::async_trait]
impl Root for Answering {
    async fn which(
        &self,
        _request: Request<WhichRequest>,
    ) -> Result<Response<WhichAnswer>, Status> {
        Ok(Response::new(WhichAnswer {
            library: LIBRARY.into(),
        }))
    }
}

fn console() {
    // SAFETY: the paths are valid C strings and the calls only read them.
    unsafe {
        libc::mkdir(c"/dev".as_ptr(), 0o755);
        libc::mount(
            c"devtmpfs".as_ptr(),
            c"/dev".as_ptr(),
            c"devtmpfs".as_ptr(),
            0,
            std::ptr::null(),
        );
        let fd = libc::open(c"/dev/console".as_ptr(), libc::O_RDWR);
        if fd >= 0 {
            libc::dup2(fd, 1);
            libc::dup2(fd, 2);
        }
    }
}

fn listen() -> io::Result<OwnedFd> {
    // SAFETY: socket has no memory arguments; its result is checked before use.
    let fd = unsafe {
        libc::socket(
            libc::AF_VSOCK,
            libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            0,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd is a socket just made and owned by nothing else.
    let socket = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: sockaddr_vm is plain data, valid when zeroed.
    let mut address: libc::sockaddr_vm = unsafe { std::mem::zeroed() };
    address.svm_family = libc::AF_VSOCK as libc::sa_family_t;
    address.svm_cid = libc::VMADDR_CID_ANY;
    address.svm_port = PORT;
    // SAFETY: address is a valid sockaddr_vm of the size given.
    let bound = unsafe {
        libc::bind(
            socket.as_raw_fd(),
            (&raw const address).cast(),
            std::mem::size_of::<libc::sockaddr_vm>() as libc::socklen_t,
        )
    };
    // SAFETY: listen has no memory arguments.
    if bound < 0 || unsafe { libc::listen(socket.as_raw_fd(), 64) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(socket)
}

async fn accept(listener: &AsyncFd<OwnedFd>) -> io::Result<UnixStream> {
    loop {
        let mut ready = listener.ready(Interest::READABLE).await?;
        let accepted = ready.try_io(|listener| {
            // SAFETY: null address arguments ask accept4 for no peer address.
            let fd = unsafe {
                libc::accept4(
                    listener.as_raw_fd(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                )
            };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: fd is a connection just accepted and owned by nothing else.
            Ok(unsafe { OwnedFd::from_raw_fd(fd) })
        });
        if let Ok(accepted) = accepted {
            return UnixStream::from_std(std::os::unix::net::UnixStream::from(accepted?));
        }
    }
}

#[tokio::main]
async fn main() -> io::Result<()> {
    if std::process::id() == 1 {
        console();
    }
    // SAFETY: the OwnedFd keeps its descriptor open and the same for as long as the AsyncFd holds it.
    let listener = unsafe { AsyncFd::register(listen()?) }.map_err(io::Error::from)?;
    let (accepted, incoming) = tokio::sync::mpsc::channel(16);
    tokio::spawn(async move {
        loop {
            let connection = accept(&listener).await;
            if let Err(error) = &connection {
                println!("virtax-try-channel: cannot accept: {error}");
            }
            if accepted.send(connection).await.is_err() {
                break;
            }
        }
    });
    println!("virtax-try-channel: init's root stands in, listening on vsock port {PORT}");
    tonic::transport::Server::builder()
        .add_service(RootServer::new(Answering))
        .serve_with_incoming(ReceiverStream::new(incoming))
        .await
        .map_err(io::Error::other)
}
