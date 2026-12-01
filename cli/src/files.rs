#![expect(dead_code, reason = "the calls are wired once the control API lands")]

use std::fmt::Write as _;

use clap::{Args, Subcommand, ValueHint};

use crate::Ran;
use crate::completion::{self, Thing};
use crate::cx::Cx;
use crate::inside::unwired;
use crate::words;

#[derive(Subcommand)]
pub enum Fs {
    #[command(about = "Print a file from inside a machine, or save it here")]
    Read(Read),
    #[command(about = "Write a file inside a machine, from a file here or from standard input")]
    Write(Write),
    #[command(about = "Show what is at a path inside a machine")]
    Stat(Stat),
    #[command(about = "List a directory inside a machine")]
    List(List),
    #[command(about = "Make a directory inside a machine, and the directories missing on the way")]
    Mkdir(Mkdir),
    #[command(
        about = "Remove a file, a symlink or, with --recursive, a directory inside a machine"
    )]
    Remove(Remove),
    #[command(about = "Move what is at one path inside a machine to another")]
    Rename(Rename),
    #[command(about = "Print a path inside a machine with its symlinks followed")]
    Realpath(Realpath),
}

impl Fs {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        match self {
            Self::Read(command) => command.run(cx).await,
            Self::Write(command) => command.run(cx).await,
            Self::Stat(command) => command.run(cx).await,
            Self::List(command) => command.run(cx).await,
            Self::Mkdir(command) => command.run(cx).await,
            Self::Remove(command) => command.run(cx).await,
            Self::Rename(command) => command.run(cx).await,
            Self::Realpath(command) => command.run(cx).await,
        }
    }
}

pub fn written(path: &[u8]) -> String {
    let mut text = String::with_capacity(path.len());
    for chunk in path.utf8_chunks() {
        text.push_str(chunk.valid());
        for byte in chunk.invalid() {
            let _ = write!(text, "\\x{byte:02x}");
        }
    }
    text
}

pub fn octal(mode: u32) -> String {
    format!("0{:03o}", mode & 0o7777)
}

#[derive(Args)]
pub struct Read {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[arg(help = "the file inside the machine")]
    pub file: String,
    #[arg(
        long,
        value_hint = ValueHint::FilePath,
        help = "save it in this file here, or under its own name in this directory; standard output, unless given"
    )]
    pub output: Option<String>,
    #[arg(long, value_parser = words::size, help = "start at this byte; the first, unless given")]
    pub offset: Option<u64>,
    #[arg(long, value_parser = words::size, help = "this many bytes; to the end of the file, unless given")]
    pub length: Option<u64>,
}

impl Read {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct Write {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[arg(help = "the file inside the machine")]
    pub file: String,
    #[arg(
        long,
        value_hint = ValueHint::FilePath,
        help = "the file here to send; standard input, unless given"
    )]
    pub input: Option<String>,
    #[arg(long, value_parser = words::bits, help = "its permission bits in octal, such as 600")]
    pub mode: Option<u32>,
}

impl Write {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct Stat {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[arg(help = "the path inside the machine")]
    pub at: String,
}

impl Stat {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct List {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[arg(help = "the directory inside the machine")]
    pub directory: String,
}

impl List {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct Mkdir {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[arg(help = "the directory to make")]
    pub directory: String,
    #[arg(long, value_parser = words::bits, help = "its permission bits in octal; 755, unless given")]
    pub mode: Option<u32>,
}

impl Mkdir {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct Remove {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[arg(help = "the path inside the machine")]
    pub at: String,
    #[arg(long, help = "remove a directory and everything in it")]
    pub recursive: bool,
}

impl Remove {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct Rename {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[arg(help = "the path it is at")]
    pub from: String,
    #[arg(help = "the path it goes to")]
    pub to: String,
    #[arg(
        long,
        help = "fail when something is at the destination already, and do not replace it"
    )]
    pub keep: bool,
}

impl Rename {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}

#[derive(Args)]
pub struct Realpath {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[arg(help = "the path inside the machine")]
    pub at: String,
}

impl Realpath {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let _ = cx;
        Err(unwired())
    }
}
