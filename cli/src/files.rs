use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand, ValueHint};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use virtax_client::api::fs as api;

use crate::Ran;
use crate::completion::{self, Thing};
use crate::cx::Cx;
use crate::failure::{Class, Failure};
use crate::inside::{INTERRUPTED, lost, stdin};
use crate::json;
use crate::out::{Item, Passed, Shown, Side, Table, Terminal, View};
use crate::shown;
use crate::system::Interrupt;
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

fn type_word(kind: api::EntryType) -> &'static str {
    match kind {
        api::EntryType::File => "file",
        api::EntryType::Directory => "directory",
        api::EntryType::Symlink => "symlink",
        api::EntryType::Other => "other",
    }
}

fn modified(entry: &api::Entry) -> Shown {
    entry
        .modified
        .as_ref()
        .and_then(|at| jiff::Timestamp::new(at.seconds, at.nanos).ok())
        .map(shown::when)
        .into()
}

pub fn entry_item(entry: &api::Entry) -> View {
    let resolves = (entry.r#type() == api::EntryType::Symlink).then(|| {
        entry
            .target
            .map_or("nothing", |_| type_word(entry.target()))
            .to_owned()
    });
    View::Item(Item {
        fields: vec![
            ("Path", written(&entry.path).into()),
            ("Type", type_word(entry.r#type()).into()),
            ("Points to", entry.symlink.as_deref().map(written).into()),
            ("Resolves to", resolves.into()),
            ("Size", shown::bytes(entry.size).into()),
            ("Mode", octal(entry.mode).into()),
            ("Owner", format!("{}:{}", entry.uid, entry.gid).into()),
            ("Modified", modified(entry)),
        ],
    })
}

pub fn entry_table(entries: &[api::Entry]) -> View {
    let rows = entries
        .iter()
        .map(|entry| {
            vec![
                written(&entry.name).into(),
                type_word(entry.r#type()).into(),
                shown::bytes(entry.size).into(),
                octal(entry.mode).into(),
                modified(entry),
            ]
        })
        .collect();
    View::Table(Table {
        headings: vec!["NAME", "TYPE", "SIZE", "MODE", "MODIFIED"],
        rows,
        empty: "The directory is empty.",
    })
}

const ENTRY: &str = "virtax.control.fs.Entry";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Here {
    Standard,
    File(PathBuf),
}

pub fn here(word: &str) -> Result<Here, String> {
    match word {
        "-" => Ok(Here::Standard),
        "" => Err("an empty word is not a file".to_owned()),
        path => Ok(Here::File(PathBuf::from(path))),
    }
}

fn unreadable_here(path: &Path, error: &std::io::Error) -> Failure {
    let class = match error.kind() {
        std::io::ErrorKind::NotFound => Class::Missing,
        std::io::ErrorKind::PermissionDenied => Class::Forbidden,
        _ => Class::Unavailable,
    };
    Failure::new(class, format!("the file here cannot be used: {error}"))
        .detail("file", path.display().to_string())
}

#[derive(Args)]
pub struct Read {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[arg(help = "the file inside the machine")]
    pub file: String,
    #[arg(
        long,
        value_parser = here,
        value_hint = ValueHint::FilePath,
        help = "save it in this file here, or under its own name in this directory; standard output, unless given"
    )]
    pub output: Option<Here>,
    #[arg(long, value_parser = words::size, help = "start at this byte; the first, unless given")]
    pub offset: Option<u64>,
    #[arg(long, value_parser = words::size, help = "this many bytes; to the end of the file, unless given")]
    pub length: Option<u64>,
}

#[derive(Default)]
struct Received {
    entry: Option<api::Entry>,
    arrived: u64,
    sent: Option<u64>,
}

impl Received {
    fn whole(&self) -> Result<u64, Failure> {
        match self.sent {
            Some(sent) if sent == self.arrived => Ok(sent),
            Some(sent) => Err(
                Failure::unavailable("fewer or more bytes came than were sent")
                    .detail("sent", sent)
                    .detail("arrived", self.arrived),
            ),
            None => Err(
                Failure::unavailable("the file stopped coming before all of it came")
                    .detail("arrived", self.arrived),
            ),
        }
    }

    fn total(&self, offset: Option<u64>, length: Option<u64>) -> Option<u64> {
        let rest = self
            .entry
            .as_ref()?
            .size
            .saturating_sub(offset.unwrap_or(0));
        Some(length.map_or(rest, |length| length.min(rest)))
    }
}

struct Saving {
    target: PathBuf,
    part: PathBuf,
    file: tokio::fs::File,
}

impl Read {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let request = api::ReadRequest {
            machine: self.machine.clone(),
            path: self.file.clone().into_bytes(),
            offset: self.offset,
            length: self.length,
            user: None,
        };
        let mut interrupt = Interrupt::listen()?;
        let mut answers = cx.control().await?.fs.read(request).await?.into_inner();
        let output = self.output.clone().unwrap_or(Here::Standard);
        let mut received = Received::default();
        let mut saving: Option<Saving> = None;
        let mut standard = Passed::to(Side::Stdout, Terminal::Kept);
        let mut progress = cx.out.progress();
        loop {
            let answer = tokio::select! {
                answer = answers.message() => answer,
                _ = interrupt.recv() => {
                    if let Some(saving) = saving {
                        let _ = tokio::fs::remove_file(&saving.part).await;
                    }
                    return Ok(INTERRUPTED);
                }
            };
            let read = match answer {
                Ok(Some(read)) => read,
                Ok(None) => break,
                Err(status) => {
                    if let Some(saving) = saving {
                        let _ = tokio::fs::remove_file(&saving.part).await;
                    }
                    return Err(status.into());
                }
            };
            if cx.out.json && output == Here::Standard {
                cx.out
                    .item(json::of(&read, "virtax.control.fs.Read"), View::Nothing);
            }
            match read.read {
                Some(api::read::Read::Entry(entry)) => received.entry = Some(entry),
                Some(api::read::Read::Bytes(bytes)) => {
                    received.arrived += u64::try_from(bytes.len()).unwrap_or(u64::MAX);
                    match &output {
                        Here::Standard if !cx.out.json => standard.write(&bytes),
                        Here::Standard => {}
                        Here::File(to) => {
                            if saving.is_none() {
                                saving = Some(self.open(to, &received).await?);
                            }
                            if let Some(open) = saving.as_mut()
                                && let Err(error) = open.file.write_all(&bytes).await
                            {
                                let _ = tokio::fs::remove_file(&open.part).await;
                                return Err(unreadable_here(&open.target, &error));
                            }
                            progress
                                .moved(received.arrived, received.total(self.offset, self.length));
                        }
                    }
                }
                Some(api::read::Read::End(end)) => received.sent = Some(end.sent),
                None => {}
            }
        }
        let Here::File(to) = &output else {
            received.whole()?;
            return Ok(0);
        };
        let saving = match saving {
            Some(saving) => saving,
            None => self.open(to, &received).await?,
        };
        if let Err(failure) = received.whole() {
            let _ = tokio::fs::remove_file(&saving.part).await;
            return Err(failure);
        }
        let Saving { target, part, file } = saving;
        let finished = async {
            file.sync_all().await?;
            drop(file);
            tokio::fs::rename(&part, &target).await
        };
        if let Err(error) = finished.await {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(unreadable_here(&target, &error));
        }
        drop(progress);
        let shown_to = to.display().to_string();
        let view = View::Text(format!(
            "Saved {} of {} in the machine {} to {shown_to}.",
            shown::bytes(received.arrived),
            self.file,
            self.machine
        ));
        let json = serde_json::json!({
            "machine": self.machine,
            "from": self.file,
            "to": shown_to,
            "saved": received.arrived,
        });
        cx.out.answer(json, view);
        Ok(0)
    }

    async fn open(&self, to: &Path, received: &Received) -> Result<Saving, Failure> {
        let target = if tokio::fs::metadata(to)
            .await
            .is_ok_and(|metadata| metadata.is_dir())
        {
            let own = received
                .entry
                .as_ref()
                .map(|entry| entry.name.clone())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| {
                    self.file
                        .trim_end_matches('/')
                        .rsplit('/')
                        .next()
                        .unwrap_or_default()
                        .as_bytes()
                        .to_vec()
                });
            to.join(plain_name(&own, System::HERE).ok_or_else(|| {
                Failure::invalid(format!(
                    "the file's name in the machine, {}, is not one plain name, so it is not saved in {}: name the file to save it in with --output",
                    written(&own),
                    to.display()
                ))
                .detail("name", written(&own))
            })?)
        } else {
            to.to_path_buf()
        };
        let mut part_name = OsString::from(".");
        part_name.push(target.file_name().unwrap_or(OsStr::new("vx")));
        part_name.push(format!(".vx-{}", std::process::id()));
        let part = target.with_file_name(part_name);
        let file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)
            .await
            .map_err(|error| unreadable_here(&target, &error))?;
        Ok(Saving { target, part, file })
    }
}

/// The systems whose rule for a file's name in a directory vx knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum System {
    Unix,
    Windows,
}

impl System {
    const HERE: Self = if cfg!(windows) {
        Self::Windows
    } else {
        Self::Unix
    };
}

/// A file read into a directory is named by one plain name of the machine's: one name of a file in that directory on
/// this computer, with no separator of paths in it, neither the machine's nor this computer's, and not . or ..; on
/// Windows, also no drive or stream (:) and no name Windows keeps for a device.
fn plain_name(name: &[u8], system: System) -> Option<OsString> {
    if name.is_empty() || name == b"." || name == b".." || name.contains(&b'/') || name.contains(&0)
    {
        return None;
    }
    if system == System::Windows {
        let text = std::str::from_utf8(name).ok()?;
        let device = text
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end_matches(' ')
            .to_ascii_uppercase();
        let numbered = device
            .strip_prefix("COM")
            .or_else(|| device.strip_prefix("LPT"))
            .is_some_and(|number| {
                matches!(
                    number,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"
                ) || matches!(number, "\u{b9}" | "\u{b2}" | "\u{b3}")
            });
        let kept = numbered
            || matches!(
                device.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            );
        if text.contains(['\\', ':']) || text.ends_with(['.', ' ']) || kept {
            return None;
        }
    }
    let own = local(name)?;
    let mut parts = Path::new(&own).components();
    match (parts.next(), parts.next()) {
        (Some(std::path::Component::Normal(part)), None) if part == own.as_os_str() => Some(own),
        _ => None,
    }
}

#[cfg(unix)]
fn local(name: &[u8]) -> Option<OsString> {
    use std::os::unix::ffi::OsStrExt;
    Some(OsStr::from_bytes(name).to_os_string())
}

#[cfg(not(unix))]
fn local(name: &[u8]) -> Option<OsString> {
    std::str::from_utf8(name).ok().map(OsString::from)
}

#[derive(Args)]
pub struct Write {
    #[arg(help = "the machine", add = completion::thing(Thing::Machine))]
    pub machine: String,
    #[arg(help = "the file inside the machine")]
    pub file: String,
    #[arg(
        long,
        value_parser = here,
        value_hint = ValueHint::FilePath,
        help = "the file here to send; standard input, unless given"
    )]
    pub input: Option<Here>,
    #[arg(long, value_parser = words::bits, help = "its permission bits in octal, such as 600")]
    pub mode: Option<u32>,
}

enum Source {
    Standard(mpsc::Receiver<Vec<u8>>),
    File(PathBuf, tokio::fs::File),
}

impl Source {
    async fn next(&mut self) -> Result<Option<Vec<u8>>, Failure> {
        match self {
            Self::Standard(keys) => Ok(keys.recv().await),
            Self::File(path, file) => {
                let mut buffer = vec![0; 64 * 1024];
                let read = file
                    .read(&mut buffer)
                    .await
                    .map_err(|error| unreadable_here(path, &error))?;
                buffer.truncate(read);
                Ok((read > 0).then_some(buffer))
            }
        }
    }
}

fn chunk(bytes: Vec<u8>) -> api::WriteRequest {
    api::WriteRequest {
        request: Some(api::write_request::Request::Chunk(api::Chunk { bytes })),
    }
}

impl Write {
    pub async fn run(self, cx: &mut Cx) -> Ran {
        let (size, mut source) = match self.input.clone().unwrap_or(Here::Standard) {
            Here::Standard => (None, Source::Standard(stdin())),
            Here::File(path) => {
                let file = tokio::fs::File::open(&path)
                    .await
                    .map_err(|error| unreadable_here(&path, &error))?;
                let metadata = file
                    .metadata()
                    .await
                    .map_err(|error| unreadable_here(&path, &error))?;
                let size = metadata.is_file().then_some(metadata.len());
                (size, Source::File(path, file))
            }
        };
        let start = api::WriteRequest {
            request: Some(api::write_request::Request::Start(api::WriteStart {
                machine: self.machine,
                path: self.file.into_bytes(),
                mode: self.mode,
                size,
                user: None,
            })),
        };
        let (sender, receiver) = mpsc::channel(16);
        sender.send(start).await.map_err(|_| lost())?;
        let mut interrupt = Interrupt::listen()?;
        let mut client = cx.control().await?.fs.clone();
        let mut progress = cx.out.progress();
        let call = client.write(ReceiverStream::new(receiver));
        let pump = async {
            let mut moved = 0;
            while let Some(bytes) = source.next().await? {
                moved += u64::try_from(bytes.len()).unwrap_or(u64::MAX);
                if sender.send(chunk(bytes)).await.is_err() {
                    break;
                }
                progress.moved(moved, size);
            }
            drop(sender);
            Ok::<_, Failure>(())
        };
        let (answer, pumped) = tokio::select! {
            both = async { tokio::join!(call, pump) } => both,
            _ = interrupt.recv() => return Ok(INTERRUPTED),
        };
        let entry = answer?.into_inner();
        pumped?;
        drop(progress);
        let view = View::Text(format!(
            "Wrote {} to {}.",
            shown::bytes(entry.size),
            written(&entry.path)
        ));
        cx.out.answer(json::of(&entry, ENTRY), view);
        Ok(0)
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
        let request = api::StatRequest {
            machine: self.machine,
            path: self.at.into_bytes(),
            user: None,
        };
        let entry = cx.control().await?.fs.stat(request).await?.into_inner();
        cx.out.answer(json::of(&entry, ENTRY), entry_item(&entry));
        Ok(0)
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
        let request = api::ListRequest {
            machine: self.machine,
            path: self.directory.into_bytes(),
            user: None,
        };
        let mut interrupt = Interrupt::listen()?;
        let mut listed = cx.control().await?.fs.list(request).await?.into_inner();
        let mut entries = Vec::new();
        loop {
            tokio::select! {
                entry = listed.message() => match entry? {
                    Some(entry) => entries.push(entry),
                    None => break,
                },
                _ = interrupt.recv() => return Ok(INTERRUPTED),
            }
        }
        entries.sort_by(|one, other| one.name.cmp(&other.name));
        let shaped: Vec<json::Json> = entries.iter().map(|entry| json::of(entry, ENTRY)).collect();
        let json = json::Json::later(
            move || serde_json::json!({ "entries": shaped.into_iter().map(json::Json::value).collect::<Vec<_>>() }),
        );
        cx.out.answer(json, entry_table(&entries));
        Ok(0)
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
        let request = api::MkdirRequest {
            machine: self.machine,
            path: self.directory.into_bytes(),
            mode: self.mode,
            user: None,
        };
        let entry = cx.control().await?.fs.mkdir(request).await?.into_inner();
        let view = View::Text(format!("Made {}.", written(&entry.path)));
        cx.out.answer(json::of(&entry, ENTRY), view);
        Ok(0)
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
        let request = api::RemoveRequest {
            machine: self.machine,
            path: self.at.into_bytes(),
            recursive: self.recursive.then_some(true),
            user: None,
        };
        let answer = cx.control().await?.fs.remove(request).await?.into_inner();
        let view = View::Text(format!("Removed {}.", written(&answer.removed)));
        cx.out
            .answer(json::of(&answer, "virtax.control.fs.RemoveAnswer"), view);
        Ok(0)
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
        let request = api::RenameRequest {
            machine: self.machine,
            from: self.from.into_bytes(),
            to: self.to.into_bytes(),
            overwrite: Some(!self.keep),
            user: None,
        };
        let entry = cx.control().await?.fs.rename(request).await?.into_inner();
        let view = View::Text(format!("Moved to {}.", written(&entry.path)));
        cx.out.answer(json::of(&entry, ENTRY), view);
        Ok(0)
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
        let request = api::RealpathRequest {
            machine: self.machine,
            path: self.at.into_bytes(),
            user: None,
        };
        let answer = cx.control().await?.fs.realpath(request).await?.into_inner();
        let view = View::Text(written(&answer.path));
        cx.out
            .answer(json::of(&answer, "virtax.control.fs.RealpathAnswer"), view);
        Ok(0)
    }
}

#[cfg(test)]
mod plain_names {
    use super::{System, plain_name};

    fn taken(name: &str, system: System) -> bool {
        plain_name(name.as_bytes(), system).is_some()
    }

    #[test]
    fn one_plain_name_is_taken_on_both_systems() {
        for name in [
            "hello.txt",
            "a b",
            ".hidden",
            "..x",
            "naïve.txt",
            "CONTRACT.txt",
            "com10",
        ] {
            assert!(taken(name, System::Unix), "{name}");
            assert!(taken(name, System::Windows), "{name}");
        }
    }

    #[test]
    fn a_name_that_is_not_one_plain_name_is_refused_on_both_systems() {
        for name in ["", ".", "..", "a/b", "../x", "/x", "x/", "a/../b", "x\0y"] {
            assert!(!taken(name, System::Unix), "{name:?}");
            assert!(!taken(name, System::Windows), "{name:?}");
        }
    }

    #[test]
    fn on_windows_its_own_separators_drives_streams_and_devices_are_refused_too() {
        for name in [
            "a\\b",
            "..\\x",
            "\\x",
            "C:x",
            "C:\\x",
            "\\\\host\\share\\x",
            "x:stream",
            "x.",
            "x..",
            "x ",
            "CON",
            "con.txt",
            "NUL",
            "Aux.log",
            "PRN",
            "COM1",
            "lpt9.txt",
            "COM\u{b9}",
            "CONIN$",
            "CONOUT$",
        ] {
            assert!(!taken(name, System::Windows), "{name:?}");
        }
    }

    /// On Unix, where \ and : are bytes of a name like any other.
    #[cfg(unix)]
    #[test]
    fn on_unix_a_backslash_and_a_colon_are_of_the_name() {
        assert!(taken("a\\b", System::Unix));
        assert!(taken("x:stream", System::Unix));
    }

    #[test]
    fn a_name_that_is_not_text_is_taken_only_where_names_are_bytes() {
        assert!(plain_name(b"caf\xe9", System::Windows).is_none());
        #[cfg(unix)]
        assert!(plain_name(b"caf\xe9", System::Unix).is_some());
    }
}
