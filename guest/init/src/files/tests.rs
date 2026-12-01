use std::ffi::OsStr;
use std::fs;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::Duration;

use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;
use tonic::Code;
use tonic::transport::{Channel, Server};
use virtax_init_proto::files::files_client::FilesClient;
use virtax_init_proto::files::{
    self as proto, Chunk, Entry, EntryType, ListRequest, MkdirRequest, ReadRequest,
    RealpathRequest, RemoveRequest, RenameRequest, StatRequest, WriteRequest, read,
};
use virtax_program::failure_detail;

use super::{Files, Place, User, not_begun};

const HOME: &[u8] = b"/home/me";

struct Machine {
    _dir: TempDir,
    root: PathBuf,
    client: FilesClient<Channel>,
    stop: CancellationToken,
}

impl Drop for Machine {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl Machine {
    async fn start() -> Self {
        Self::as_user(me()).await
    }

    async fn as_user(user: User) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        fs::create_dir_all(root.join("home/me")).unwrap();
        let opened = OwnedFd::from(fs::File::open(&root).unwrap());
        let files = Files::new(move || Ok(Place::new(opened.try_clone()?, user.clone())));
        Self::serve(dir, root, files).await
    }

    async fn serve(dir: TempDir, root: PathBuf, files: Files) -> Self {
        let socket = dir.path().join("files.sock");
        let stop = CancellationToken::new();
        let router = Server::builder().add_service(files.server());
        let serving = stop.clone();
        let at = socket.clone();
        tokio::spawn(async move { virtax_program::serve_unix(router, &at, serving).await });
        while !socket.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let client = FilesClient::new(virtax_program::unix_channel(socket));
        Self {
            _dir: dir,
            root,
            client,
            stop,
        }
    }

    fn at(&self, inside: &str) -> PathBuf {
        self.root.join(inside.trim_start_matches('/'))
    }

    fn at_bytes(&self, inside: &[u8]) -> PathBuf {
        self.root.join(
            Path::new(OsStr::from_bytes(inside))
                .strip_prefix("/")
                .unwrap(),
        )
    }

    async fn write(&self, path: &[u8], bytes: &[u8]) -> Result<Entry, tonic::Status> {
        self.write_with(path, None, None, bytes).await
    }

    async fn write_with(
        &self,
        path: &[u8],
        mode: Option<u32>,
        size: Option<u64>,
        bytes: &[u8],
    ) -> Result<Entry, tonic::Status> {
        let mut messages = vec![WriteRequest {
            path: path.to_vec(),
            mode,
            size,
            bytes: None,
        }];
        for chunk in bytes.chunks(1000) {
            messages.push(WriteRequest {
                bytes: Some(Chunk {
                    bytes: chunk.to_vec(),
                }),
                ..WriteRequest::default()
            });
        }
        self.client
            .clone()
            .write(tokio_stream::iter(messages))
            .await
            .map(tonic::Response::into_inner)
    }

    async fn stat(&self, path: &[u8]) -> Result<Entry, tonic::Status> {
        self.client
            .clone()
            .stat(StatRequest {
                path: path.to_vec(),
            })
            .await
            .map(tonic::Response::into_inner)
    }

    async fn read(
        &self,
        path: &[u8],
        offset: Option<u64>,
        length: Option<u64>,
    ) -> Result<(Entry, Vec<u8>, u64, usize), tonic::Status> {
        let mut answers = self
            .client
            .clone()
            .read(ReadRequest {
                path: path.to_vec(),
                offset,
                length,
            })
            .await?
            .into_inner();
        let mut entry = None;
        let mut bytes = Vec::new();
        let mut chunks = 0;
        while let Some(answer) = answers.next().await {
            match answer?.read.unwrap() {
                read::Read::Entry(first) => {
                    assert!(entry.is_none() && bytes.is_empty(), "the entry comes first");
                    entry = Some(first);
                }
                read::Read::Chunk(chunk) => {
                    assert!(entry.is_some());
                    chunks += 1;
                    bytes.extend(chunk.bytes);
                }
                read::Read::End(end) => {
                    assert!(answers.next().await.is_none(), "the end comes last");
                    return Ok((entry.unwrap(), bytes, end.sent, chunks));
                }
            }
        }
        panic!("the read never said its end");
    }

    async fn list(&self, path: &[u8]) -> Result<Vec<Entry>, tonic::Status> {
        let mut answers = self
            .client
            .clone()
            .list(ListRequest {
                path: path.to_vec(),
            })
            .await?
            .into_inner();
        let mut entries = Vec::new();
        while let Some(entry) = answers.next().await {
            entries.push(entry?);
        }
        Ok(entries)
    }

    async fn mkdir(&self, path: &[u8], mode: Option<u32>) -> Result<Entry, tonic::Status> {
        self.client
            .clone()
            .mkdir(MkdirRequest {
                path: path.to_vec(),
                mode,
            })
            .await
            .map(tonic::Response::into_inner)
    }

    async fn remove(&self, path: &[u8], recursive: Option<bool>) -> Result<Vec<u8>, tonic::Status> {
        self.client
            .clone()
            .remove(RemoveRequest {
                path: path.to_vec(),
                recursive,
            })
            .await
            .map(|answer| answer.into_inner().removed)
    }

    async fn rename(
        &self,
        from: &[u8],
        to: &[u8],
        overwrite: Option<bool>,
    ) -> Result<Entry, tonic::Status> {
        self.client
            .clone()
            .rename(RenameRequest {
                from: from.to_vec(),
                to: to.to_vec(),
                overwrite,
            })
            .await
            .map(tonic::Response::into_inner)
    }

    async fn realpath(&self, path: &[u8]) -> Result<Vec<u8>, tonic::Status> {
        self.client
            .clone()
            .realpath(RealpathRequest {
                path: path.to_vec(),
            })
            .await
            .map(|answer| answer.into_inner().path)
    }
}

fn me() -> User {
    User {
        uid: nix::unistd::getuid().as_raw(),
        gid: nix::unistd::getgid().as_raw(),
        groups: nix::unistd::getgroups()
            .unwrap()
            .into_iter()
            .map(nix::unistd::Gid::as_raw)
            .collect(),
        home: HOME.to_vec(),
    }
}

fn refused<T: std::fmt::Debug>(answer: Result<T, tonic::Status>, code: Code) -> tonic::Status {
    match answer {
        Err(status) => {
            assert_eq!(status.code(), code, "{status:?}");
            status
        }
        Ok(answer) => panic!("expected {code:?}, got {answer:?}"),
    }
}

trait HasPath: prost::Message + Default {
    fn path(self) -> Vec<u8>;
}

macro_rules! has_path {
    ($($name:ident),*) => {$(
        impl HasPath for proto::$name {
            fn path(self) -> Vec<u8> {
                self.path
            }
        }
    )*};
}

has_path!(
    NotFound,
    Denied,
    Exists,
    IsDirectory,
    NotDirectory,
    NotEmpty,
    NotRegular,
    Busy,
    Loop
);

fn path_of<T: HasPath>(status: &tonic::Status, name: &str) -> Vec<u8> {
    failure_detail::<T>(status, &format!("virtax.files.{name}"))
        .unwrap_or_else(|| panic!("{status:?} has no {name}"))
        .path()
}

fn kind(entry: &Entry) -> EntryType {
    entry.r#type()
}

fn target(entry: &Entry) -> Option<EntryType> {
    entry
        .target
        .map(|target| EntryType::try_from(target).unwrap())
}

fn leftovers(root: &Path) -> Vec<PathBuf> {
    fs::read_dir(root)
        .unwrap()
        .map(|found| found.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .as_bytes()
                .starts_with(b".virtax-write-")
        })
        .collect()
}

#[tokio::test]
async fn a_written_file_reads_back_with_its_entry_first_and_its_end_last() {
    let machine = Machine::start().await;
    let contents: Vec<u8> = (0..300_000u32).map(|n| (n % 251) as u8).collect();
    let written = machine.write(b"/data/blob", &contents).await.unwrap();
    assert_eq!(kind(&written), EntryType::File);
    assert_eq!(target(&written), Some(EntryType::File));
    assert_eq!(written.size, contents.len() as u64);
    assert_eq!(written.mode, 0o644);
    assert_eq!(written.path, b"/data/blob");
    assert_eq!(written.name, b"blob");
    assert_eq!(written.uid, me().uid);
    assert!(written.modified.is_some());
    assert_eq!(fs::read(machine.at("data/blob")).unwrap(), contents);

    let (entry, bytes, sent, chunks) = machine.read(b"/data/blob", None, None).await.unwrap();
    assert_eq!(entry, written);
    assert_eq!(bytes, contents);
    assert_eq!(sent, contents.len() as u64);
    assert_eq!(chunks, 3);

    let (_, part, sent, _) = machine
        .read(b"/data/blob", Some(1000), Some(5))
        .await
        .unwrap();
    assert_eq!(part, contents[1000..1005]);
    assert_eq!(sent, 5);
    let (_, tail, sent, _) = machine
        .read(b"/data/blob", Some(299_990), None)
        .await
        .unwrap();
    assert_eq!(tail, contents[299_990..]);
    assert_eq!(sent, 10);
    let (_, none, sent, _) = machine
        .read(b"/data/blob", Some(400_000), Some(10))
        .await
        .unwrap();
    assert!(none.is_empty());
    assert_eq!(sent, 0);
}

#[tokio::test]
async fn an_empty_file_is_written_and_read() {
    let machine = Machine::start().await;
    let written = machine.write(b"/empty", b"").await.unwrap();
    assert_eq!(written.size, 0);
    let (_, bytes, sent, chunks) = machine.read(b"/empty", None, None).await.unwrap();
    assert!(bytes.is_empty());
    assert_eq!((sent, chunks), (0, 0));
}

#[tokio::test]
async fn a_relative_path_starts_in_the_users_home() {
    let machine = Machine::start().await;
    let written = machine.write(b"notes/today.txt", b"hello").await.unwrap();
    assert_eq!(written.path, b"notes/today.txt");
    assert_eq!(
        fs::read(machine.at("home/me/notes/today.txt")).unwrap(),
        b"hello"
    );
    assert_eq!(
        machine.realpath(b"notes/../x").await.unwrap(),
        b"/home/me/x"
    );
}

#[tokio::test]
async fn names_that_are_not_utf8_work_everywhere() {
    let machine = Machine::start().await;
    let name: &[u8] = b"caf\xe9-\xff\xfe";
    let path = [b"/odd/", name].concat();
    machine.write(&path, b"bytes").await.unwrap();
    assert_eq!(fs::read(machine.at_bytes(&path)).unwrap(), b"bytes");
    let entry = machine.stat(&path).await.unwrap();
    assert_eq!(entry.name, name);
    let listed = machine.list(b"/odd").await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, name);
    assert_eq!(listed[0].path, path);
    let moved = [b"/odd/\x80", name].concat();
    assert_eq!(
        machine.rename(&path, &moved, None).await.unwrap().name,
        [b"\x80", name].concat()
    );
    assert_eq!(machine.realpath(&moved).await.unwrap(), moved);
    let (_, bytes, _, _) = machine.read(&moved, None, None).await.unwrap();
    assert_eq!(bytes, b"bytes");
    assert_eq!(machine.remove(&moved, None).await.unwrap(), moved);
}

#[tokio::test]
async fn a_path_that_is_empty_or_has_a_zero_byte_is_refused() {
    let machine = Machine::start().await;
    for path in [&b""[..], b"/a\0b"] {
        let status = refused(machine.stat(path).await, Code::InvalidArgument);
        assert!(failure_detail::<proto::BadPath>(&status, "virtax.files.BadPath").is_some());
        refused(machine.write(path, b"x").await, Code::InvalidArgument);
        refused(machine.list(path).await, Code::InvalidArgument);
        refused(machine.realpath(path).await, Code::InvalidArgument);
        refused(
            machine.rename(b"/a", path, None).await,
            Code::InvalidArgument,
        );
    }
}

#[tokio::test]
async fn a_symlink_is_answered_as_itself_with_what_it_resolves_to() {
    let machine = Machine::start().await;
    fs::write(machine.at("file"), b"twelve bytes").unwrap();
    symlink("file", machine.at("to-file")).unwrap();
    symlink("/nowhere/at/all", machine.at("dangling")).unwrap();
    symlink("loop-b", machine.at("loop-a")).unwrap();
    symlink("loop-a", machine.at("loop-b")).unwrap();
    symlink("/home", machine.at("to-dir")).unwrap();

    let to_file = machine.stat(b"/to-file").await.unwrap();
    assert_eq!(kind(&to_file), EntryType::Symlink);
    assert_eq!(target(&to_file), Some(EntryType::File));
    assert_eq!(to_file.size, 12);
    assert_eq!(to_file.symlink.as_deref(), Some(&b"file"[..]));

    let dangling = machine.stat(b"/dangling").await.unwrap();
    assert_eq!(kind(&dangling), EntryType::Symlink);
    assert_eq!(target(&dangling), None);
    assert_eq!(dangling.size, b"/nowhere/at/all".len() as u64);
    assert_eq!(dangling.symlink.as_deref(), Some(&b"/nowhere/at/all"[..]));

    let looping = machine.stat(b"/loop-a").await.unwrap();
    assert_eq!(kind(&looping), EntryType::Symlink);
    assert_eq!(target(&looping), None);

    let to_dir = machine.stat(b"/to-dir").await.unwrap();
    assert_eq!(target(&to_dir), Some(EntryType::Directory));

    let file = machine.stat(b"/file").await.unwrap();
    assert_eq!(
        (kind(&file), target(&file), file.symlink),
        (EntryType::File, Some(EntryType::File), None)
    );

    let status = refused(machine.stat(b"/loop-a/x").await, Code::InvalidArgument);
    assert_eq!(path_of::<proto::Loop>(&status, "Loop"), b"/loop-a/x");
    refused(machine.realpath(b"/loop-a").await, Code::InvalidArgument);
    refused(
        machine.read(b"/loop-a", None, None).await,
        Code::InvalidArgument,
    );
    let status = refused(machine.stat(b"/dangling/x").await, Code::NotFound);
    assert_eq!(
        path_of::<proto::NotFound>(&status, "NotFound"),
        b"/dangling/x"
    );
    let status = refused(machine.stat(b"/file/x").await, Code::FailedPrecondition);
    assert_eq!(
        path_of::<proto::NotDirectory>(&status, "NotDirectory"),
        b"/file/x"
    );
    let long = [b"/".as_slice(), &[b'n'; 300]].concat();
    let status = refused(machine.stat(&long).await, Code::InvalidArgument);
    assert!(failure_detail::<proto::TooLong>(&status, "virtax.files.TooLong").is_some());
}

#[tokio::test]
async fn paths_stay_inside_the_machines_root() {
    let machine = Machine::start().await;
    symlink("/../../../../../../etc", machine.at("escape")).unwrap();
    symlink("../../../../../../etc/passwd", machine.at("home/me/up")).unwrap();
    assert_eq!(
        machine.realpath(b"/escape/passwd").await.unwrap(),
        b"/etc/passwd"
    );
    assert_eq!(machine.realpath(b"/../../..").await.unwrap(), b"/");
    refused(machine.stat(b"/escape/passwd").await, Code::NotFound);
    refused(machine.read(b"up", None, None).await, Code::NotFound);
    machine.write(b"/escape/passwd", b"inside").await.unwrap();
    assert_eq!(fs::read(machine.at("etc/passwd")).unwrap(), b"inside");
}

#[tokio::test]
async fn a_write_goes_through_a_symlink_to_what_it_points_to() {
    let machine = Machine::start().await;
    fs::write(machine.at("real"), b"old").unwrap();
    symlink("real", machine.at("link")).unwrap();
    symlink("made/by/write", machine.at("dangling")).unwrap();

    let written = machine.write(b"/link", b"new contents").await.unwrap();
    assert_eq!(kind(&written), EntryType::Symlink);
    assert_eq!(target(&written), Some(EntryType::File));
    assert_eq!(written.size, 12);
    assert!(
        fs::symlink_metadata(machine.at("link"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read(machine.at("real")).unwrap(), b"new contents");

    machine
        .write(b"/dangling", b"now it leads somewhere")
        .await
        .unwrap();
    assert_eq!(
        fs::read(machine.at("made/by/write")).unwrap(),
        b"now it leads somewhere"
    );
}

#[tokio::test]
async fn a_write_keeps_an_existing_files_mode_unless_given_one() {
    let machine = Machine::start().await;
    fs::write(machine.at("kept"), b"x").unwrap();
    fs::set_permissions(machine.at("kept"), fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(machine.write(b"/kept", b"y").await.unwrap().mode, 0o600);
    let given = machine.write_with(b"/kept", Some(0o751), None, b"z").await;
    assert_eq!(given.unwrap().mode, 0o751);
    assert_eq!(
        fs::metadata(machine.at("kept")).unwrap().mode() & 0o7777,
        0o751
    );
    let new = machine.write_with(b"/new", Some(0o4711), None, b"z").await;
    assert_eq!(new.unwrap().mode, 0o4711);
}

#[tokio::test]
async fn a_write_refuses_what_is_not_a_regular_file() {
    let machine = Machine::start().await;
    fs::create_dir(machine.at("dir")).unwrap();
    nix::unistd::mkfifo(
        &machine.at("fifo"),
        nix::sys::stat::Mode::from_bits_truncate(0o644),
    )
    .unwrap();
    fs::write(machine.at("file"), b"x").unwrap();
    let status = refused(machine.write(b"/dir", b"x").await, Code::FailedPrecondition);
    assert_eq!(
        path_of::<proto::IsDirectory>(&status, "IsDirectory"),
        b"/dir"
    );
    refused(machine.write(b"/", b"x").await, Code::FailedPrecondition);
    let status = refused(
        machine.write(b"/fifo", b"x").await,
        Code::FailedPrecondition,
    );
    assert_eq!(
        path_of::<proto::NotRegular>(&status, "NotRegular"),
        b"/fifo"
    );
    let status = refused(
        machine.write(b"/file/below", b"x").await,
        Code::FailedPrecondition,
    );
    assert_eq!(
        path_of::<proto::NotDirectory>(&status, "NotDirectory"),
        b"/file/below"
    );

    let status = refused(
        machine.read(b"/dir", None, None).await,
        Code::FailedPrecondition,
    );
    assert_eq!(
        path_of::<proto::IsDirectory>(&status, "IsDirectory"),
        b"/dir"
    );
    let status = refused(
        machine.read(b"/fifo", None, None).await,
        Code::FailedPrecondition,
    );
    assert_eq!(
        path_of::<proto::NotRegular>(&status, "NotRegular"),
        b"/fifo"
    );
    let status = refused(machine.read(b"/missing", None, None).await, Code::NotFound);
    assert_eq!(path_of::<proto::NotFound>(&status, "NotFound"), b"/missing");
    assert_eq!(leftovers(&machine.root), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn a_write_of_the_wrong_size_leaves_the_file_as_it_was() {
    let machine = Machine::start().await;
    fs::write(machine.at("sized"), b"before").unwrap();
    for (said, sent) in [(10u64, &b"short"[..]), (3, b"too long")] {
        let status = refused(
            machine.write_with(b"/sized", None, Some(said), sent).await,
            Code::InvalidArgument,
        );
        let mismatch =
            failure_detail::<proto::SizeMismatch>(&status, "virtax.files.SizeMismatch").unwrap();
        assert_eq!(mismatch.said, said);
        assert_ne!(mismatch.arrived, said);
        assert_eq!(fs::read(machine.at("sized")).unwrap(), b"before");
    }
    machine
        .write_with(b"/sized", None, Some(5), b"after")
        .await
        .unwrap();
    assert_eq!(fs::read(machine.at("sized")).unwrap(), b"after");
    assert_eq!(leftovers(&machine.root), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn a_write_cut_short_leaves_the_file_as_it_was() {
    let machine = Machine::start().await;
    fs::write(machine.at("precious"), b"the old contents").unwrap();
    let (sending, sent) = mpsc::channel(4);
    let mut client = machine.client.clone();
    let call = tokio::spawn(async move { client.write(ReceiverStream::new(sent)).await });
    sending
        .send(WriteRequest {
            path: b"/precious".to_vec(),
            bytes: Some(Chunk {
                bytes: b"half of the new".to_vec(),
            }),
            ..WriteRequest::default()
        })
        .await
        .unwrap();
    let mut waited = 0;
    while leftovers(&machine.root).is_empty() {
        assert!(waited < 500, "the write never began");
        tokio::time::sleep(Duration::from_millis(10)).await;
        waited += 1;
    }
    assert_eq!(
        fs::read(machine.at("precious")).unwrap(),
        b"the old contents"
    );
    call.abort();
    let mut waited = 0;
    while !leftovers(&machine.root).is_empty() {
        assert!(waited < 500, "the cut write left its temporary file");
        tokio::time::sleep(Duration::from_millis(10)).await;
        waited += 1;
    }
    assert_eq!(
        fs::read(machine.at("precious")).unwrap(),
        b"the old contents"
    );
    drop(sending);
}

#[tokio::test]
async fn mkdir_makes_every_directory_on_the_way() {
    let machine = Machine::start().await;
    let made = machine.mkdir(b"/a/b/c", None).await.unwrap();
    assert_eq!(kind(&made), EntryType::Directory);
    assert_eq!((made.mode, made.path.as_slice()), (0o755, &b"/a/b/c"[..]));
    assert_eq!(
        fs::metadata(machine.at("a/b")).unwrap().mode() & 0o7777,
        0o755
    );
    assert_eq!(
        machine.mkdir(b"/a/b/c", Some(0o700)).await.unwrap().mode,
        0o755
    );
    assert_eq!(
        machine.mkdir(b"/a/x", Some(0o777)).await.unwrap().mode,
        0o777
    );
    assert_eq!(
        kind(&machine.mkdir(b"/", None).await.unwrap()),
        EntryType::Directory
    );
    fs::write(machine.at("a/file"), b"x").unwrap();
    let status = refused(
        machine.mkdir(b"/a/file", None).await,
        Code::FailedPrecondition,
    );
    assert_eq!(path_of::<proto::Exists>(&status, "Exists"), b"/a/file");
    let status = refused(
        machine.mkdir(b"/a/file/deeper", None).await,
        Code::FailedPrecondition,
    );
    assert_eq!(
        path_of::<proto::NotDirectory>(&status, "NotDirectory"),
        b"/a/file/deeper"
    );
    symlink("a/b", machine.at("to-b")).unwrap();
    let through = machine.mkdir(b"/to-b", None).await.unwrap();
    assert_eq!(target(&through), Some(EntryType::Directory));
    machine.mkdir(b"/to-b/through", None).await.unwrap();
    assert!(machine.at("a/b/through").is_dir());
}

#[tokio::test]
async fn remove_takes_files_and_symlinks_and_directories_only_when_recursive() {
    let machine = Machine::start().await;
    fs::write(machine.at("file"), b"x").unwrap();
    fs::create_dir_all(machine.at("tree/deep/deeper")).unwrap();
    fs::write(machine.at("tree/deep/deeper/leaf"), b"x").unwrap();
    fs::write(machine.at("tree/top"), b"x").unwrap();
    symlink("/file", machine.at("tree/link")).unwrap();
    symlink("tree", machine.at("to-tree")).unwrap();

    assert_eq!(
        machine.remove(b"/to-tree", None).await.unwrap(),
        b"/to-tree"
    );
    assert!(machine.at("tree/top").exists());
    let status = refused(
        machine.remove(b"/tree", None).await,
        Code::FailedPrecondition,
    );
    assert_eq!(
        path_of::<proto::IsDirectory>(&status, "IsDirectory"),
        b"/tree"
    );
    machine.remove(b"/tree", Some(true)).await.unwrap();
    assert!(!machine.at("tree").exists());
    assert!(machine.at("file").exists());
    machine.remove(b"/file", None).await.unwrap();
    assert!(!machine.at("file").exists());

    let status = refused(machine.remove(b"/file", None).await, Code::NotFound);
    assert_eq!(path_of::<proto::NotFound>(&status, "NotFound"), b"/file");
    for root in [&b"/"[..], b"//", b"/.", b"/home/.."] {
        let status = refused(
            machine.remove(root, Some(true)).await,
            Code::FailedPrecondition,
        );
        assert_eq!(path_of::<proto::Busy>(&status, "Busy"), root);
    }
    assert!(machine.at("home/me").is_dir());
}

#[tokio::test]
async fn rename_overwrites_unless_told_not_to() {
    let machine = Machine::start().await;
    fs::write(machine.at("one"), b"1").unwrap();
    fs::write(machine.at("two"), b"2").unwrap();
    let status = refused(
        machine.rename(b"/one", b"/two", Some(false)).await,
        Code::FailedPrecondition,
    );
    assert_eq!(path_of::<proto::Exists>(&status, "Exists"), b"/two");
    assert_eq!(fs::read(machine.at("two")).unwrap(), b"2");
    let moved = machine.rename(b"/one", b"/two", None).await.unwrap();
    assert_eq!((moved.path.as_slice(), moved.size), (&b"/two"[..], 1));
    assert!(!machine.at("one").exists());
    machine
        .rename(b"/two", b"three", Some(false))
        .await
        .unwrap();
    assert_eq!(fs::read(machine.at("home/me/three")).unwrap(), b"1");

    fs::create_dir_all(machine.at("full/inside")).unwrap();
    fs::create_dir(machine.at("empty")).unwrap();
    let status = refused(
        machine.rename(b"/empty", b"/full", None).await,
        Code::FailedPrecondition,
    );
    assert_eq!(path_of::<proto::NotEmpty>(&status, "NotEmpty"), b"/full");
    let status = refused(
        machine.rename(b"/missing", b"/elsewhere", None).await,
        Code::NotFound,
    );
    assert_eq!(path_of::<proto::NotFound>(&status, "NotFound"), b"/missing");
    symlink("full", machine.at("link")).unwrap();
    let moved = machine
        .rename(b"/link", b"/moved-link", None)
        .await
        .unwrap();
    assert_eq!(kind(&moved), EntryType::Symlink);
    assert!(machine.at("full/inside").is_dir());
}

#[tokio::test]
async fn realpath_follows_symlinks_and_keeps_missing_parts() {
    let machine = Machine::start().await;
    fs::create_dir_all(machine.at("a/b")).unwrap();
    symlink("a/b", machine.at("ab")).unwrap();
    symlink("../..", machine.at("a/b/up")).unwrap();
    symlink("/a", machine.at("a/b/abs")).unwrap();
    fs::write(machine.at("a/file"), b"x").unwrap();
    for (path, real) in [
        (&b"/ab"[..], &b"/a/b"[..]),
        (b"/ab/up", b"/"),
        (b"/ab/abs/b/./up/a", b"/a"),
        (b"/ab/missing/../x", b"/a/b/x"),
        (b"/ab/missing/more/./parts", b"/a/b/missing/more/parts"),
        (b"/ab/missing/../../b/abs", b"/a"),
        (b"/a/file/under", b"/a/file/under"),
        (b"/../..//a/./b/", b"/a/b"),
        (b"/", b"/"),
    ] {
        assert_eq!(
            machine.realpath(path).await.unwrap(),
            real,
            "{}",
            path.escape_ascii()
        );
    }
}

#[tokio::test]
async fn list_gives_every_entry_of_a_large_directory() {
    let machine = Machine::start().await;
    let many = machine.at("many");
    fs::create_dir(&many).unwrap();
    for n in 0..3000 {
        fs::write(many.join(format!("f{n}")), n.to_string()).unwrap();
    }
    fs::create_dir(many.join("sub")).unwrap();
    symlink("sub", many.join("link")).unwrap();
    let listed = machine.list(b"/many/").await.unwrap();
    assert_eq!(listed.len(), 3002);
    let mut names: Vec<_> = listed.iter().map(|entry| entry.name.clone()).collect();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), 3002);
    let f7 = listed.iter().find(|entry| entry.name == b"f7").unwrap();
    assert_eq!((f7.path.as_slice(), f7.size), (&b"/many/f7"[..], 1));
    let link = listed.iter().find(|entry| entry.name == b"link").unwrap();
    assert_eq!(
        (kind(link), target(link)),
        (EntryType::Symlink, Some(EntryType::Directory))
    );
    assert_eq!(machine.list(b"/many/sub").await.unwrap(), vec![]);
    let status = refused(machine.list(b"/many/f1").await, Code::FailedPrecondition);
    assert_eq!(
        path_of::<proto::NotDirectory>(&status, "NotDirectory"),
        b"/many/f1"
    );
    refused(machine.list(b"/nowhere").await, Code::NotFound);
}

#[tokio::test]
async fn the_machines_user_needs_permission() {
    if nix::unistd::geteuid().is_root() {
        return;
    }
    let machine = Machine::start().await;
    fs::create_dir(machine.at("locked")).unwrap();
    fs::write(machine.at("locked/file"), b"x").unwrap();
    fs::set_permissions(machine.at("locked"), fs::Permissions::from_mode(0o500)).unwrap();
    let status = refused(
        machine.write(b"/locked/new", b"x").await,
        Code::PermissionDenied,
    );
    assert_eq!(path_of::<proto::Denied>(&status, "Denied"), b"/locked/new");
    refused(
        machine.remove(b"/locked/file", None).await,
        Code::PermissionDenied,
    );
    fs::set_permissions(machine.at("locked"), fs::Permissions::from_mode(0o000)).unwrap();
    refused(machine.list(b"/locked").await, Code::PermissionDenied);
    refused(
        machine.realpath(b"/locked/file").await,
        Code::PermissionDenied,
    );
    fs::set_permissions(machine.at("locked"), fs::Permissions::from_mode(0o700)).unwrap();
}

#[tokio::test]
async fn operations_are_done_as_the_machines_user() {
    if !nix::unistd::geteuid().is_root() {
        return;
    }
    let nobody = User {
        uid: 65534,
        gid: 65534,
        groups: vec![65534],
        home: HOME.to_vec(),
    };
    let machine = Machine::as_user(nobody).await;
    fs::set_permissions(&machine.root, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(
        machine.root.parent().unwrap(),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::os::unix::fs::chown(machine.at("home/me"), Some(65534), Some(65534)).unwrap();
    let status = refused(
        machine.write(b"/owned-by-root", b"x").await,
        Code::PermissionDenied,
    );
    assert_eq!(
        path_of::<proto::Denied>(&status, "Denied"),
        b"/owned-by-root"
    );
    let written = machine.write(b"mine", b"x").await.unwrap();
    assert_eq!((written.uid, written.gid), (65534, 65534));
    fs::write(machine.at("home/me/roots"), b"x").unwrap();
    fs::set_permissions(
        machine.at("home/me/roots"),
        fs::Permissions::from_mode(0o666),
    )
    .unwrap();
    refused(machine.write(b"roots", b"y").await, Code::PermissionDenied);
    assert_eq!(fs::read(machine.at("home/me/roots")).unwrap(), b"x");
    fs::write(machine.at("secret"), b"x").unwrap();
    fs::set_permissions(machine.at("secret"), fs::Permissions::from_mode(0o600)).unwrap();
    refused(
        machine.read(b"/secret", None, None).await,
        Code::PermissionDenied,
    );
}

#[tokio::test]
async fn nothing_is_reached_before_the_machine_has_begun() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    let machine = Machine::serve(dir, root, Files::new(|| Err(not_begun()))).await;
    refused(machine.stat(b"/").await, Code::Unavailable);
    refused(machine.write(b"/x", b"x").await, Code::Unavailable);
    refused(machine.list(b"/").await, Code::Unavailable);
}

#[tokio::test]
async fn a_rewritten_file_keeps_its_owner() {
    if !nix::unistd::geteuid().is_root() {
        return;
    }
    let machine = Machine::start().await;
    fs::write(machine.at("theirs"), b"x").unwrap();
    std::os::unix::fs::chown(machine.at("theirs"), Some(65534), Some(65533)).unwrap();
    let written = machine.write(b"/theirs", b"rewritten").await.unwrap();
    assert_eq!((written.uid, written.gid), (65534, 65533));
    let made = machine.write(b"/mine", b"new").await.unwrap();
    assert_eq!((made.uid, made.gid), (0, 0));
}
