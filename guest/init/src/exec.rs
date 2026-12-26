use std::collections::{HashMap, VecDeque};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use nix::pty::Winsize;
use tokio::io::unix::AsyncFd;
use tokio::sync::{Notify, mpsc};
use tokio_stream::StreamExt;
use tokio_stream::wrappers::ReceiverStream;
use tonic::codegen::BoxStream;
use tonic::{Code, Status, Streaming};
use virtax_init_proto::init::{
    ExecNameTaken, ExecRequest, Exited, JoinRequest, Joined, NoSuchExec, NoSuchUser, Signal, Taken,
    Terminal, Typed, Written, exited, typed, written,
};

use crate::channel;
use crate::machine::{self, Machine};
use crate::spawn::{self, Ending, Stdio};
use crate::users;

const DRAIN: Duration = Duration::from_millis(20);
const END_OF_TEXT: u8 = 0x04;
const CHUNK: usize = 128 * 1024;
/// The most of what a kept command wrote that is kept, also while somebody
/// has it, so that a call that breaks loses nothing a join can ask again.
const KEPT_MOST: usize = 4 << 20;
/// The most a join that does not say what it had is given of what nobody
/// had.
const UNSAID_MOST: u64 = 1 << 20;
/// How long a kept command that ended while nobody had it is remembered.
const FORGOTTEN_AFTER: Duration = Duration::from_secs(60 * 60);

type Answers = mpsc::Sender<Result<Written, Status>>;
type Typing = std::pin::Pin<Box<dyn tokio_stream::Stream<Item = Option<Typed>> + Send>>;

/// What reaches a command's input: what its caller types, or that the caller
/// that had it went away.
enum Input {
    Typed(Typed),
    Gone,
}

/// The caller that has a command now: where what it writes goes, from
/// which byte of it on, and the task that passes on what it types.
struct Holder {
    id: u64,
    send: Answers,
    from: u64,
    /// The end of what was handed to it so far.
    sent: u64,
    typing: tokio::task::JoinHandle<()>,
}

#[derive(Default)]
struct Held {
    holder: Option<Holder>,
    /// The last [`KEPT_MOST`] of what a kept command wrote, output and
    /// errors as they came, beginning at byte `tail_from` of all of it.
    tail: VecDeque<Written>,
    tail_bytes: usize,
    tail_from: u64,
    /// How many bytes of output and errors the command wrote.
    wrote: u64,
    /// From which byte on nobody had what the command wrote, while nobody
    /// has it.
    unheld_from: Option<u64>,
    /// How many bytes of what was typed went to the command's input.
    read: u64,
    ended: Option<Written>,
    next: u64,
}

/// A command run inside, and who has it.
struct Command {
    name: Option<String>,
    held: Mutex<Held>,
    changed: Notify,
    input: mpsc::Sender<Input>,
}

/// The kept commands that have a name, by it.
static KEPT: LazyLock<Mutex<HashMap<String, Arc<Command>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn kept() -> std::sync::MutexGuard<'static, HashMap<String, Arc<Command>>> {
    KEPT.lock().unwrap_or_else(PoisonError::into_inner)
}

fn size_of(said: &Written) -> usize {
    match &said.written {
        Some(written::Written::Output(bytes) | written::Written::Errors(bytes)) => bytes.len(),
        _ => 0,
    }
}

impl Command {
    fn held(&self) -> std::sync::MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts what the command wrote and, for a kept command with a name,
    /// keeps the last [`KEPT_MOST`] of it: the bytes `start..end` of all it
    /// wrote.
    fn keep(&self, held: &mut Held, said: &Written) -> (u64, u64) {
        let start = held.wrote;
        held.wrote += size_of(said) as u64;
        if self.name.is_none() {
            return (start, held.wrote);
        }
        held.tail_bytes += size_of(said);
        held.tail.push_back(said.clone());
        while held.tail_bytes > KEPT_MOST {
            let over = held.tail_bytes - KEPT_MOST;
            let Some(front) = held.tail.front_mut() else {
                break;
            };
            match &mut front.written {
                Some(written::Written::Output(bytes) | written::Written::Errors(bytes))
                    if bytes.len() > over =>
                {
                    bytes.drain(..over);
                    held.tail_bytes -= over;
                    held.tail_from += over as u64;
                }
                _ => {
                    let size = size_of(front);
                    held.tail_bytes -= size;
                    held.tail_from += size as u64;
                    held.tail.pop_front();
                }
            }
        }
        (start, held.wrote)
    }

    /// What a join is given of what the command wrote: from byte `from` on
    /// of all it wrote, of what is kept; how many bytes from `from` on are no
    /// longer kept.
    fn kept_from(held: &Held, from: u64) -> (Vec<Written>, u64) {
        let missed = held.tail_from.saturating_sub(from);
        let mut at = held.tail_from;
        let mut given = Vec::new();
        for said in &held.tail {
            let size = size_of(said) as u64;
            let end = at + size;
            if end > from {
                let mut said = said.clone();
                if at < from
                    && let Some(written::Written::Output(bytes) | written::Written::Errors(bytes)) =
                        &mut said.written
                {
                    bytes.drain(..usize::try_from(from - at).unwrap_or(usize::MAX));
                }
                given.push(said);
            }
            at = end;
        }
        (given, missed)
    }

    /// The caller `id` went away: nobody has the command until a join.
    fn lost(&self, id: u64) {
        let mut held = self.held();
        if held.holder.as_ref().is_some_and(|holder| holder.id == id) {
            if let Some(holder) = held.holder.take() {
                holder.typing.abort();
                held.unheld_from = Some(holder.sent.max(held.unheld_from.unwrap_or(0)));
            }
            drop(held);
            self.changed.notify_waiters();
        }
    }

    /// Gives the command to a caller: what it writes goes to `send` from now
    /// on, and what arrives in `typing` is its input. A caller that had it is
    /// told it was taken, and its call ends.
    fn hold(
        self: &Arc<Self>,
        held: &mut Held,
        send: Answers,
        from: u64,
        first: Option<Typed>,
        typing: Typing,
    ) {
        held.next += 1;
        let id = held.next;
        held.unheld_from = None;
        let command = Arc::clone(self);
        let typing = tokio::spawn(async move {
            let mut typing = typing;
            if let Some(first) = first
                && !command.type_in(id, first).await
            {
                return;
            }
            while let Some(typed) = typing.next().await {
                if let Some(typed) = typed
                    && !command.type_in(id, typed).await
                {
                    return;
                }
            }
            let holds = command
                .held()
                .holder
                .as_ref()
                .is_some_and(|holder| holder.id == id);
            if holds {
                let _ = command.input.send(Input::Gone).await;
            }
        });
        if let Some(earlier) = held.holder.replace(Holder {
            id,
            send,
            from,
            sent: from,
            typing,
        }) {
            earlier.typing.abort();
            tokio::spawn(async move {
                let taken = written::Written::Taken(Taken {});
                let _ = earlier.send.send(Ok(written(taken))).await;
            });
        }
        self.changed.notify_waiters();
    }

    /// Puts what caller `id` typed on the command's input, counting its bytes
    /// as read, only while that caller has the command: what a join is told
    /// was read is all that reaches the input from the callers before it.
    /// False once the input or the caller is gone.
    async fn type_in(&self, id: u64, typed: Typed) -> bool {
        let Ok(permit) = self.input.reserve().await else {
            return false;
        };
        let mut held = self.held();
        if held.holder.as_ref().is_none_or(|holder| holder.id != id) {
            return false;
        }
        if let Some(typed::Typed::Chunk(chunk)) = &typed.typed {
            held.read += chunk.bytes.len() as u64;
        }
        permit.send(Input::Typed(typed));
        true
    }

    /// Passes on what the command wrote to whoever has it, keeping it as
    /// [`Command::keep`] does; false when nobody had it.
    async fn deliver(&self, said: Written) -> bool {
        let (_, end) = self.keep(&mut self.held(), &said);
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let target = {
                let mut held = self.held();
                match held.holder.as_ref() {
                    Some(holder) if end <= holder.from => return true,
                    Some(holder) => (holder.id, holder.send.clone()),
                    None => {
                        if held.unheld_from.is_none() {
                            held.unheld_from = Some(end - size_of(&said) as u64);
                        }
                        return false;
                    }
                }
            };
            let (id, send) = target;
            tokio::select! {
                sent = send.send(Ok(said.clone())) => match sent {
                    Ok(()) => {
                        if let Some(holder) = self.held().holder.as_mut().filter(|holder| holder.id == id) {
                            holder.sent = holder.sent.max(end);
                        }
                        return true;
                    }
                    Err(_) => self.lost(id),
                },
                () = &mut changed => {}
            }
        }
    }

    /// Resolves once the caller that has the command has gone away.
    async fn caller_gone(&self) {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let target = self
                .held()
                .holder
                .as_ref()
                .map(|holder| (holder.id, holder.send.clone()));
            let Some((id, send)) = target else {
                return;
            };
            tokio::select! {
                () = send.closed() => {
                    self.lost(id);
                    return;
                }
                () = &mut changed => {}
            }
        }
    }

    /// Says how the command ended to whoever has it; with nobody to tell, a
    /// kept command remembers it for the first join, or for an hour.
    async fn finish(self: &Arc<Self>, ending: Written) {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let target = {
                let mut held = self.held();
                match held.holder.as_ref() {
                    Some(holder) => (holder.id, holder.send.clone()),
                    None => {
                        if self.name.is_some() {
                            held.ended = Some(ending);
                            let command = Arc::clone(self);
                            tokio::spawn(async move {
                                tokio::time::sleep(FORGOTTEN_AFTER).await;
                                command.forget();
                            });
                        }
                        return;
                    }
                }
            };
            let (id, send) = target;
            tokio::select! {
                sent = send.send(Ok(ending.clone())) => match sent {
                    Ok(()) => {
                        let mut held = self.held();
                        if let Some(holder) = held.holder.take() {
                            holder.typing.abort();
                        }
                        // An end handed to a call that may have broken is
                        // not yet told: a kept command keeps it for a join
                        // that has had everything, or for an hour.
                        if self.name.is_some() {
                            held.ended = Some(ending);
                            drop(held);
                            let command = Arc::clone(self);
                            tokio::spawn(async move {
                                tokio::time::sleep(FORGOTTEN_AFTER).await;
                                command.forget();
                            });
                        }
                        return;
                    }
                    Err(_) => self.lost(id),
                },
                () = &mut changed => {}
            }
        }
    }

    /// Takes the command out of the kept ones, when it is still the one kept
    /// under its name.
    fn forget(self: &Arc<Self>) {
        let Some(name) = &self.name else {
            return;
        };
        let mut kept = kept();
        if kept.get(name).is_some_and(|found| Arc::ptr_eq(found, self)) {
            kept.remove(name);
        }
    }
}

/// A command not yet held by its call: should the call end before it is (its caller gone while the command starts),
/// its name is let go.
struct Unheld(Option<Arc<Command>>);

impl Drop for Unheld {
    fn drop(&mut self) {
        if let Some(command) = self.0.take() {
            command.forget();
        }
    }
}

fn exec_name_taken(exec: String) -> Status {
    virtax_guest_program::failure(
        Code::FailedPrecondition,
        "a command of that name runs in the machine already",
        "virtax.init.ExecNameTaken",
        &ExecNameTaken { exec },
    )
}

fn no_such_exec(exec: String) -> Status {
    virtax_guest_program::failure(
        Code::NotFound,
        "no command of that name is kept in the machine",
        "virtax.init.NoSuchExec",
        &NoSuchExec { exec },
    )
}

fn typing_of_exec(requests: Streaming<ExecRequest>) -> Typing {
    Box::pin(requests.map_while(Result::ok).map(|request| request.typed))
}

fn typing_of_join(requests: Streaming<JoinRequest>) -> Typing {
    Box::pin(requests.map_while(Result::ok).map(|request| request.typed))
}

enum Io {
    Pipes {
        input: AsyncFd<OwnedFd>,
        output: AsyncFd<OwnedFd>,
        errors: AsyncFd<OwnedFd>,
    },
    Terminal(Arc<AsyncFd<OwnedFd>>),
}

fn written(written: written::Written) -> Written {
    Written {
        written: Some(written),
    }
}

fn ending(ending: Ending) -> Written {
    let exited = match ending {
        Ending::Code(code) => exited::Exited::Code(code),
        Ending::Signal(signal) => exited::Exited::Signal(spawn::signal_name(signal)),
    };
    written(written::Written::Exited(Exited {
        exited: Some(exited),
    }))
}

fn window(terminal: &Terminal) -> Winsize {
    Winsize {
        ws_row: u16::try_from(terminal.rows).unwrap_or(u16::MAX),
        ws_col: u16::try_from(terminal.columns).unwrap_or(u16::MAX),
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

fn resize(terminal: &AsyncFd<OwnedFd>, columns: u32, rows: u32) {
    let size = window(&Terminal { columns, rows });
    // SAFETY: TIOCSWINSZ reads a winsize from a local that lives across the call.
    unsafe { libc::ioctl(terminal.as_raw_fd(), libc::TIOCSWINSZ, &raw const size) };
}

fn signal(pid: i32, signal: Signal) {
    let signal = match signal {
        Signal::Int => libc::SIGINT,
        Signal::Term => libc::SIGTERM,
        Signal::Kill => libc::SIGKILL,
        Signal::Hup => libc::SIGHUP,
    };
    // SAFETY: kill takes plain numbers; the group is the command's own session.
    if unsafe { libc::kill(-pid, signal) } < 0 {
        // SAFETY: as above, the command alone.
        unsafe { libc::kill(pid, signal) };
    }
}

pub(crate) fn no_such_user(users::NoSuchUser(user): users::NoSuchUser) -> Status {
    virtax_guest_program::failure(
        Code::InvalidArgument,
        "the machine has no such user",
        "virtax.init.NoSuchUser",
        &NoSuchUser { user },
    )
}

pub async fn exec(
    machine: Arc<Machine>,
    mut requests: Streaming<ExecRequest>,
) -> Result<BoxStream<Written>, Status> {
    let first = requests
        .message()
        .await?
        .ok_or_else(|| Status::invalid_argument("an exec needs its request"))?;
    if first.command.is_empty() {
        return Err(Status::invalid_argument("an exec needs a command"));
    }
    let user = users::find(Path::new("/"), first.user.as_deref()).map_err(no_such_user)?;
    let terminal = first.terminal;
    let variables = crate::environment::of_an_exec(
        &machine.variables(),
        &user,
        first.env.clone(),
        Path::new("/"),
    );
    let cwd = first.cwd.as_ref().map_or_else(
        || {
            Some(user.home.clone())
                .filter(|home| home.is_dir())
                .unwrap_or_else(|| PathBuf::from("/"))
        },
        PathBuf::from,
    );
    let (stdio, io) = match &terminal {
        Some(size) => {
            let pty = nix::pty::openpty(Some(&window(size)), None)
                .map_err(|error| Status::internal(error.to_string()))?;
            nix::fcntl::fcntl(
                &pty.master,
                nix::fcntl::FcntlArg::F_SETFD(nix::fcntl::FdFlag::FD_CLOEXEC),
            )
            .map_err(|error| Status::internal(error.to_string()))?;
            let master =
                channel::own(pty.master).map_err(|error| Status::internal(error.to_string()))?;
            (Stdio::Terminal(pty.slave), Io::Terminal(Arc::new(master)))
        }
        None => {
            let pipes = || {
                nix::unistd::pipe2(nix::fcntl::OFlag::O_CLOEXEC)
                    .map_err(|error| Status::internal(error.to_string()))
            };
            let (input_end, input) = pipes()?;
            let (output, output_end) = pipes()?;
            let (errors, errors_end) = pipes()?;
            let own =
                |fd: OwnedFd| channel::own(fd).map_err(|error| Status::internal(error.to_string()));
            (
                Stdio::Pipes {
                    input: input_end,
                    output: output_end,
                    errors: errors_end,
                },
                Io::Pipes {
                    input: own(input)?,
                    output: own(output)?,
                    errors: own(errors)?,
                },
            )
        }
    };
    let keep = first.keep.unwrap_or(false);
    let name = first.name.clone().filter(|name| keep && !name.is_empty());
    let (input, typed) = mpsc::channel(64);
    let command = Arc::new(Command {
        name: name.clone(),
        held: Mutex::new(Held::default()),
        changed: Notify::new(),
        input,
    });
    if let Some(name) = &name {
        let mut kept = kept();
        let runs = kept
            .get(name)
            .is_some_and(|found| found.held().ended.is_none());
        if runs {
            return Err(exec_name_taken(name.clone()));
        }
        kept.insert(name.clone(), Arc::clone(&command));
    }
    let mut unheld = Unheld(Some(Arc::clone(&command)));
    let plan = match machine::plan(&first.command, &variables, &cwd, user, stdio) {
        Ok(plan) => plan,
        Err(error) => {
            command.forget();
            return Err(Status::internal(error.to_string()));
        }
    };
    let timeout = first
        .timeout
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok());
    let deadline = timeout.and_then(|timeout| tokio::time::Instant::now().checked_add(timeout));
    let world = machine.world();
    let starting = tokio::task::spawn_blocking(move || {
        let starting = spawn::join(&plan, world.as_ref().map(AsFd::as_fd));
        drop(plan);
        starting
    })
    .await
    .map_err(|error| Status::internal(error.to_string()));
    let (send, receive) = mpsc::channel(64);
    let joined = match starting {
        Ok(Ok(mut starting)) => {
            let pid = starting.pid;
            let pidfd = starting.pidfd.take();
            let started = match deadline {
                Some(deadline) => tokio::time::timeout_at(deadline, starting.started()).await,
                None => Ok(starting.started().await),
            };
            match started {
                Ok(started) => Ok(started),
                Err(_) => {
                    let killed = pidfd.as_ref().is_some_and(|pidfd| {
                        // SAFETY: pidfd_send_signal takes the pidfd this call owns and plain numbers.
                        let sent = unsafe {
                            libc::syscall(
                                libc::SYS_pidfd_send_signal,
                                pidfd.as_raw_fd(),
                                libc::SIGKILL,
                                std::ptr::null::<libc::siginfo_t>(),
                                0,
                            )
                        };
                        sent == 0
                    });
                    tracing::info!(
                        pid,
                        pidfd = pidfd.as_ref().map(AsRawFd::as_raw_fd),
                        killed,
                        "a command did not start before its timeout; it is killed"
                    );
                    command.forget();
                    let _ = send.send(Ok(ending(Ending::Signal(libc::SIGKILL)))).await;
                    return Ok(Box::pin(ReceiverStream::new(receive)));
                }
            }
        }
        Ok(Err(error)) => Ok(Err(error)),
        Err(status) => Err(status),
    };
    let timeout =
        deadline.map(|deadline| deadline.saturating_duration_since(tokio::time::Instant::now()));
    match joined {
        Ok(Ok(joined)) => {
            unheld.0 = None;
            command.hold(
                &mut command.held(),
                send,
                0,
                first.typed,
                typing_of_exec(requests),
            );
            tokio::spawn(session(io, joined, typed, timeout, command, keep));
        }
        Ok(Err(error)) => {
            command.forget();
            let said = format!("cannot run {}: {error}\n", first.command.join(" ")).into_bytes();
            let said = match terminal {
                Some(_) => written::Written::Output(said),
                None => written::Written::Errors(said),
            };
            let _ = send.send(Ok(written(said))).await;
            let _ = send.send(Ok(ending(Ending::Code(127)))).await;
        }
        Err(status) => {
            command.forget();
            return Err(status);
        }
    }
    Ok(Box::pin(ReceiverStream::new(receive)))
}

/// Takes up a kept command by its name: first how much of what was typed it
/// has read, then what it wrote that the caller has not had (from `had` on
/// when the caller says it, how many bytes of that are gone when they are no
/// longer kept; what nobody had, the last megabyte at most, when it does
/// not), then what it writes; what arrives in `requests` is its input from
/// now on. A command that ended says how; it is forgotten once a join that
/// had everything is told.
pub async fn join(mut requests: Streaming<JoinRequest>) -> Result<BoxStream<Written>, Status> {
    let first = requests
        .message()
        .await?
        .ok_or_else(|| Status::invalid_argument("a join needs its request"))?;
    let Some(command) = kept().get(&first.exec).cloned() else {
        return Err(no_such_exec(first.exec));
    };
    let mut held = command.held();
    let from = match first.had {
        Some(had) => had.min(held.wrote),
        None => held
            .unheld_from
            .unwrap_or(held.wrote)
            .max(held.wrote.saturating_sub(UNSAID_MOST)),
    };
    let (given, missed) = Command::kept_from(&held, from);
    let (send, receive) = mpsc::channel(given.len() + 66);
    let _ = send.try_send(Ok(written(written::Written::Joined(Joined {
        read: held.read,
    }))));
    if missed > 0 {
        let _ = send.try_send(Ok(written(written::Written::Missed(missed))));
    }
    for said in given {
        let _ = send.try_send(Ok(said));
    }
    match held.ended.clone() {
        Some(ending) => {
            let _ = send.try_send(Ok(ending));
            // Told to a join that had everything, or that does not say what
            // it had and so is given all it will ask for, the end is told.
            let told = first.had.is_none_or(|had| had >= held.wrote);
            drop(held);
            if told {
                command.forget();
            }
        }
        None => {
            let wrote = held.wrote;
            command.hold(
                &mut held,
                send,
                wrote,
                first.typed,
                typing_of_join(requests),
            );
        }
    }
    Ok(Box::pin(ReceiverStream::new(receive)))
}

async fn type_in(
    pid: i32,
    input: Option<AsyncFd<OwnedFd>>,
    terminal: Option<Arc<AsyncFd<OwnedFd>>>,
    mut typed: mpsc::Receiver<Input>,
    keep: bool,
    named: bool,
) {
    let mut input = input;
    loop {
        let typed = match typed.recv().await {
            Some(Input::Typed(typed)) => typed,
            Some(Input::Gone) if named => continue,
            Some(Input::Gone) | None => {
                match &terminal {
                    Some(_) if keep => {}
                    Some(terminal) => {
                        let _ = channel::write_all(terminal, &[END_OF_TEXT]).await;
                    }
                    None => input = None,
                }
                drop(input);
                return;
            }
        };
        match typed.typed {
            Some(typed::Typed::Chunk(chunk)) => {
                let written = match (&input, &terminal) {
                    (_, Some(terminal)) => channel::write_all(terminal, &chunk.bytes).await,
                    (Some(input), None) => channel::write_all(input, &chunk.bytes).await,
                    (None, None) => Ok(()),
                };
                if let Err(error) = written {
                    tracing::debug!(%error, "the command takes no more input");
                }
            }
            Some(typed::Typed::Resize(size)) => {
                if let Some(terminal) = &terminal {
                    resize(terminal, size.columns, size.rows);
                }
            }
            Some(typed::Typed::Signal(sent)) => {
                if let Ok(sent) = Signal::try_from(sent) {
                    signal(pid, sent);
                }
            }
            Some(typed::Typed::End(_)) => match &terminal {
                Some(terminal) => {
                    let _ = channel::write_all(terminal, &[END_OF_TEXT]).await;
                }
                None => input = None,
            },
            None => {}
        }
    }
}

async fn read_some(from: &AsyncFd<OwnedFd>, buffer: &mut [u8]) -> usize {
    channel::read(from, buffer).await.unwrap_or(0)
}

async fn session(
    io: Io,
    joined: spawn::Joined,
    typed: mpsc::Receiver<Input>,
    timeout: Option<Duration>,
    command: Arc<Command>,
    keep: bool,
) {
    const GONE_GRACE: Duration = Duration::from_secs(3);
    let pid = joined.pid;
    let report = match channel::own(joined.report) {
        Ok(report) => report,
        Err(error) => {
            tracing::error!(%error, "cannot follow the command");
            return;
        }
    };
    let (input, output, errors, terminal) = match io {
        Io::Pipes {
            input,
            output,
            errors,
        } => (Some(input), Arc::new(output), Some(errors), None),
        Io::Terminal(terminal) => (None, Arc::clone(&terminal), None, Some(terminal)),
    };
    let named = command.name.is_some();
    let typing = tokio::spawn(type_in(pid, input, terminal, typed, keep, named));
    let deadline = async {
        match timeout {
            Some(timeout) => tokio::time::sleep(timeout).await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(deadline);
    let (mut output_open, mut errors_open) = (true, errors.is_some());
    let mut output_buffer = vec![0u8; CHUNK];
    let mut errors_buffer = vec![0u8; CHUNK];
    let mut status = [0u8; 4];
    let mut killed = false;
    let mut gone: Option<std::pin::Pin<Box<tokio::time::Sleep>>> = None;
    let ended = loop {
        tokio::select! {
            () = command.caller_gone(), if gone.is_none() && !keep => {
                tracing::info!(pid, "the caller of a command run inside went away; it is asked to end");
                signal(pid, Signal::Term);
                gone = Some(Box::pin(tokio::time::sleep(GONE_GRACE)));
            }
            () = async { match gone.as_mut() { Some(grace) => grace.as_mut().await, None => std::future::pending().await } }, if gone.is_some() && !killed => {
                killed = true;
                signal(pid, Signal::Kill);
            }
            read = read_some(&output, &mut output_buffer), if output_open => match read {
                0 => output_open = false,
                read => {
                    let bytes = output_buffer.get(..read).unwrap_or_default().to_vec();
                    if !command.deliver(written(written::Written::Output(bytes))).await && !keep {
                        signal(pid, Signal::Kill);
                    }
                }
            },
            read = async { match &errors { Some(errors) => read_some(errors, &mut errors_buffer).await, None => 0 } }, if errors_open => match read {
                0 => errors_open = false,
                read => {
                    let bytes = errors_buffer.get(..read).unwrap_or_default().to_vec();
                    if !command.deliver(written(written::Written::Errors(bytes))).await && !keep {
                        signal(pid, Signal::Kill);
                    }
                }
            },
            read = channel::read_exact(&report, &mut status) => break match read {
                Ok(()) => Ending::of(i32::from_le_bytes(status)),
                Err(_) => Ending::Signal(libc::SIGKILL),
            },
            () = &mut deadline, if !killed => {
                killed = true;
                signal(pid, Signal::Kill);
            }
        }
    };
    let drains = [
        (Some(&*output), output_open, true),
        (errors.as_ref(), errors_open, false),
    ];
    for (from, open, is_output) in drains {
        let Some(from) = from.filter(|_| open) else {
            continue;
        };
        let mut buffer = vec![0u8; CHUNK];
        while let Ok(read) = tokio::time::timeout(DRAIN, read_some(from, &mut buffer)).await {
            if read == 0 {
                break;
            }
            let bytes = buffer.get(..read).unwrap_or_default().to_vec();
            let said = match is_output {
                true => written::Written::Output(bytes),
                false => written::Written::Errors(bytes),
            };
            if !command.deliver(written(said)).await && !named {
                break;
            }
        }
    }
    typing.abort();
    command.finish(ending(ended)).await;
}
