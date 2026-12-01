use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use bytes::Bytes;
use russh::server::{Handle, Msg};
use russh::{Channel, ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Sig};
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::forward;
use super::inside::{Exec, ExecFailed, Exited, Place, Signal, Size, Typed, Written};
use super::scp::{self, Scp};
use super::server::Signed;
use super::sftp;

const LOGIN_SHELL: &str =
    "shell=$(getent passwd \"$(id -un)\" | cut -d: -f7); exec \"${shell:-/bin/sh}\" -l";
const FAILED: u32 = 1;
const ERRORS: u32 = 1;
const TYPED_WAITING: usize = 64;
const SFTP_PIPE: usize = 256 * 1024;

static AGENT_SOCKETS: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subsystem {
    Sftp,
}

impl Subsystem {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "sftp" => Some(Self::Sftp),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Asked {
    Shell,
    Command(String),
    Scp(Scp),
    Subsystem(Subsystem),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Terminal {
    name: String,
    size: Size,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Agent {
    #[default]
    Kept,
    Forwarded,
}

#[derive(Debug, Default)]
struct Asking {
    env: BTreeMap<String, String>,
    terminal: Option<Terminal>,
    agent: Agent,
}

impl Asking {
    fn told(&mut self, message: ChannelMsg) -> Option<Asked> {
        match message {
            ChannelMsg::SetEnv {
                variable_name,
                variable_value,
                ..
            } => {
                self.env.insert(variable_name, variable_value);
                None
            }
            ChannelMsg::RequestPty {
                term,
                col_width,
                row_height,
                ..
            } => {
                self.terminal = Some(Terminal {
                    name: term,
                    size: Size {
                        columns: col_width,
                        rows: row_height,
                    },
                });
                None
            }
            ChannelMsg::WindowChange {
                col_width,
                row_height,
                ..
            } => {
                if let Some(terminal) = self.terminal.as_mut() {
                    terminal.size = Size {
                        columns: col_width,
                        rows: row_height,
                    };
                }
                None
            }
            ChannelMsg::AgentForward { .. } => {
                self.agent = Agent::Forwarded;
                None
            }
            ChannelMsg::RequestShell { .. } => Some(Asked::Shell),
            ChannelMsg::Exec { command, .. } => {
                let command = String::from_utf8_lossy(&command).into_owned();
                Some(match scp::parse(&command) {
                    Some(scp) => Asked::Scp(scp),
                    None => Asked::Command(command),
                })
            }
            ChannelMsg::RequestSubsystem { name, .. } => {
                Subsystem::parse(&name).map(Asked::Subsystem)
            }
            _ => None,
        }
    }
}

pub async fn run(mut channel: Channel<Msg>, signed: Signed, handle: Handle) {
    let mut asking = Asking::default();
    let asked = loop {
        match channel.wait().await {
            None | Some(ChannelMsg::Close) => return,
            Some(message) => {
                if let Some(asked) = asking.told(message) {
                    break asked;
                }
            }
        }
    };
    match asked {
        Asked::Subsystem(Subsystem::Sftp) => {
            let (ours, theirs) = tokio::io::duplex(SFTP_PIPE);
            sftp::serve(signed.init, theirs);
            let (mut reading, writing) = channel.split();
            let (mut from_sftp, mut to_sftp) = tokio::io::split(ours);
            let mut from_client = reading.make_reader();
            let mut to_client = writing.make_writer();
            let up = async {
                let _ = tokio::io::copy(&mut from_client, &mut to_sftp).await;
                let _ = to_sftp.shutdown().await;
            };
            let down = async {
                let _ = tokio::io::copy(&mut from_sftp, &mut to_client).await;
                let _ = to_client.flush().await;
            };
            tokio::join!(up, down);
            end(&writing, Some(0)).await;
        }
        Asked::Scp(scp) => {
            let (mut reading, writing) = channel.split();
            let status = scp::serve(
                &signed.init,
                scp,
                reading.make_reader(),
                writing.make_writer(),
            )
            .await;
            end(&writing, Some(status)).await;
        }
        Asked::Shell => {
            let command = vec![
                "/bin/sh".to_owned(),
                "-c".to_owned(),
                LOGIN_SHELL.to_owned(),
            ];
            exec(channel, signed, handle, asking, command).await;
        }
        Asked::Command(command) => {
            let command = vec!["/bin/sh".to_owned(), "-c".to_owned(), command];
            exec(channel, signed, handle, asking, command).await;
        }
    }
}

async fn end(writing: &ChannelWriteHalf<Msg>, status: Option<u32>) {
    if let Some(status) = status {
        let _ = writing.exit_status(status).await;
    }
    let _ = writing.eof().await;
    let _ = writing.close().await;
}

fn agent_socket() -> String {
    let made = AGENT_SOCKETS.fetch_add(1, Ordering::Relaxed);
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("/tmp/virtax-agent-{at:x}-{made}.sock")
}

async fn exec(
    channel: Channel<Msg>,
    signed: Signed,
    handle: Handle,
    asking: Asking,
    command: Vec<String>,
) {
    let ends = CancellationToken::new();
    let _ending = ends.clone().drop_guard();
    let mut env = asking.env;
    if let Some(terminal) = &asking.terminal {
        env.insert("TERM".to_owned(), terminal.name.clone());
    }
    if asking.agent == Agent::Forwarded {
        let path = agent_socket();
        match signed.init.listen(Place::Socket(path.clone())).await {
            Ok(arrivals) => {
                tokio::spawn(forward::agent(
                    signed.init.clone(),
                    arrivals,
                    handle.clone(),
                    ends.clone(),
                ));
                env.insert("SSH_AUTH_SOCK".to_owned(), path);
            }
            Err(error) => tracing::info!(%error, "the agent is not forwarded"),
        }
    }
    let exec = Exec {
        command,
        cwd: None,
        env,
        user: Some(signed.user.clone()),
        terminal: asking.terminal.map(|terminal| terminal.size),
        timeout: None,
    };
    let (typing, typed) = mpsc::channel(TYPED_WAITING);
    let (reading, writing) = channel.split();
    let mut written = match signed.init.exec(exec, typed).await {
        Ok(written) => written,
        Err(error) => {
            let said = match &error {
                ExecFailed::NoSuchUser(user) => format!("the machine has no such user: {user}\r\n"),
                ExecFailed::Unreachable(_) => format!("{error}\r\n"),
            };
            let _ = writing.extended_data_bytes(ERRORS, Bytes::from(said)).await;
            end(&writing, Some(FAILED)).await;
            return;
        }
    };
    let typing = tokio::spawn(type_in(reading, typing));
    let id = writing.id();
    while let Some(said) = written.recv().await {
        let sent = match said {
            Written::Output(bytes) => writing.data_bytes(bytes).await,
            Written::Errors(bytes) => writing.extended_data_bytes(ERRORS, bytes).await,
            Written::Exited(Exited::Code(code)) => {
                let _ = writing
                    .exit_status(u32::from_ne_bytes(code.to_ne_bytes()))
                    .await;
                break;
            }
            Written::Exited(Exited::Signal(name)) => {
                let _ = handle
                    .exit_signal_request(id, sig(&name), false, String::new(), String::new())
                    .await;
                break;
            }
        };
        if sent.is_err() {
            break;
        }
    }
    typing.abort();
    end(&writing, None).await;
}

async fn type_in(mut reading: ChannelReadHalf, typing: mpsc::Sender<Typed>) {
    while let Some(message) = reading.wait().await {
        let typed = match message {
            ChannelMsg::Data { data } => Typed::Chunk(data),
            ChannelMsg::Eof => Typed::End,
            ChannelMsg::WindowChange {
                col_width,
                row_height,
                ..
            } => Typed::Resize(Size {
                columns: col_width,
                rows: row_height,
            }),
            ChannelMsg::Signal { signal } => match signal_of(&signal) {
                Some(signal) => Typed::Signal(signal),
                None => continue,
            },
            ChannelMsg::Close => return,
            _ => continue,
        };
        if typing.send(typed).await.is_err() {
            return;
        }
    }
}

fn signal_of(signal: &Sig) -> Option<Signal> {
    match signal {
        Sig::INT => Some(Signal::Int),
        Sig::TERM => Some(Signal::Term),
        Sig::KILL => Some(Signal::Kill),
        Sig::HUP => Some(Signal::Hup),
        _ => None,
    }
}

fn sig(name: &str) -> Sig {
    match name {
        "ABRT" => Sig::ABRT,
        "ALRM" => Sig::ALRM,
        "FPE" => Sig::FPE,
        "HUP" => Sig::HUP,
        "ILL" => Sig::ILL,
        "INT" => Sig::INT,
        "KILL" => Sig::KILL,
        "PIPE" => Sig::PIPE,
        "QUIT" => Sig::QUIT,
        "SEGV" => Sig::SEGV,
        "TERM" => Sig::TERM,
        "USR1" => Sig::USR1,
        other => Sig::Custom(other.to_owned()),
    }
}
