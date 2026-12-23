//! The fake machine both terminal tests drive vx against: its console echoes what is typed, and a command run in it
//! echoes what is typed, shows a resize and a signal it is sent, and exits 7 on an x.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_stream::wrappers::{ReceiverStream, TcpListenerStream};
use tonic::codegen::BoxStream;
use tonic::{Request, Response, Status, Streaming, async_trait};
use virtax_control_api::inside as i;
use virtax_control_api::machine as m;

#[derive(Clone, Default)]
pub struct Seen {
    pub typed: Arc<Mutex<Vec<u8>>>,
    pub terminal: Arc<Mutex<Option<(u32, u32)>>>,
}

#[derive(Clone, Default)]
struct Fake {
    seen: Seen,
}

fn chunk(bytes: &[u8]) -> Result<m::Chunk, Status> {
    Ok(m::Chunk {
        bytes: bytes.to_vec(),
    })
}

fn output(bytes: &[u8]) -> Result<i::Written, Status> {
    Ok(i::Written {
        written: Some(i::written::Written::Output(bytes.to_vec())),
    })
}

#[async_trait]
impl m::machine_server::Machine for Fake {
    async fn console(
        &self,
        request: Request<Streaming<m::ConsoleRequest>>,
    ) -> Result<Response<BoxStream<m::Chunk>>, Status> {
        let mut typed = request.into_inner();
        let (sender, receiver) = mpsc::channel(16);
        let seen = self.seen.clone();
        tokio::spawn(async move {
            let _ = sender.send(chunk(b"login: ")).await;
            while let Ok(Some(message)) = typed.message().await {
                let Some(m::console_request::Request::Typed(keys)) = message.request else {
                    continue;
                };
                seen.typed.lock().expect("typed").extend(&keys.bytes);
                if keys.bytes.contains(&b'q') {
                    return;
                }
                let _ = sender.send(chunk(&keys.bytes)).await;
            }
        });
        Ok(Response::new(Box::pin(ReceiverStream::new(receiver))))
    }
}

#[async_trait]
impl i::inside_server::Inside for Fake {
    async fn exec(
        &self,
        request: Request<Streaming<i::ExecRequest>>,
    ) -> Result<Response<BoxStream<i::Written>>, Status> {
        let mut typed = request.into_inner();
        let Some(i::ExecRequest {
            request: Some(i::exec_request::Request::Start(start)),
        }) = typed.message().await?
        else {
            return Err(Status::invalid_argument("start first"));
        };
        *self.seen.terminal.lock().expect("terminal") = start
            .exec
            .and_then(|exec| exec.terminal)
            .map(|terminal| (terminal.columns, terminal.rows));
        let (sender, receiver) = mpsc::channel(16);
        let seen = self.seen.clone();
        tokio::spawn(async move {
            let _ = sender.send(output(b"$ ")).await;
            while let Ok(Some(message)) = typed.message().await {
                let Some(i::exec_request::Request::Typed(i::Typed { typed: Some(typed) })) =
                    message.request
                else {
                    continue;
                };
                match typed {
                    i::typed::Typed::Bytes(bytes) if bytes.contains(&b'x') => {
                        let exited = i::Written {
                            written: Some(i::written::Written::Exited(i::Exited {
                                exited: Some(i::exited::Exited::Code(7)),
                            })),
                        };
                        let _ = sender.send(Ok(exited)).await;
                        return;
                    }
                    i::typed::Typed::Bytes(bytes) => {
                        seen.typed.lock().expect("typed").extend(&bytes);
                        let _ = sender.send(output(&bytes)).await;
                    }
                    i::typed::Typed::Signal(signal) => {
                        let shown = format!("[signal {signal}]");
                        let _ = sender.send(output(shown.as_bytes())).await;
                    }
                    i::typed::Typed::Resize(size) => {
                        let shown = format!("[{}x{}]", size.columns, size.rows);
                        let _ = sender.send(output(shown.as_bytes())).await;
                    }
                    _ => {}
                }
            }
        });
        Ok(Response::new(Box::pin(ReceiverStream::new(receiver))))
    }
}

pub async fn serve(last: u8) -> (Ipv4Addr, Seen) {
    let address = Ipv4Addr::new(127, 78, 0, last);
    let listener = TcpListener::bind(SocketAddr::from((address, 7400)))
        .await
        .expect("a loopback address to listen on");
    let fake = Fake::default();
    let seen = fake.seen.clone();
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(m::machine_server::MachineServer::new(fake.clone()))
            .add_service(i::inside_server::InsideServer::new(fake))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );
    (address, seen)
}

pub fn home() -> PathBuf {
    let home = std::env::temp_dir().join(format!("vx-terminal-{}", std::process::id()));
    std::fs::create_dir_all(&home).expect("a home for vx");
    home
}
