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

const MIB: u64 = 1 << 20;

fn machine(rest: Vec<Block>) -> Machine {
    Machine {
        id: MachineId::from("virtax-perf"),
        cpus: 1,
        memory: Bytes(256 * MIB),
        most: Most {
            cpus: 1,
            memory: Bytes(256 * MIB),
        },
        blocks: Blocks {
            first: Block {
                name: BlockName::from("boot"),
                volume: VolumeName::from("perf-boot"),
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

/// The vmm's figures a guest and an operator feel, on KVM: a cold start to
/// its first command answered, a pause and a save, a carry-on to its first
/// command answered, a block plugged until the guest has it, and unplugged
/// until it is gone. Run in release, its files on a real disk.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement: needs KVM and VIRTAX_TRY_KERNEL, VIRTAX_TRY_ROOT"]
async fn perf_vmm() {
    let directory = tempfile::tempdir().expect("a directory");
    let boot_file = directory.path().join("boot.ext4");
    std::fs::copy(wanted("VIRTAX_TRY_ROOT"), &boot_file).expect("the root is copied");
    let data = directory.path().join("data.img");
    std::fs::write(&data, vec![7u8; 64 << 20]).expect("the data disk");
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
    let data_block = Block {
        name: BlockName::from("data"),
        volume: VolumeName::from("perf-data"),
    };
    for _ in 0..5 {
        let m = machine(Vec::new());
        let (mut console, out) = Console::open();
        let started = Instant::now();
        let vm = {
            let (m, f, b, s) = (
                m.clone(),
                fittings.clone(),
                backing.clone(),
                storage.clone(),
            );
            tokio::task::spawn_blocking(move || start(&m, &f, &b, &s, out, None))
                .await
                .expect("started")
        };
        console.wait(UP).await;
        console.run(&vm, "true", "first").await;
        println!("perf: cold_start_ms={}", started.elapsed().as_millis());
        let round = Instant::now();
        console.run(&vm, "true", "round").await;
        println!("perf: console_round_us={}", round.elapsed().as_micros());
        let output = Instant::now();
        console
            .run(
                &vm,
                "head -c 786432 /dev/zero | base64 >/dev/console; echo",
                "output",
            )
            .await;
        println!("perf: console_1mib_ms={}", output.elapsed().as_millis());
        let plugged = Instant::now();
        {
            let (file, storage) = (data.display().to_string(), storage.clone());
            let block = data_block.clone();
            let vm = &vm;
            vm.plug_block(
                &block,
                Some(&virtax_machine::HostFile::from(file)),
                &storage,
            )
            .expect("plugged");
        }
        loop {
            let seen = console
                .run(&vm, "ls /sys/block | grep -c vdb", "plugged")
                .await;
            if seen.ends_with(" 1") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        println!("perf: plug_ms={}", plugged.elapsed().as_millis());
        let unplugged = Instant::now();
        vm.unplug(virtax_vmm::proto::saved::Kind::Block, "data")
            .expect("unplugged");
        println!("perf: unplug_us={}", unplugged.elapsed().as_micros());
        let saved = Instant::now();
        let _ = vm.pause();
        let state =
            virtax_vmm::saved::decode(&virtax_vmm::saved::encode(&vm.save().expect("saved")))
                .expect("read");
        println!("perf: pause_save_us={}", saved.elapsed().as_micros());
        drop(console);
        tokio::task::spawn_blocking(move || drop(vm))
            .await
            .expect("ended");
        // The vmm's part of a move's held-still time on the worker it moves
        // to: a vmm built ahead from the state's shape, restored from it.
        {
            let (m, f, b, s, k) = (
                m.clone(),
                fittings.clone(),
                backing.clone(),
                storage.clone(),
                state.clone(),
            );
            let (out, _) = mpsc::unbounded_channel::<Vec<u8>>();
            let (built_us, restored_us, vm) = tokio::task::spawn_blocking(move || {
                let (endings, _ended) = mpsc::unbounded_channel::<Ending>();
                let began = Instant::now();
                let prepared = Vm::prepare(
                    Setup {
                        machine: &m,
                        fittings: &f,
                        memory: &b,
                        storage: &s,
                        assets: None,
                        out,
                        endings,
                    },
                    virtax_vmm::vm::Shape::of_state(&k).expect("its shape"),
                )
                .expect("built ahead");
                let built = began.elapsed();
                let restoring = Instant::now();
                let vm = prepared
                    .restore(&k, false)
                    .map_err(|_| "not restored")
                    .expect("restored");
                (built.as_micros(), restoring.elapsed().as_micros(), vm)
            })
            .await
            .expect("moved");
            println!("perf: move_prepare_us={built_us} move_restore_us={restored_us}");
            tokio::task::spawn_blocking(move || drop(vm))
                .await
                .expect("ended");
        }
        let (mut console, out) = Console::open();
        let carried = Instant::now();
        let vm = {
            let (m, f, b, s) = (
                m.clone(),
                fittings.clone(),
                backing.clone(),
                storage.clone(),
            );
            tokio::task::spawn_blocking(move || start(&m, &f, &b, &s, out, Some(&state)))
                .await
                .expect("carried")
        };
        let built = carried.elapsed();
        console.run(&vm, "true", "again").await;
        println!(
            "perf: carry_built_us={} carry_first_ms={}",
            built.as_micros(),
            carried.elapsed().as_millis()
        );
        drop(console);
        tokio::task::spawn_blocking(move || drop(vm))
            .await
            .expect("ended");
    }
}
