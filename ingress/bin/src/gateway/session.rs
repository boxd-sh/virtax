use std::collections::BTreeMap;

use bytes::Bytes;
use russh::server::{Handle, Msg};
use russh::{Channel, ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Sig};
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::forward;
use super::inside::{
    Exec, ExecFailed, Exited, JoinFailed, Signal, Size, Typed, WORKER_DOES_NOT_ANSWER, Written,
};
use super::scp::{self, Scp};
use super::server::Signed;
use super::sftp;

const LOGIN_SHELL: &str =
    "shell=$(getent passwd \"$(id -un)\" | cut -d: -f7); exec \"${shell:-/bin/sh}\" -l";
const FAILED: u32 = 1;
const ERRORS: u32 = 1;
const TYPED_WAITING: usize = 64;
/// The most of what a person typed that is kept, to be typed again into a
/// command joined again from what it had read.
const TYPED_KEPT: usize = 4 << 20;
/// The piece what is typed again is sent in.
const TYPED_AGAIN_PIECE: usize = 32 << 10;
/// How long a join is given to say what the command read: init says it
/// first and at once; one before joins said it never does, and the join then
/// goes on with nothing typed again.
const JOINED_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
const SFTP_PIPE: usize = 256 * 1024;

/// How soon a join that found nobody inside to answer is tried again.
const AGAIN: std::time::Duration = std::time::Duration::from_millis(300);

/// `bytes` random bytes from the system, in hex; none when it gives none.
fn random_hex(bytes: usize) -> Option<String> {
    let mut random = vec![0u8; bytes];
    getrandom::fill(&mut random).ok()?;
    Some(random.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// What the gateway says when the system gives it no random bytes.
const NO_RANDOM_BYTES: &str = "this gateway cannot get random bytes from the system";

/// A name of the gateway's own for a command a person starts, by which it is
/// joined again where the machine lands; made from the system's random
/// bytes, so that no one can guess it.
fn named() -> Option<String> {
    random_hex(16).map(|hex| format!("gw-{hex}"))
}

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
            sftp::serve(signed.init.files(Some(signed.user.clone())), theirs);
            let (mut reading, writing) = channel.split();
            let (mut from_sftp, mut to_sftp) = tokio::io::split(ours);
            let mut from_client = reading.make_reader();
            let mut to_client = writing.make_writer();
            let up = async {
                let read = tokio::io::copy(&mut from_client, &mut to_sftp).await;
                let _ = to_sftp.shutdown().await;
                read.is_ok()
            };
            let down = async {
                let written = tokio::io::copy(&mut from_sftp, &mut to_client).await;
                written.is_ok() && to_client.flush().await.is_ok()
            };
            let (read, written) = tokio::join!(up, down);
            // A session that ended where its client ended it says 0; one that
            // was cut says no exit status at all, as a shell or a command cut
            // says none, which the client takes for a failure (OpenSSH: 255).
            end(&writing, (read && written).then_some(0)).await;
        }
        Asked::Scp(scp) => {
            let (mut reading, writing) = channel.split();
            let status = scp::serve(
                &signed.init.files(Some(signed.user.clone())),
                scp,
                reading.make_reader(),
                writing.make_writer(),
            )
            .await;
            end(&writing, Some(status)).await;
        }
        Asked::Shell | Asked::Command(_) => {
            if let Some(command) = started(&asked) {
                exec(channel, signed, handle, asking, command).await;
            }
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

/// Where a session's agent is forwarded to inside the machine: a socket in a
/// directory init makes for the session's user alone, at a path made from the
/// system's random bytes, so that nobody inside the machine can guess it or
/// make it first; none when the system gives no random bytes.
fn agent_socket() -> Option<String> {
    random_hex(16).map(|hex| format!("/tmp/ssh-{hex}/agent.sock"))
}

/// What runs for a shell or a command a person starts over SSH.
fn started(asked: &Asked) -> Option<Vec<String>> {
    let script = match asked {
        Asked::Shell => LOGIN_SHELL.to_owned(),
        Asked::Command(command) => command.clone(),
        Asked::Subsystem(_) | Asked::Scp(_) => return None,
    };
    Some(vec!["/bin/sh".to_owned(), "-c".to_owned(), script])
}

/// What init is asked to run for what a person started over SSH: kept when
/// the connection goes away, as a dropped connection does not end what the
/// person was doing.
fn person(
    command: Vec<String>,
    user: String,
    env: BTreeMap<String, String>,
    terminal: Option<Size>,
    name: String,
) -> Exec {
    Exec {
        command,
        cwd: None,
        env,
        user: Some(user),
        terminal,
        timeout: None,
        keep: true,
        name: Some(name),
    }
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
        match agent_socket() {
            None => tracing::warn!("the agent is not forwarded: {NO_RANDOM_BYTES}"),
            Some(path) => match signed
                .init
                .listen_for(path.clone(), signed.user.clone())
                .await
            {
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
            },
        }
    }
    let (reading, writing) = channel.split();
    let Some(name) = named() else {
        let said = format!("{NO_RANDOM_BYTES}\r\n");
        let _ = writing.extended_data_bytes(ERRORS, Bytes::from(said)).await;
        end(&writing, Some(FAILED)).await;
        return;
    };
    let exec = person(
        command,
        signed.user.clone(),
        env,
        asking.terminal.map(|terminal| terminal.size),
        name.clone(),
    );
    let (typing, typed) = mpsc::channel(TYPED_WAITING);
    let (first, inside) = mpsc::channel(TYPED_WAITING);
    let target = std::sync::Arc::new(Target::at(first));
    let mut written = match signed.init.exec(exec, inside).await {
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
    let pumping = tokio::spawn(aim(typed, std::sync::Arc::clone(&target)));
    let id = writing.id();
    // How many bytes of what the command wrote the person has had: a join
    // goes on exactly after them.
    let mut had = 0u64;
    let mut next: Option<Written> = None;
    let mut replaying: Option<tokio::task::JoinHandle<()>> = None;
    loop {
        let said = match next.take() {
            Some(said) => Some(said),
            None => written.recv().await,
        };
        let broke = match said {
            None => false,
            Some(Written::Unavailable) => true,
            Some(Written::Output(bytes)) => {
                had += bytes.len() as u64;
                if writing.data_bytes(bytes).await.is_err() {
                    break;
                }
                continue;
            }
            Some(Written::Errors(bytes)) => {
                had += bytes.len() as u64;
                if writing.extended_data_bytes(ERRORS, bytes).await.is_err() {
                    break;
                }
                continue;
            }
            Some(Written::Joined(read)) => {
                tracing::warn!(machine = %signed.machine, exec = %name, read, "a join said what its command read later than the gateway waits: what the person typed that the command had not read is not typed again");
                continue;
            }
            Some(Written::Missed(gone)) => {
                had += gone;
                tracing::warn!(machine = %signed.machine, gone, "what a command wrote while its call was broken is not all kept");
                let said = format!("{gone} bytes the command wrote meanwhile are gone\r\n");
                if writing
                    .extended_data_bytes(ERRORS, Bytes::from(said))
                    .await
                    .is_err()
                {
                    break;
                }
                continue;
            }
            Some(Written::Exited(Exited::Code(code))) => {
                let _ = writing
                    .exit_status(u32::from_ne_bytes(code.to_ne_bytes()))
                    .await;
                break;
            }
            Some(Written::Exited(Exited::Signal(name))) => {
                let _ = handle
                    .exit_signal_request(id, sig(&name), false, String::new(), String::new())
                    .await;
                break;
            }
            Some(Written::Taken) => {
                let _ = writing
                    .extended_data_bytes(
                        ERRORS,
                        Bytes::from_static(b"the command was taken up by another connection\r\n"),
                    )
                    .await;
                break;
            }
        };
        if let Some(replaying) = replaying.take() {
            replaying.abort();
        }
        target.aim_at(None).await;
        match rejoin(&signed, &name, had, &target).await {
            Ok((again, first, replay)) => {
                written = again;
                next = first;
                replaying = Some(replay);
            }
            Err(why) => {
                let _ = writing
                    .extended_data_bytes(ERRORS, Bytes::from(not_joined(broke, &why)))
                    .await;
                break;
            }
        }
    }
    typing.abort();
    pumping.abort();
    if let Some(replaying) = replaying {
        replaying.abort();
    }
    end(&writing, None).await;
}

/// What a person is told when their command's call broke, or ended with no
/// word, and it could not be joined again for `why`: that the machine's
/// worker does not answer when it is so, then why.
fn not_joined(broke: bool, why: &str) -> String {
    if broke {
        format!("{WORKER_DOES_NOT_ANSWER}\r\n{why}\r\n")
    } else {
        format!("{why}\r\n")
    }
}

/// The call that has the person's command now, none while it is joined
/// again; what the person typed, the last [`TYPED_KEPT`] of it, so that a
/// command joined again is typed again what it had not read; and what the
/// person gave while there was no call, to be given once there is one.
struct Aimed {
    to: Option<mpsc::Sender<Typed>>,
    /// Whether the call that has it now was typed again what was kept.
    typed_again: bool,
    typed: std::collections::VecDeque<u8>,
    /// Where in all that was typed the bytes kept begin.
    typed_from: u64,
    held: std::collections::VecDeque<Typed>,
    /// The bytes of the chunks held, and how many of what is held are not.
    held_bytes: usize,
    held_other: usize,
}

impl Aimed {
    fn keep(&mut self, bytes: &[u8]) {
        self.typed.extend(bytes);
        let over = self.typed.len().saturating_sub(TYPED_KEPT);
        self.typed.drain(..over);
        self.typed_from += over as u64;
    }

    /// What was typed from byte `read` on, of what is kept.
    fn from(&self, read: u64) -> Vec<u8> {
        let skip = usize::try_from(read.saturating_sub(self.typed_from)).unwrap_or(usize::MAX);
        self.typed.iter().skip(skip).copied().collect()
    }

    /// Holds `said` while there is no call, when there is room: at most
    /// [`TYPED_WAITING`] that are not chunks and [`TYPED_KEPT`] bytes of
    /// chunks; given back when there is not.
    fn hold(&mut self, said: Typed) -> Result<(), Typed> {
        match &said {
            Typed::Chunk(bytes) if self.held_bytes + bytes.len() <= TYPED_KEPT => {
                self.held_bytes += bytes.len();
            }
            Typed::Chunk(_) => return Err(said),
            _ if self.held_other < TYPED_WAITING => self.held_other += 1,
            _ => return Err(said),
        }
        self.held.push_back(said);
        Ok(())
    }
}

/// Where what the person types goes, and a word each time that changes.
struct Target {
    aimed: tokio::sync::Mutex<Aimed>,
    changed: tokio::sync::watch::Sender<u64>,
}

impl Target {
    fn at(to: mpsc::Sender<Typed>) -> Self {
        Self {
            aimed: tokio::sync::Mutex::new(Aimed {
                to: Some(to),
                typed_again: false,
                typed: std::collections::VecDeque::new(),
                typed_from: 0,
                held: std::collections::VecDeque::new(),
                held_bytes: 0,
                held_other: 0,
            }),
            changed: tokio::sync::watch::channel(0).0,
        }
    }

    /// Aims what is typed at `to`, or holds it while `to` is none.
    async fn aim_at(&self, to: Option<mpsc::Sender<Typed>>) {
        let mut aimed = self.aimed.lock().await;
        aimed.to = to;
        aimed.typed_again = false;
        drop(aimed);
        self.changed.send_modify(|changed| *changed += 1);
    }
}

/// Passes what the person types to whichever call has the command now,
/// keeping it as it goes, and holding it while there is none. What could
/// not reach a call that broke is given to the next one: a chunk only when
/// that one was not typed again what was kept, which has it.
async fn aim(mut typed: mpsc::Receiver<Typed>, target: std::sync::Arc<Target>) {
    let mut changed = target.changed.subscribe();
    while let Some(said) = typed.recv().await {
        if let Typed::Chunk(bytes) = &said {
            target.aimed.lock().await.keep(bytes);
        }
        let mut said = said;
        let mut tried = false;
        loop {
            changed.mark_unchanged();
            let to = {
                let mut aimed = target.aimed.lock().await;
                match aimed.to.clone() {
                    Some(_) if tried && aimed.typed_again && matches!(said, Typed::Chunk(_)) => {
                        break;
                    }
                    Some(to) => to,
                    None => match aimed.hold(said) {
                        Ok(()) => break,
                        Err(back) => {
                            said = back;
                            drop(aimed);
                            let _ = changed.changed().await;
                            continue;
                        }
                    },
                }
            };
            tokio::select! {
                permit = to.reserve() => match permit {
                    Ok(permit) => {
                        permit.send(said);
                        break;
                    }
                    Err(_) => {
                        tried = true;
                        let _ = changed.changed().await;
                    }
                },
                _ = changed.changed() => tried = true,
            }
        }
    }
}

/// Joins a command whose call broke again where the machine is: once the
/// machine runs, as often as nobody inside answers yet, for as long as a
/// session waits for a machine to land. The join goes on after the `had`
/// bytes the person has had, and what the person typed that the command had
/// not read is typed again before anything typed since: with what the join
/// said first when it is not that.
async fn rejoin(
    signed: &Signed,
    name: &str,
    had: u64,
    target: &std::sync::Arc<Target>,
) -> Result<
    (
        mpsc::Receiver<Written>,
        Option<Written>,
        tokio::task::JoinHandle<()>,
    ),
    String,
> {
    let until = tokio::time::Instant::now() + super::server::LANDING;
    loop {
        let left = until.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            return Err(String::from(
                "the machine did not run again where it moved; sign in again",
            ));
        }
        if !super::server::running(&signed.learned, &signed.machine, left).await {
            return Err(format!("the machine {} is not running", signed.machine));
        }
        let (aim, inside) = mpsc::channel(TYPED_WAITING);
        match signed.init.join(name, had, inside).await {
            Ok(mut again) => {
                let first = tokio::time::timeout(JOINED_WAIT, again.recv())
                    .await
                    .unwrap_or(None);
                let (read, first) = match first {
                    Some(Written::Joined(read)) => (Some(read), None),
                    // An init before joins said what was read types again
                    // nothing.
                    other => (None, other),
                };
                let replay = tokio::spawn(type_again(std::sync::Arc::clone(target), aim, read));
                tracing::info!(machine = %signed.machine, exec = name, "a command whose call broke is joined again");
                return Ok((again, first, replay));
            }
            Err(JoinFailed::NoSuchExec(_)) => {
                return Err(String::from("the command is no longer kept in the machine"));
            }
            Err(JoinFailed::Unknown) => {
                return Err(String::from(
                    "the machine moved to another worker; sign in again",
                ));
            }
            Err(JoinFailed::Unreachable(why)) => {
                tracing::debug!(machine = %signed.machine, exec = name, %why, "nobody inside answers a join yet");
                tokio::time::sleep(AGAIN).await;
            }
        }
    }
}

/// Types into a command joined again, through `to`, what it had not read of
/// what was kept, from `read` when its init said it, then what the person
/// gave meanwhile (only what is not a chunk when what was kept is typed
/// again, which has the chunks), then aims at `to` what is typed from now
/// on: all under the lock, so that nothing typed since goes before. A task of
/// its own, while the session reads on what the command writes.
async fn type_again(target: std::sync::Arc<Target>, to: mpsc::Sender<Typed>, read: Option<u64>) {
    let mut aimed = target.aimed.lock().await;
    if let Some(read) = read {
        for piece in aimed.from(read).chunks(TYPED_AGAIN_PIECE) {
            if to
                .send(Typed::Chunk(Bytes::copy_from_slice(piece)))
                .await
                .is_err()
            {
                return;
            }
        }
    }
    while let Some(said) = aimed.held.front().cloned() {
        let chunk = matches!(said, Typed::Chunk(_));
        if (!chunk || read.is_none()) && to.send(said.clone()).await.is_err() {
            return;
        }
        aimed.held.pop_front();
        match said {
            Typed::Chunk(bytes) => aimed.held_bytes -= bytes.len(),
            _ => aimed.held_other -= 1,
        }
    }
    aimed.to = Some(to);
    aimed.typed_again = read.is_some();
    drop(aimed);
    target.changed.send_modify(|changed| *changed += 1);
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

#[cfg(test)]
mod keeping {
    use super::*;

    fn random_hex_of(text: &str, length: usize) -> bool {
        text.len() == length && text.bytes().all(|byte| byte.is_ascii_hexdigit())
    }

    #[test]
    fn a_kept_command_and_an_agent_socket_are_named_from_random_bytes_nobody_can_guess() {
        let names = [named(), named()].map(|name| name.expect("random bytes"));
        assert_ne!(names[0], names[1]);
        for name in &names {
            let random = name.strip_prefix("gw-").unwrap_or_default();
            assert!(random_hex_of(random, 32), "{name}");
        }
        let sockets = [agent_socket(), agent_socket()].map(|path| path.expect("random bytes"));
        assert_ne!(sockets[0], sockets[1]);
        for path in &sockets {
            let random = path
                .strip_prefix("/tmp/ssh-")
                .and_then(|rest| rest.strip_suffix("/agent.sock"))
                .unwrap_or_default();
            assert!(random_hex_of(random, 32), "{path}");
        }
    }

    #[test]
    fn a_shell_and_a_command_a_person_starts_are_both_kept() {
        for asked in [Asked::Shell, Asked::Command("make && ./run".to_owned())] {
            let command = started(&asked).expect("a shell or a command runs");
            let exec = person(
                command,
                "root".to_owned(),
                BTreeMap::new(),
                None,
                "gw-test".to_owned(),
            );
            assert!(exec.keep);
        }
        assert_eq!(
            started(&Asked::Command("ls".to_owned())),
            Some(vec!["/bin/sh".to_owned(), "-c".to_owned(), "ls".to_owned()])
        );
    }
}

#[cfg(test)]
mod broke {
    #[test]
    fn a_person_is_told_the_worker_does_not_answer_and_then_why_in_those_words() {
        assert_eq!(
            super::not_joined(true, "the machine m is not running"),
            "the machine's worker, or init in the machine, does not answer\r\nthe machine m is not running\r\n"
        );
        assert_eq!(
            super::not_joined(false, "the machine m is not running"),
            "the machine m is not running\r\n"
        );
    }
}
