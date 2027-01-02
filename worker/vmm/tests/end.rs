//! A machine that ends itself reaches stopped, and its vmm goes on answering,
//! even while it is looked at in the instant its disks are let go; a stop in
//! that instant says stopped only once the disks are let go. A machine that
//! restarts itself again and again has its vmm write of it within the rule
//! for restarts.

use std::fs::File;
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;
use tonic::transport::Server;
use tonic::{Request, Response, Status};
use virtax_machine::{VolumeName, proto as machine};
use virtax_program::testing::{Running, unix};
use virtax_storage::storage_server::{self, StorageServer};
use virtax_storage::vhost;
use virtax_storage::{AttachAnswer, AttachRequest, DetachAnswer, DetachRequest};
use virtax_vmm::vmm_client::VmmClient;
use virtax_vmm::*;

const BOOT: Duration = Duration::from_secs(60);
const UP: &str = "virtax-guest: up";
const VOLUME: &str = "virtax-try-end";
/// How long the stand-in storage server takes to answer a detach: the
/// instant the vmm lets the disks go, made long so that looks land in it.
const DETACHING: Duration = Duration::from_millis(500);

fn wanted(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
}

struct FileBlock {
    file: Arc<File>,
    size: u64,
}

impl vhost::Block for FileBlock {
    type Error = std::io::Error;

    fn size(&self) -> u64 {
        self.size
    }

    fn read(&self, at: u64, into: &mut [u8]) -> std::io::Result<()> {
        self.file.read_exact_at(into, at)
    }

    fn write(&self, at: u64, data: &[u8]) -> std::io::Result<()> {
        self.file.write_all_at(data, at)
    }

    fn write_zeroes(&self, at: u64, len: u64) -> std::io::Result<()> {
        let zeroes = vec![0u8; usize::try_from(len).map_err(std::io::Error::other)?];
        self.file.write_all_at(&zeroes, at)
    }

    fn discard(&self, _at: u64, _len: u64) -> std::io::Result<()> {
        Ok(())
    }

    fn flush(&self) -> std::io::Result<()> {
        self.file.sync_data()
    }
}

struct Plenty;

impl vhost::Room for Plenty {
    fn free(&self) -> std::io::Result<vhost::Free> {
        Ok(vhost::Free {
            free: 1 << 40,
            total: 1 << 40,
        })
    }
}

/// The storage server as the vmm sees it: it serves the volume from a file
/// once attached, and answers a detach only after `delay` ([`DETACHING`]
/// where an end is looked at in that instant).
#[derive(Clone)]
struct StandIn {
    disk: Arc<File>,
    socket: std::path::PathBuf,
    watcher: Arc<vhost::Watcher>,
    serving: Arc<Mutex<bool>>,
    detaching: Arc<tokio::sync::Notify>,
    detached: Arc<Mutex<Option<Instant>>>,
    never: bool,
    delay: Duration,
    /// The link it serves now, kept to hang it up.
    link: Arc<Mutex<Option<std::os::unix::net::UnixStream>>>,
}

impl StandIn {
    /// Hangs up the link it serves, as a storage server that is started
    /// again does: the vmm joins the block again on its next run.
    fn hang_up(&self) {
        let link = self.link.lock().expect("not poisoned").take();
        if let Some(link) = link {
            let _ = link.shutdown(std::net::Shutdown::Both);
        }
    }

    fn listen(&self) {
        let _ = std::fs::remove_file(&self.socket);
        let listener = UnixListener::bind(&self.socket).expect("the stand-in listens");
        let block = Arc::new(FileBlock {
            size: self.disk.metadata().expect("the disk is there").len(),
            file: self.disk.clone(),
        });
        let watcher = self.watcher.clone();
        let link = self.link.clone();
        std::thread::spawn(move || {
            while let Ok((stream, _)) = listener.accept() {
                *link.lock().expect("not poisoned") = stream.try_clone().ok();
                let mapped = Arc::new(vhost::Mapped::default());
                let around = vhost::Around {
                    channel: &vhost::Channel::default(),
                    watcher: &watcher,
                    volume: VOLUME,
                    mapped: &mapped,
                };
                let _ = vhost::serve(stream, block.clone(), [7; vhost::ID_BYTES], 2, around);
                // The session is over: the link is closed here too, as the
                // vmm waits to see before it boots again.
                link.lock().expect("not poisoned").take();
            }
        });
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
        let stand_in = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut serving = stand_in.serving.lock().expect("the lock is not poisoned");
            if !*serving {
                stand_in.listen();
                *serving = true;
            }
        })
        .await
        .expect("the try is set up");
        Ok(Response::new(AttachAnswer {
            attached: volume,
            ..Default::default()
        }))
    }

    async fn detach(
        &self,
        request: Request<DetachRequest>,
    ) -> Result<Response<DetachAnswer>, Status> {
        self.detaching.notify_one();
        if self.never {
            std::future::pending::<()>().await;
        }
        tokio::time::sleep(self.delay).await;
        *self.detached.lock().expect("not poisoned") = Some(Instant::now());
        Ok(Response::new(DetachAnswer {
            detached: request.into_inner().volume,
            ..Default::default()
        }))
    }
}

async fn console_of(
    vmm: &mut VmmClient<tonic::transport::Channel>,
) -> (Arc<Mutex<String>>, mpsc::Sender<ConsoleRequest>) {
    let (typing, typed) = mpsc::channel(16);
    let mut written = vmm
        .console(ReceiverStream::new(typed))
        .await
        .expect("the vmm opens its console")
        .into_inner();
    let seen = Arc::new(Mutex::new(String::new()));
    let filling = seen.clone();
    tokio::spawn(async move {
        while let Ok(Some(characters)) = written.message().await {
            let text = String::from_utf8_lossy(&characters.bytes).into_owned();
            print!("{text}");
            filling.lock().expect("not poisoned").push_str(&text);
        }
    });
    (seen, typing)
}

fn phase_of(answer: &HoldingAnswer) -> Option<machine::Phase> {
    match &answer.holding {
        Some(holding_answer::Holding::Busy(busy)) => Some(busy.phase()),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "boots a machine from a vhost-user-blk disk: needs KVM and VIRTAX_TRY_KERNEL and VIRTAX_TRY_ROOT"]
async fn a_machine_that_powers_itself_off_while_its_vmm_is_looked_at_reaches_stopped() {
    powers_off(false).await;
}

/// The storage server takes the detach and never answers: the vmm waits for
/// it no longer than its bound, and the machine, and a stop that waited for
/// it, reach stopped all the same.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "boots a machine from a vhost-user-blk disk: needs KVM and VIRTAX_TRY_KERNEL and VIRTAX_TRY_ROOT"]
async fn a_machine_whose_storage_server_never_answers_the_detach_reaches_stopped_within_the_bound()
{
    powers_off(true).await;
}

async fn powers_off(never: bool) {
    let program =
        std::env::var("VIRTAX_TRY_VMM").unwrap_or_else(|_| env!("CARGO_BIN_EXE_virtax-vmm").into());
    let directory = tempfile::tempdir().expect("a directory for the try");
    let disk = directory.path().join("root.ext4");
    std::fs::copy(wanted("VIRTAX_TRY_ROOT"), &disk).expect("the try is set up");
    let blocks = directory.path().join("blocks.sock");
    let vhost_dir = directory.path().join("vhost");
    std::fs::create_dir(&vhost_dir).expect("the try is set up");
    let stand_in = StandIn {
        socket: virtax_vmm::storage::socket(&vhost_dir, &VolumeName::from(VOLUME)),
        disk: Arc::new(
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&disk)
                .expect("the try is set up"),
        ),
        watcher: vhost::Watcher::start(Arc::new(Plenty), vhost::BUDGET).expect("the try is set up"),
        serving: Arc::default(),
        detaching: Arc::default(),
        detached: Arc::default(),
        never,
        delay: DETACHING,
        link: Arc::default(),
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
    let orders = directory.path().join("vmm.sock");
    let cache = directory.path().join("assets");
    let mut running = Running::start(
        &program,
        &[
            "--orders",
            orders.to_str().expect("the orders socket has a name"),
            "--storage",
            blocks.to_str().expect("the storage socket has a name"),
            "--assets",
            cache.to_str().expect("the assets cache has a name"),
        ],
    );
    let channel = unix(&mut running, &orders).await;
    let mut vmm = VmmClient::new(channel.clone());
    let (seen, typing) = console_of(&mut vmm).await;
    let memory = 512 << 20;
    vmm.take(TakeRequest {
        machine: Some(machine::Machine {
            id: "virtax-try-end".into(),
            cpus: 2,
            memory,
            most: Some(machine::Most { cpus: 2, memory }),
            blocks: vec![machine::Block {
                name: "root".into(),
                volume: VOLUME.into(),
            }],
            boot: Some(machine::Boot {
                by: machine::boot::By::Kernel.into(),
                block: "root".into(),
            }),
            nets: Vec::new(),
        }),
        fittings: Some(Fittings {
            interrupt_controller: virtax_vmm::proto::saved::InterruptController::GicV3.into(),
            seen: None,
            boot: Some(fittings::Boot::Kernel(KernelBoot {
                kernel: wanted("VIRTAX_TRY_KERNEL"),
                command_line: "console=ttyS0 root=/dev/vda rw init=/init panic=-1".into(),
                initramfs: None,
            })),
            taps: Vec::new(),
            memory: None,
            assets: None,
            files: Vec::new(),
            state: None,
        }),
    })
    .await
    .expect("the vmm takes the machine");
    vmm.start(StartRequest::default())
        .await
        .expect("the machine starts");
    let booted = Instant::now();
    while !seen.lock().expect("not poisoned").contains(UP) {
        assert!(booted.elapsed() < BOOT, "the machine never came up");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let looking = CancellationToken::new();
    let longest = Arc::new(Mutex::new(Duration::ZERO));
    let mut lookers = Vec::new();
    for _ in 0..8 {
        let (mut vmm, looking, longest) = (
            VmmClient::new(channel.clone()),
            looking.clone(),
            longest.clone(),
        );
        lookers.push(tokio::spawn(async move {
            while !looking.is_cancelled() {
                let asked = Instant::now();
                let answered = tokio::time::timeout(
                    Duration::from_secs(5),
                    vmm.holding(HoldingRequest::default()),
                )
                .await;
                let took = asked.elapsed();
                let mut most = longest.lock().expect("not poisoned");
                *most = (*most).max(took);
                drop(most);
                if answered.is_err() {
                    return;
                }
            }
        }));
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    typing
        .send(ConsoleRequest {
            typed: Some(Characters {
                bytes: b"poweroff -f\n".to_vec(),
            }),
        })
        .await
        .expect("the console takes what is typed");
    let let_go = tokio::time::timeout(Duration::from_secs(20), stand_in.detaching.notified())
        .await
        .is_ok();
    let asked_stop = Instant::now();
    let stop_answered = {
        let mut vmm = VmmClient::new(channel.clone());
        let answered = tokio::time::timeout(
            virtax_vmm::storage::DETACH_BOUND + Duration::from_secs(10),
            vmm.stop(StopRequest { grace: None }),
        )
        .await
        .ok();
        println!("\nvirtax-try: the stop in the instant the disk is let go answered {answered:?}");
        Instant::now()
    };
    let detached = *stand_in.detached.lock().expect("not poisoned");
    let stop_waited = match never {
        false => detached.is_some_and(|detached| stop_answered >= detached),
        true => stop_answered.duration_since(asked_stop) >= virtax_vmm::storage::DETACH_BOUND / 2,
    };
    let asked = Instant::now();
    let mut stopped = false;
    while asked.elapsed() < Duration::from_secs(20) {
        if let Ok(Ok(answer)) = tokio::time::timeout(
            Duration::from_secs(5),
            vmm.holding(HoldingRequest::default()),
        )
        .await
            && phase_of(answer.get_ref()) == Some(machine::Phase::Stopped)
        {
            stopped = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    looking.cancel();
    stop.cancel();
    for looker in lookers {
        let _ = looker.await;
    }
    let longest = *longest.lock().expect("not poisoned");
    println!(
        "\nvirtax-try: the machine powered itself off; stopped after {:?}, the longest look took {longest:?}",
        asked.elapsed()
    );
    assert!(
        let_go,
        "the vmm did not let the machine's disk go within 20 s of its powering itself off"
    );
    assert!(
        stop_waited,
        "a stop said the machine is stopped while its disk was still being let go"
    );
    assert!(
        stopped,
        "the machine is not stopped 20 s after it powered itself off: its vmm does not answer"
    );
    assert!(
        longest < DETACHING + Duration::from_secs(2),
        "a look at the vmm waited {longest:?} while its machine ended"
    );
    if never {
        assert!(
            asked_stop.elapsed() < virtax_vmm::storage::DETACH_BOUND + Duration::from_secs(10),
            "the machine took {:?} to stop with its detach never answered",
            asked_stop.elapsed()
        );
    }
}

/// The lines the vmm wrote at info and above into `log` so far, without the
/// colours a terminal would show.
fn written_at_info(log: &std::path::Path) -> Vec<String> {
    let written = std::fs::read(log).unwrap_or_default();
    String::from_utf8_lossy(&written)
        .lines()
        .map(|line| {
            let mut plain = String::new();
            let mut escaped = false;
            for character in line.chars() {
                match (escaped, character) {
                    (false, '\u{1b}') => escaped = true,
                    (true, 'm') => escaped = false,
                    (true, _) => {}
                    (false, character) => plain.push(character),
                }
            }
            plain
        })
        .filter(|line| {
            [" INFO ", " WARN ", " ERROR "]
                .iter()
                .any(|level| line.contains(level))
        })
        .collect()
}

/// The number said after "restarted itself " in `line`, if any.
fn restarted(line: &str) -> Option<u64> {
    let (_, after) = line.split_once("restarted itself ")?;
    after.split_whitespace().next()?.parse().ok()
}

/// A vmm of its own restarting a machine of alpine from a disk served by a
/// stand-in storage server (and with a tap where VIRTAX_TRY_TAP names one),
/// its log at info and above kept, started and up once; `extra` is given the
/// vmm's environment beside.
struct Restarting {
    network: Option<(String, String)>,
    _directory: tempfile::TempDir,
    stand_in: StandIn,
    stop: CancellationToken,
    log: std::path::PathBuf,
    running: Running,
    vmm: VmmClient<tonic::transport::Channel>,
    seen: Arc<Mutex<String>>,
    typing: mpsc::Sender<ConsoleRequest>,
}

async fn restarting(extra: &[(&str, &str)]) -> Restarting {
    let network = std::env::var("VIRTAX_TRY_TAP")
        .ok()
        .map(|tap| (tap, wanted("VIRTAX_TRY_ADDRESS")));
    let program =
        std::env::var("VIRTAX_TRY_VMM").unwrap_or_else(|_| env!("CARGO_BIN_EXE_virtax-vmm").into());
    let directory = tempfile::tempdir().expect("a directory for the try");
    let disk = directory.path().join("root.ext4");
    std::fs::copy(wanted("VIRTAX_TRY_ROOT"), &disk).expect("the try is set up");
    let blocks = directory.path().join("blocks.sock");
    let vhost_dir = directory.path().join("vhost");
    std::fs::create_dir(&vhost_dir).expect("the try is set up");
    let stand_in = StandIn {
        socket: virtax_vmm::storage::socket(&vhost_dir, &VolumeName::from(VOLUME)),
        disk: Arc::new(
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&disk)
                .expect("the try is set up"),
        ),
        watcher: vhost::Watcher::start(Arc::new(Plenty), vhost::BUDGET).expect("the try is set up"),
        serving: Arc::default(),
        detaching: Arc::default(),
        detached: Arc::default(),
        never: false,
        delay: Duration::ZERO,
        link: Arc::default(),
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
    let orders = directory.path().join("vmm.sock");
    let cache = directory.path().join("assets");
    let log = directory.path().join("vmm.log");
    let log_name = log.to_str().expect("the log has a name").to_owned();
    let mut running = Running::start_with(
        "/bin/sh",
        &[
            "-c",
            "exec \"$0\" \"$@\" 2>\"$VIRTAX_TRY_WRITTEN\"",
            &program,
            "--orders",
            orders.to_str().expect("the orders socket has a name"),
            "--storage",
            blocks.to_str().expect("the storage socket has a name"),
            "--assets",
            cache.to_str().expect("the assets cache has a name"),
        ],
        &[
            &[("VIRTAX_TRY_WRITTEN", log_name.as_str()), ("NO_COLOR", "1")][..],
            extra,
        ]
        .concat(),
    );
    let channel = unix(&mut running, &orders).await;
    let mut vmm = VmmClient::new(channel.clone());
    let (seen, typing) = console_of(&mut vmm).await;
    let memory = 512 << 20;
    vmm.take(TakeRequest {
        machine: Some(machine::Machine {
            id: "virtax-try-restarts".into(),
            cpus: 1,
            memory,
            most: Some(machine::Most { cpus: 1, memory }),
            blocks: vec![machine::Block {
                name: "root".into(),
                volume: VOLUME.into(),
            }],
            boot: Some(machine::Boot {
                by: machine::boot::By::Kernel.into(),
                block: "root".into(),
            }),
            nets: network
                .iter()
                .map(|(_, address)| machine::Net {
                    name: "eth0".into(),
                    address: address.clone(),
                })
                .collect(),
        }),
        fittings: Some(Fittings {
            interrupt_controller: virtax_vmm::proto::saved::InterruptController::GicV3.into(),
            seen: None,
            boot: Some(fittings::Boot::Kernel(KernelBoot {
                kernel: wanted("VIRTAX_TRY_KERNEL"),
                command_line: "console=ttyS0 root=/dev/vda rw init=/init panic=-1".into(),
                initramfs: None,
            })),
            taps: network
                .iter()
                .map(|(tap, _)| Tap {
                    net: "eth0".into(),
                    tap: tap.clone(),
                    largest: None,
                })
                .collect(),
            memory: None,
            assets: None,
            files: Vec::new(),
            state: None,
        }),
    })
    .await
    .expect("the vmm takes the machine");
    vmm.start(StartRequest::default())
        .await
        .expect("the machine starts");
    let restarting = Restarting {
        network,
        _directory: directory,
        stand_in,
        stop,
        log,
        running,
        vmm,
        seen,
        typing,
    };
    restarting.up(1).await;
    restarting
}

impl Restarting {
    /// Waits until the machine came up `boots` times.
    async fn up(&self, boots: usize) {
        let booted = Instant::now();
        while self.seen.lock().expect("not poisoned").matches(UP).count() < boots {
            assert!(booted.elapsed() < BOOT, "the machine never came up");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn typed(&self, line: &[u8]) {
        self.typing
            .send(ConsoleRequest {
                typed: Some(Characters {
                    bytes: line.to_vec(),
                }),
            })
            .await
            .expect("the console takes what is typed");
    }
}

/// A machine whose disk is served over vhost-user (and with a tap where
/// VIRTAX_TRY_TAP names one) restarts itself thirty times in a row: of the
/// first ten the vmm writes at info each restart, its boot and what its tap
/// left, and of the twenty after them, within the same minute,
/// only how many there were (once a minute, and the rest at the machine's
/// end), so that every restart is counted and none written one by one.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "boots a machine from a vhost-user-blk disk: needs KVM and VIRTAX_TRY_KERNEL and VIRTAX_TRY_ROOT"]
async fn a_machine_that_restarts_itself_thirty_times_has_the_twenty_after_the_tenth_counted_not_written()
 {
    let each = virtax_program::restarts::EACH as usize;
    let restarts = 3 * each;
    let Restarting {
        network,
        _directory,
        stand_in,
        stop,
        log,
        running,
        mut vmm,
        seen,
        typing,
    } = restarting(&[]).await;
    let up = |boots: usize| {
        let seen = seen.clone();
        async move {
            let booted = Instant::now();
            while seen.lock().expect("not poisoned").matches(UP).count() < boots {
                assert!(booted.elapsed() < BOOT, "the machine never came up");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    };
    let began = Instant::now();
    let mut after = vec![written_at_info(&log).len()];
    for restart in 1..=restarts {
        typing
            .send(ConsoleRequest {
                typed: Some(Characters {
                    bytes: b"reboot -f\n".to_vec(),
                }),
            })
            .await
            .expect("the console takes what is typed");
        up(restart + 1).await;
        after.push(written_at_info(&log).len());
    }
    let took = began.elapsed();
    // Within the same minute, the storage server goes away while the machine
    // is paused: its block is joined again at the resume.
    vmm.pause(PauseRequest::default())
        .await
        .expect("the machine pauses");
    stand_in.hang_up();
    tokio::time::sleep(Duration::from_millis(500)).await;
    vmm.resume(ResumeRequest::default())
        .await
        .expect("the block is joined again and the machine resumes");
    let rejoined = written_at_info(&log).len();
    typing
        .send(ConsoleRequest {
            typed: Some(Characters {
                bytes: b"poweroff -f\n".to_vec(),
            }),
        })
        .await
        .expect("the console takes what is typed");
    let asked = Instant::now();
    loop {
        let answer = vmm
            .holding(HoldingRequest::default())
            .await
            .expect("the vmm answers");
        if phase_of(answer.get_ref()) == Some(machine::Phase::Stopped) {
            break;
        }
        assert!(asked.elapsed() < BOOT, "the machine never stopped");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    drop(typing);
    drop(vmm);
    stop.cancel();
    assert!(running.stop().await.success());
    let lines = written_at_info(&log);
    let of = |restart: usize| &lines[after[restart - 1]..after[restart]];
    println!(
        "\nvirtax-try: {restarts} restarts in {took:?}; lines at info by restart: {:?}",
        (1..=restarts)
            .map(|restart| of(restart).len())
            .collect::<Vec<_>>()
    );
    for restart in 1..=each {
        let said = of(restart);
        assert!(
            said.iter()
                .any(|line| line.contains("the machine restarts itself")),
            "restart {restart} is said: {said:#?}"
        );
        assert!(
            said.iter().any(|line| line.contains("the machine is made")),
            "restart {restart} says its boot: {said:#?}"
        );
        assert!(
            network.is_none()
                || said
                    .iter()
                    .any(|line| line.contains("the frames left unread on the tap")),
            "restart {restart} says what its tap left: {said:#?}"
        );
    }
    let mut counted = 0;
    for restart in each + 1..=restarts {
        for line in of(restart) {
            match line.contains("more times in") {
                true => counted += restarted(line).expect("the line says how many"),
                false => panic!("restart {restart}, after the first {each}, wrote at info: {line}"),
            }
        }
    }
    let resumed = &lines[after[restarts]..rejoined];
    assert!(
        resumed
            .iter()
            .any(|line| line.contains("a block is joined to the storage server")),
        "a block joined again after the thirtieth restart, a counted one, is said: {resumed:#?}"
    );
    let ended = &lines[rejoined..];
    assert!(
        network.is_none()
            || ended
                .iter()
                .any(|line| line.contains("the frames left unread on the tap")),
        "the machine's power-off after counted restarts says what its tap left: {ended:#?}"
    );
    let untold: u64 = ended
        .iter()
        .filter(|line| line.contains("not said one by one, before it ended"))
        .map(|line| restarted(line).expect("the line says how many"))
        .sum();
    assert_eq!(
        counted + untold,
        u64::try_from(restarts - each).expect("a count"),
        "every restart after the first {each} is counted, once a minute or at the end: {ended:#?}"
    );
}

/// A machine that restarted itself more than ten times within a minute,
/// whose next restart, a counted one, fails to boot (a failure planted in
/// its vmm's finish, after the devices were made): what its devices say as
/// they are let go is said at info, as after any failure, not quieted as a
/// counted restart's.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "boots a machine from a vhost-user-blk disk: needs KVM and VIRTAX_TRY_KERNEL and VIRTAX_TRY_ROOT, VIRTAX_TRY_TAP, and the vmm built with its testing feature (as cargo test builds it) for VIRTAX_VMM_TEST_FAIL_BOOT"]
async fn a_counted_restart_whose_boot_fails_says_what_its_tap_left_at_info() {
    let each = virtax_program::restarts::EACH as usize;
    // The boot after the restart past the first `each`: a counted one.
    let failing = (each + 2).to_string();
    let mut machine = restarting(&[("VIRTAX_VMM_TEST_FAIL_BOOT", failing.as_str())]).await;
    assert!(
        machine.network.is_some(),
        "this test needs a tap: set VIRTAX_TRY_TAP and VIRTAX_TRY_ADDRESS"
    );
    for restart in 1..=each {
        machine.typed(b"reboot -f\n").await;
        machine.up(restart + 1).await;
    }
    let before = written_at_info(&machine.log).len();
    machine.typed(b"reboot -f\n").await;
    let asked = Instant::now();
    loop {
        let answer = machine
            .vmm
            .holding(HoldingRequest::default())
            .await
            .expect("the vmm answers");
        if phase_of(answer.get_ref()) != Some(machine::Phase::Running) {
            break;
        }
        assert!(
            asked.elapsed() < BOOT,
            "the failed boot never ended the machine"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let lines = written_at_info(&machine.log);
    let failed = &lines[before..];
    println!("\nvirtax-try: after the failed counted restart, at info: {failed:#?}");
    assert!(
        failed.iter().any(|line| line.contains("a planted failure")),
        "the boot failed as planted: {failed:#?}"
    );
    assert!(
        failed
            .iter()
            .any(|line| line.contains("the frames left unread on the tap")),
        "the failed boot's tap is said at info as it is let go: {failed:#?}"
    );
    let Restarting {
        stop,
        running,
        typing,
        vmm,
        ..
    } = machine;
    drop(typing);
    drop(vmm);
    stop.cancel();
    let _ = running.stop().await;
}
