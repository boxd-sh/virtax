use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use virtax_machine::{
    Block, BlockName, Blocks, Boot, By, Bytes, Machine, MachineId, Most, VolumeName,
};
use virtax_vmm::fitting::{self, Fittings};
use virtax_vmm::storage::Storage;
use virtax_vmm::vm::{Backing, Beginning, Ending, Setup, Vm, memory};

const PATIENCE: Duration = Duration::from_secs(60);
const UP: &str = "virtax-guest: up";

fn wanted(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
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
                started.elapsed() < PATIENCE,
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

fn start(
    machine: &Machine,
    fittings: &Fittings,
    backing: &Backing,
    storage: &Storage,
    out: mpsc::UnboundedSender<Vec<u8>>,
    state: Option<&virtax_vmm::proto::saved::State>,
) -> Vm {
    let (endings, _ended) = mpsc::unbounded_channel::<Ending>();
    let setup = Setup {
        machine,
        fittings,
        memory: backing,
        storage,
        assets: None,
        out,
        endings,
    };
    let beginning = match state {
        Some(state) => Beginning::Carry(state),
        None => Beginning::Boot,
    };
    Vm::start(setup, beginning).expect("the machine starts")
}

#[allow(dead_code)]
fn started(
    machine: &Machine,
    fittings: &Fittings,
    backing: &Backing,
    storage: &Storage,
    state: &virtax_vmm::proto::saved::State,
) -> anyhow::Result<Vm> {
    let (out, _) = mpsc::unbounded_channel::<Vec<u8>>();
    let (endings, _ended) = mpsc::unbounded_channel::<Ending>();
    Vm::start(
        Setup {
            machine,
            fittings,
            memory: backing,
            storage,
            assets: None,
            out,
            endings,
        },
        Beginning::Carry(state),
    )
}

const MIB: u64 = 1 << 20;

fn block(name: &str) -> Block {
    Block {
        name: BlockName::from(name),
        volume: VolumeName::from(format!("carried-{name}").as_str()),
    }
}

struct Bench {
    _directory: tempfile::TempDir,
    data: std::path::PathBuf,
    fittings: Fittings,
    storage: Storage,
    backing: Backing,
}

impl Bench {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("a directory");
        let boot_file = directory.path().join("boot.ext4");
        std::fs::copy(wanted("VIRTAX_TRY_ROOT"), &boot_file).expect("the root is copied");
        let data = directory.path().join("data.img");
        std::fs::write(&data, vec![7u8; 16 << 20]).expect("the data disk is written");
        let fittings = Fittings {
            interrupt_controller: fitting::InterruptController::GicV3,
            seen: None,
            boot: fitting::Boot::Kernel {
                kernel: wanted("VIRTAX_TRY_KERNEL").into(),
                command_line: "console=ttyS0 root=/dev/vda rw init=/init panic=-1".into(),
                initramfs: None,
            },
            taps: [].into(),
            memory: None,
            files: [
                (
                    BlockName::from("boot"),
                    boot_file.display().to_string().into(),
                ),
                (BlockName::from("data"), data.display().to_string().into()),
            ]
            .into(),
            state: None,
            assets: None,
        };
        let storage = Storage::new(
            &directory.path().join("no-storage.sock"),
            tokio::runtime::Handle::current(),
        );
        let backing = Backing::File(Arc::new(memory::plain(256 * MIB).expect("the memory")));
        Self {
            _directory: directory,
            data,
            fittings,
            storage,
            backing,
        }
    }

    fn machine(&self, rest: Vec<Block>) -> Machine {
        Machine {
            id: MachineId::from("virtax-carried-differing"),
            cpus: 1,
            memory: Bytes(256 * MIB),
            most: Most {
                cpus: 1,
                memory: Bytes(256 * MIB),
            },
            blocks: Blocks {
                first: Block {
                    name: BlockName::from("boot"),
                    volume: VolumeName::from("carried-boot"),
                },
                rest,
            },
            boot: Boot {
                by: By::Kernel,
                block: BlockName::from("boot"),
            },
            nets: Vec::new(),
        }
    }

    /// The machine `machine` booted, up, paused and saved: its state, and the
    /// console of the run, ended.
    async fn saved(&self, machine: &Machine) -> virtax_vmm::proto::saved::State {
        let (mut console, out) = Console::open();
        let vm = {
            let (m, f, b, s) = (
                machine.clone(),
                self.fittings.clone(),
                self.backing.clone(),
                self.storage.clone(),
            );
            tokio::task::spawn_blocking(move || start(&m, &f, &b, &s, out, None))
                .await
                .expect("the task ends")
        };
        console.wait(UP).await;
        let _ = vm.pause();
        let state = virtax_vmm::saved::decode(&virtax_vmm::saved::encode(
            &vm.save().expect("the machine is saved"),
        ))
        .expect("the state is read");
        drop(console);
        tokio::task::spawn_blocking(move || drop(vm))
            .await
            .expect("the machine is ended");
        state
    }

    /// `machine` carried on from `state`, with its console.
    async fn carried(
        &self,
        machine: &Machine,
        state: virtax_vmm::proto::saved::State,
    ) -> (Arc<Vm>, Console) {
        let (console, out) = Console::open();
        let vm = {
            let (m, f, b, s) = (
                machine.clone(),
                self.fittings.clone(),
                self.backing.clone(),
                self.storage.clone(),
            );
            tokio::task::spawn_blocking(move || start(&m, &f, &b, &s, out, Some(&state)))
                .await
                .expect("the task ends")
        };
        (Arc::new(vm), console)
    }
}

/// A state kept while its machine's block data was still being unplugged
/// (the record no longer has it, the state does), as a build before could
/// keep one, is carried on all the same: a block that fails every request
/// stands in for data, so the guest has its memory back and a read of the
/// disk fails as the unplug asked, and the stand-in is taken away by an
/// unplug as any block is.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "boots a machine: needs KVM and VIRTAX_TRY_KERNEL, VIRTAX_TRY_ROOT; on arm64 the root must load virtax's guest module, by which a block is plugged and unplugged there"]
async fn a_state_with_a_block_its_machine_no_longer_has_is_carried_on_with_a_stand_in() {
    let bench = Bench::new();
    let state = bench.saved(&bench.machine(vec![block("data")])).await;
    let (vm, mut console) = bench.carried(&bench.machine(Vec::new()), state).await;
    let had = console
        .run(&vm, "ls /sys/block | tr '\\n' ' '", "had")
        .await;
    assert!(
        had.contains("vdb"),
        "the guest still has data as vdb: {had:?}"
    );
    let read = console
        .run(
            &vm,
            "dd if=/dev/vdb of=/dev/null bs=4096 count=1 iflag=direct 2>&1 | head -1",
            "read",
        )
        .await;
    assert!(
        read.contains("I/O error") || read.contains("Input/output error"),
        "a read of the stand-in fails: {read:?}"
    );
    let unplugged = {
        let vm = vm.clone();
        tokio::task::spawn_blocking(move || {
            vm.unplug(virtax_vmm::proto::saved::Kind::Block, "data")
                .map(|_| ())
                .map_err(|error| format!("{error:?}"))
        })
        .await
        .unwrap()
    };
    assert_eq!(unplugged, Ok(()), "the stand-in is taken away");
    let gone = console
        .run(&vm, "ls /sys/block | tr '\\n' ' '", "gone")
        .await;
    assert!(
        !gone.contains("vdb"),
        "the guest let go of the stand-in: {gone:?}"
    );
    drop(console);
    tokio::task::spawn_blocking(move || drop(vm)).await.unwrap();
}

/// A state kept without a block its machine has since (one plugged while the
/// machine was paused) is carried on with that block left out; the block is
/// given to the machine after, as any plug, and the guest finds it.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "boots a machine: needs KVM and VIRTAX_TRY_KERNEL, VIRTAX_TRY_ROOT; on arm64 the root must load virtax's guest module, by which a block is plugged and unplugged there"]
async fn a_state_without_a_block_its_machine_has_is_carried_on_without_it_and_given_it_after() {
    let bench = Bench::new();
    let state = bench.saved(&bench.machine(Vec::new())).await;
    let (vm, mut console) = bench
        .carried(&bench.machine(vec![block("data")]), state)
        .await;
    let before = console
        .run(&vm, "ls /sys/block | tr '\\n' ' '", "before")
        .await;
    assert!(
        !before.contains("vdb"),
        "nothing is given before the plug: {before:?}"
    );
    let file = bench.data.display().to_string();
    let plugged = {
        let (vm, storage) = (vm.clone(), bench.storage.clone());
        tokio::task::spawn_blocking(move || {
            vm.plug_block(
                &block("data"),
                Some(&virtax_machine::HostFile::from(file)),
                &storage,
            )
            .map_err(|error| format!("{error:#}"))
        })
        .await
        .unwrap()
    };
    assert_eq!(plugged, Ok(()), "the block left out is plugged after");
    let mut found = String::new();
    for _ in 0..50 {
        found = console
            .run(&vm, "cat /sys/block/vdb/serial 2>/dev/null; echo", "found")
            .await;
        if found.contains("data") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        found.contains("data"),
        "the guest finds the block: {found:?}"
    );
    drop(console);
    tokio::task::spawn_blocking(move || drop(vm)).await.unwrap();
}
