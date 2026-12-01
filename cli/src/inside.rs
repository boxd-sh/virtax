#![expect(dead_code, reason = "the calls are wired once the control API lands")]

use std::io::{IsTerminal, Read};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use clap::Args;
use nix::sys::termios::{self, SetArg, Termios};
use tokio::sync::mpsc;

use crate::Ran;
use crate::completion::{self, Thing};
use crate::cx::Cx;
use crate::failure::Failure;
use crate::making;
use crate::words::{self, Inner, Services};

pub fn unwired() -> Failure {
    Failure::unavailable("not wired to the API yet")
}

#[derive(Args)]
pub struct Exec {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[arg(help = "the command and its arguments; put -- before them when one starts with -")]
    pub words: Vec<String>,
    #[arg(long, value_parser = words::pair, help = "a variable for this command, NAME=VALUE, over the machine's own; give it once for each")]
    pub env: Vec<(String, String)>,
    #[arg(long, help = "the directory it runs in")]
    pub cwd: Option<String>,
    #[arg(long, help = "the user it runs as")]
    pub user: Option<String>,
    #[arg(long, value_parser = words::span, help = "kill it when it has not ended by then")]
    pub timeout: Option<u64>,
    #[arg(
        long,
        help = "give it no terminal; it has one whenever vx's standard input and standard output are both a terminal, unless this is given"
    )]
    pub no_terminal: bool,
}

pub const EXEC_FAILED: u8 = 125;

impl Exec {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        match self.exec(cx).await {
            Ok(code) => Ok(code),
            Err(failure) => {
                cx.out.problem(&failure);
                Ok(EXEC_FAILED)
            }
        }
    }

    async fn exec(self, cx: &mut Cx) -> Ran {
        let terminal = (!self.no_terminal).then(window).flatten();
        if self.words.is_empty() {
            return Err(Failure::invalid("give the command to run"));
        }
        let _ = (terminal, cx);
        Err(unwired())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub columns: u16,
    pub rows: u16,
}

pub fn window() -> Option<Window> {
    if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        return None;
    }
    let (terminal_size::Width(columns), terminal_size::Height(rows)) =
        terminal_size::terminal_size_of(std::io::stdout())
            .unwrap_or((terminal_size::Width(80), terminal_size::Height(24)));
    Some(Window { columns, rows })
}

pub struct Raw {
    saved: Termios,
}

impl Raw {
    pub fn enter() -> Result<Self, Failure> {
        let stdin = std::io::stdin();
        let saved = termios::tcgetattr(&stdin).map_err(|error| {
            Failure::unavailable(format!("the terminal cannot be set: {error}"))
        })?;
        let mut raw = saved.clone();
        termios::cfmakeraw(&mut raw);
        termios::tcsetattr(&stdin, SetArg::TCSANOW, &raw).map_err(|error| {
            Failure::unavailable(format!("the terminal cannot be set: {error}"))
        })?;
        Ok(Self { saved })
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        let _ = termios::tcsetattr(std::io::stdin(), SetArg::TCSANOW, &self.saved);
    }
}

pub fn stdin() -> mpsc::Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::channel(16);
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin();
        let mut buffer = vec![0; 64 * 1024];
        loop {
            match stdin.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    let chunk = buffer.get(..read).unwrap_or_default().to_vec();
                    if sender.blocking_send(chunk).is_err() {
                        break;
                    }
                }
            }
        }
    });
    receiver
}

pub const INTERRUPTED: u8 = 130;

pub fn signalled(name: &str) -> u8 {
    let number = name
        .parse::<i32>()
        .ok()
        .or_else(|| {
            let full = if name.starts_with("SIG") {
                name.to_owned()
            } else {
                format!("SIG{}", name.to_uppercase())
            };
            full.parse::<nix::sys::signal::Signal>()
                .ok()
                .map(|signal| signal as i32)
        })
        .unwrap_or(0);
    u8::try_from((128 + number).rem_euclid(256)).unwrap_or(u8::MAX)
}

pub fn exited(code: i32) -> u8 {
    u8::try_from(code.rem_euclid(256)).unwrap_or(u8::MAX)
}

#[derive(Args)]
pub struct Logs {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[arg(
        long,
        help = "go on, printing each line as it is written, until interrupted"
    )]
    pub follow: bool,
    #[arg(long, help = "only this many of the last lines")]
    pub tail: Option<u32>,
}

impl Logs {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

pub fn listen(word: &str) -> Result<SocketAddr, String> {
    if let Ok(port) = word.parse::<u16>() {
        return Ok(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port));
    }
    word.parse::<SocketAddr>()
        .map_err(|_| format!("'{word}' is not a port or ADDRESS:PORT"))
}

#[derive(Args)]
pub struct Tunnel {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[arg(help = "the port inside the machine")]
    pub port: u16,
    #[arg(
        long,
        value_parser = listen,
        help = "listen on this local port, or ADDRESS:PORT, and make each connection to it a tunnel; standard input and output are the connection, unless given"
    )]
    pub listen: Option<SocketAddr>,
}

impl Tunnel {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct Call {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[arg(help = "the guest service", add = completion::thing(Thing::GuestService))]
    pub service: String,
    #[arg(help = "the operation, as the service names it")]
    pub method: String,
}

impl Call {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct Env {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[command(flatten)]
    pub inner: Inner,
}

impl Env {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let environment = making::environment(&self.inner)?;
        let _ = (environment, cx);
        Err(unwired())
    }
}

#[derive(Args)]
pub struct GuestServices {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[arg(help = "each guest service it has; with none, it has none", add = completion::thing(Thing::GuestService))]
    pub names: Vec<String>,
    #[command(flatten)]
    pub services: Services,
}

impl GuestServices {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let services = making::services(&self.names, &self.services)?;
        let _ = (services, cx);
        Err(unwired())
    }
}
