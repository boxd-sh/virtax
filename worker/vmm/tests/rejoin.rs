//! A block whose link to the storage server goes down is joined again before
//! its machine's processors next run, and goes on from where its requests
//! stood; one that cannot be had back is never left silent.

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tonic::transport::Server;
use tonic::{Request, Response, Status};
use virtax_machine::{
    Block, BlockName, Blocks, Boot, By, Bytes, Machine, MachineId, Most, VolumeName,
};
use virtax_storage::storage_server::{self, StorageServer};
use virtax_storage::{AttachAnswer, AttachRequest, DetachAnswer, DetachRequest};
use virtax_vmm::fitting::{self, Fittings};
use virtax_vmm::proto::saved;
use virtax_vmm::storage::Storage;
use virtax_vmm::vm::{Backing, Beginning, Ending, Setup, Vm, memory};

const BOOT: Duration = Duration::from_secs(60);
const UP: &str = "virtax-guest: up";
const VOLUME: &str = "virtax-try-rejoin";
const NEEDS_RESET: u32 = 0x40;
const WRITER: &str = "(i=0; while true; do dd if=/dev/urandom of=/w.$i bs=64k count=8 conv=fsync 2>/dev/null && sha256sum /w.$i >> /sums; i=$((i + 1)); done) &";

fn wanted(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
}

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn serve_volume(disk: &Path, socket: &Path) -> Daemon {
    let _ = std::fs::remove_file(socket);
    let child = Command::new("qemu-storage-daemon")
        .arg("--blockdev")
        .arg(format!("driver=file,node-name=disk,filename={}", disk.display()))
        .arg("--export")
        .arg(format!(
            "type=vhost-user-blk,id=export,node-name=disk,addr.type=unix,addr.path={},writable=on,num-queues=2",
            socket.display()
        ))
        .spawn()
        .expect("qemu-storage-daemon starts");
    let started = Instant::now();
    while !socket.exists() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "qemu-storage-daemon never listened"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    Daemon(child)
}

/// The storage server as the vmm sees it: it serves the volume again
/// whenever it is attached, and can be told to refuse it.
#[derive(Clone)]
struct StandIn {
    disk: PathBuf,
    socket: PathBuf,
    serving: Arc<Mutex<Option<Daemon>>>,
    refusing: Arc<AtomicBool>,
    attached: Arc<Mutex<usize>>,
}

impl StandIn {
    /// Lets the volume go, as the storage server does when its worker lets a
    /// moving machine's disks go: the link to the vmm is closed.
    fn let_go(&self) {
        drop(
            self.serving
                .lock()
                .expect("the lock is not poisoned")
                .take(),
        );
    }
}

#[tonic::async_trait]
impl storage_server::Storage for StandIn {
    async fn attach(
        &self,
        request: Request<AttachRequest>,
    ) -> Result<Response<AttachAnswer>, Status> {
        let volume = request.into_inner().volume;
        if volume != VOLUME {
            return Err(Status::not_found("no such volume"));
        }
        if self.refusing.load(Ordering::SeqCst) {
            return Err(Status::unavailable("the volume is held by another worker"));
        }
        let (disk, socket, serving) =
            (self.disk.clone(), self.socket.clone(), self.serving.clone());
        tokio::task::spawn_blocking(move || {
            let mut serving = serving.lock().expect("the lock is not poisoned");
            let alive = serving
                .as_mut()
                .is_some_and(|daemon| daemon.0.try_wait().ok().flatten().is_none());
            if !alive {
                *serving = Some(serve_volume(&disk, &socket));
            }
        })
        .await
        .expect("the try is set up");
        *self.attached.lock().expect("the lock is not poisoned") += 1;
        Ok(Response::new(AttachAnswer { attached: volume }))
    }

    async fn detach(
        &self,
        request: Request<DetachRequest>,
    ) -> Result<Response<DetachAnswer>, Status> {
        Ok(Response::new(DetachAnswer {
            detached: request.into_inner().volume,
        }))
    }
}

struct Console {
    seen: Arc<Mutex<String>>,
    cursor: usize,
}

impl Console {
    fn open() -> (Self, mpsc::UnboundedSender<Vec<u8>>) {
        let (out, mut written) = mpsc::unbounded_channel::<Vec<u8>>();
        let seen = Arc::new(Mutex::new(String::new()));
        let filling = seen.clone();
        tokio::spawn(async move {
            while let Some(bytes) = written.recv().await {
                let text = String::from_utf8_lossy(&bytes).into_owned();
                print!("{text}");
                filling
                    .lock()
                    .expect("the lock is not poisoned")
                    .push_str(&text);
            }
        });
        (Self { seen, cursor: 0 }, out)
    }

    fn find(&mut self, wanted: &str) -> Option<String> {
        let seen = self.seen.lock().expect("the lock is not poisoned");
        let at = seen[self.cursor..].find(wanted)?;
        let end = self.cursor + at + seen[self.cursor + at..].find('\n')?;
        let line = seen[self.cursor + at..end].trim_end().to_owned();
        self.cursor = end;
        Some(line)
    }

    async fn wait(&mut self, wanted: &str) -> String {
        let started = Instant::now();
        loop {
            if let Some(line) = self.find(wanted) {
                return line;
            }
            assert!(
                started.elapsed() < BOOT,
                "the machine never wrote {wanted:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn run(&mut self, vm: &Vm, command: &str, mark: &str) -> String {
        type_line(
            vm,
            &format!("echo virtax-try: {mark}-$((40 + 2)) $({command})"),
        )
        .await;
        self.wait(&format!("virtax-try: {mark}-42")).await
    }
}

async fn type_line(vm: &Vm, line: &str) {
    let line = format!("{line}\n");
    let mut rest = line.as_bytes();
    while !rest.is_empty() {
        rest = &rest[vm.type_in(rest)..];
        if !rest.is_empty() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
}

fn number(line: &str) -> u64 {
    line.split_whitespace()
        .nth(2)
        .and_then(|count| count.parse().ok())
        .unwrap_or_else(|| panic!("no number in {line:?}"))
}

/// A machine whose root disk is the stand-in's volume, and what it needs.
struct Try {
    _directory: tempfile::TempDir,
    machine: Machine,
    fittings: Fittings,
    backing: Backing,
    storage: Storage,
    stand_in: StandIn,
    stop: CancellationToken,
}

impl Try {
    async fn new() -> Self {
        let directory = tempfile::tempdir().expect("the try is set up");
        let disk = directory.path().join("root.ext4");
        std::fs::copy(wanted("VIRTAX_TRY_ROOT"), &disk).expect("the try is set up");
        let blocks = directory.path().join("blocks.sock");
        let vhost = directory.path().join("vhost");
        std::fs::create_dir(&vhost).expect("the try is set up");
        let stand_in = StandIn {
            socket: virtax_vmm::storage::socket(&vhost, &VolumeName::from(VOLUME)),
            disk,
            serving: Arc::default(),
            refusing: Arc::default(),
            attached: Arc::default(),
        };
        let stop = CancellationToken::new();
        {
            let (blocks, stop) = (blocks.clone(), stop.clone());
            let router = Server::builder().add_service(StorageServer::new(stand_in.clone()));
            tokio::spawn(async move { virtax_program::serve_unix(router, &blocks, stop).await });
        }
        while !blocks.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let storage = Storage::new(&blocks, tokio::runtime::Handle::current());
        let size = 512 << 20;
        let root = BlockName::from("root");
        let machine = Machine {
            id: MachineId::from("virtax-try-rejoin"),
            cpus: 2,
            memory: Bytes(size),
            most: Most {
                cpus: 2,
                memory: Bytes(size),
            },
            blocks: Blocks {
                first: Block {
                    name: root.clone(),
                    volume: VolumeName::from(VOLUME),
                },
                rest: Vec::new(),
            },
            boot: Boot {
                by: By::Kernel,
                block: root,
            },
            nets: Vec::new(),
        };
        let fittings = Fittings {
            seen: None,
            boot: fitting::Boot::Kernel {
                kernel: wanted("VIRTAX_TRY_KERNEL").into(),
                command_line: "console=ttyS0 root=/dev/vda rw init=/init panic=-1".into(),
                initramfs: None,
            },
            taps: Default::default(),
            memory: None,
            files: Default::default(),
            state: None,
            assets: None,
        };
        Self {
            _directory: directory,
            machine,
            fittings,
            backing: Backing::File(Arc::new(memory::plain(size).expect("the try is set up"))),
            storage,
            stand_in,
            stop,
        }
    }

    async fn start(&self, state: Option<saved::State>) -> anyhow::Result<(Vm, Console)> {
        let (console, out) = Console::open();
        let (machine, fittings, backing, storage) = (
            self.machine.clone(),
            self.fittings.clone(),
            self.backing.clone(),
            self.storage.clone(),
        );
        let vm = tokio::task::spawn_blocking(move || {
            let (endings, _ended) = mpsc::unbounded_channel::<Ending>();
            let setup = Setup {
                machine: &machine,
                fittings: &fittings,
                memory: &backing,
                storage: &storage,
                assets: None,
                out,
                endings,
            };
            match &state {
                Some(state) => Vm::start(setup, Beginning::Carry(state)),
                None => Vm::start(setup, Beginning::Boot),
            }
        })
        .await
        .expect("the try is set up")?;
        Ok((vm, console))
    }

    async fn booted_and_writing(&self) -> (Vm, Console) {
        let (vm, mut console) = self.start(None).await.expect("the machine boots");
        console.wait(UP).await;
        type_line(&vm, WRITER).await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        (vm, console)
    }
}

/// How many files the writer has written so far.
async fn written(vm: &Vm, console: &mut Console, mark: &str) -> u64 {
    number(&console.run(vm, "wc -l < /sums", mark).await)
}

/// Stops the writer, drops every cache, and says how many of the files it
/// wrote read back as written, and how many do not.
async fn read_back(vm: &Vm, console: &mut Console) -> (u64, u64) {
    console
        .run(
            vm,
            "kill %1; wait; sync; echo 3 > /proc/sys/vm/drop_caches; echo",
            "stopped",
        )
        .await;
    let good = number(
        &console
            .run(
                vm,
                "sha256sum -c /sums 2>/dev/null | grep -c ': OK$'",
                "good",
            )
            .await,
    );
    let bad = number(
        &console
            .run(
                vm,
                "sha256sum -c /sums 2>/dev/null | grep -vc ': OK$'",
                "bad",
            )
            .await,
    );
    let errors = number(
        &console
            .run(
                vm,
                "dmesg | grep -ciE 'i/o error|ext4-fs error|blk_update'",
                "errors",
            )
            .await,
    );
    assert_eq!(errors, 0, "the machine saw errors on its disk");
    (good, bad)
}

/// Goes on writing for a while and checks that the writes went on and that
/// every file reads back.
async fn goes_on(vm: &Vm, console: &mut Console, before: u64) {
    tokio::time::sleep(Duration::from_secs(2)).await;
    let after = written(vm, console, "after").await;
    println!("\nvirtax-try: {before} files written before, {after} after");
    assert!(
        after > before,
        "the writes did not go on: {before} then {after}"
    );
    let (good, bad) = read_back(vm, console).await;
    println!("virtax-try: {good} files read back as written, {bad} not");
    assert_eq!(bad, 0, "some files do not read back as written");
    assert!(good >= after, "{good} files read back of {after}");
}

async fn drop_vm(vm: Vm) {
    tokio::task::spawn_blocking(move || drop(vm))
        .await
        .expect("the try is set up");
}

fn saved(vm: &Vm) -> saved::State {
    virtax_vmm::saved::decode(&virtax_vmm::saved::encode(
        &vm.save().expect("the machine is saved"),
    ))
    .expect("the try is set up")
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "boots a machine from a vhost-user-blk disk: needs root, KVM, qemu-storage-daemon and VIRTAX_TRY_KERNEL and VIRTAX_TRY_ROOT"]
async fn a_block_let_go_while_its_machine_is_paused_is_joined_again_on_resume() {
    virtax_program::logs();
    let machine = Try::new().await;
    let (vm, mut console) = machine.booted_and_writing().await;
    let before = written(&vm, &mut console, "before").await;
    vm.pause();
    machine.stand_in.let_go();
    tokio::time::sleep(Duration::from_millis(500)).await;
    vm.resume()
        .expect("the block is joined again and the machine resumes");
    assert!(vm.lost().is_empty());
    goes_on(&vm, &mut console, before).await;
    drop_vm(vm).await;
    machine.stop.cancel();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "boots a machine from a vhost-user-blk disk: needs root, KVM, qemu-storage-daemon and VIRTAX_TRY_KERNEL and VIRTAX_TRY_ROOT"]
async fn a_block_let_go_before_its_machine_is_saved_goes_on_where_it_is_carried_on() {
    virtax_program::logs();
    let machine = Try::new().await;
    let (vm, mut console) = machine.booted_and_writing().await;
    let before = written(&vm, &mut console, "before").await;
    vm.pause();
    machine.stand_in.let_go();
    let state = saved(&vm);
    drop_vm(vm).await;
    let (vm, mut console) = machine
        .start(Some(state))
        .await
        .expect("the machine carries on");
    goes_on(&vm, &mut console, before).await;
    drop_vm(vm).await;
    machine.stop.cancel();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "boots a machine from a vhost-user-blk disk: needs root, KVM, qemu-storage-daemon and VIRTAX_TRY_KERNEL and VIRTAX_TRY_ROOT"]
async fn a_state_saved_with_its_block_needing_a_reset_goes_on_where_the_requests_stood() {
    virtax_program::logs();
    let machine = Try::new().await;
    let (vm, mut console) = machine.booted_and_writing().await;
    let before = written(&vm, &mut console, "before").await;
    vm.pause();
    let mut state = saved(&vm);
    drop_vm(vm).await;
    machine.stand_in.let_go();
    let block = state
        .devices
        .iter_mut()
        .find(|device| device.kind() == saved::Kind::Block)
        .expect("the state has the block");
    let transport = block.transport.as_mut().expect("the block has a transport");
    transport.status |= NEEDS_RESET;
    for queue in &mut transport.queues {
        queue.position = None;
    }
    println!(
        "\nvirtax-try: the state says the block needs a reset and holds no positions, as earlier builds saved it"
    );
    let (vm, mut console) = machine
        .start(Some(state))
        .await
        .expect("the machine carries on");
    goes_on(&vm, &mut console, before).await;
    drop_vm(vm).await;
    machine.stop.cancel();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "boots a machine from a vhost-user-blk disk: needs root, KVM, qemu-storage-daemon and VIRTAX_TRY_KERNEL and VIRTAX_TRY_ROOT"]
async fn a_block_whose_link_breaks_while_its_machine_runs_is_joined_again() {
    virtax_program::logs();
    let machine = Try::new().await;
    let (vm, mut console) = machine.booted_and_writing().await;
    let attached = *machine
        .stand_in
        .attached
        .lock()
        .expect("the lock is not poisoned");
    machine.stand_in.let_go();
    tokio::time::timeout(Duration::from_secs(10), async {
        while *machine
            .stand_in
            .attached
            .lock()
            .expect("the lock is not poisoned")
            == attached
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the vmm asks for the block again");
    let before = written(&vm, &mut console, "before").await;
    assert!(vm.lost().is_empty());
    goes_on(&vm, &mut console, before).await;
    drop_vm(vm).await;
    machine.stop.cancel();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "boots a machine from a vhost-user-blk disk: needs root, KVM, qemu-storage-daemon and VIRTAX_TRY_KERNEL and VIRTAX_TRY_ROOT"]
async fn a_block_that_cannot_be_had_back_is_named_and_its_machine_does_not_run_on() {
    virtax_program::logs();
    let machine = Try::new().await;
    let (vm, mut console) = machine.booted_and_writing().await;
    let before = written(&vm, &mut console, "before").await;
    vm.pause();
    machine.stand_in.refusing.store(true, Ordering::SeqCst);
    machine.stand_in.let_go();
    let lost = vm
        .resume()
        .expect_err("a block that cannot be had back stops the resume");
    assert_eq!(lost, ["root"]);
    assert_eq!(vm.lost(), ["root"]);
    println!("\nvirtax-try: the resume is refused for the lost block {lost:?}");
    machine.stand_in.refusing.store(false, Ordering::SeqCst);
    vm.resume()
        .expect("the block is had back and the machine resumes");
    assert!(vm.lost().is_empty());
    goes_on(&vm, &mut console, before).await;
    drop_vm(vm).await;
    machine.stop.cancel();
}
