use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use virtax_machine::{
    Block, BlockName, Blocks, Boot, By, Bytes, HostFile, Machine, MachineAddress, MachineId, Most,
    Net, NetName, VolumeName,
};
use virtax_vmm::fitting::{self, Fittings};
use virtax_vmm::storage::Storage;
use virtax_vmm::vm::{Backing, Beginning, Ending, Setup, Vm, memory};

const BOOT: Duration = Duration::from_secs(300);
const ANSWER: Duration = Duration::from_secs(60);
const LOGIN: &str = "login:";

fn wanted(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
}

fn optional(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

#[derive(Debug, Clone, Copy)]
enum Until {
    Line,
    Prompt,
}

struct Console {
    seen: Arc<Mutex<String>>,
    cursor: usize,
}

impl Console {
    fn open() -> (Self, virtax_vmm::vm::serial::Output) {
        let (out, mut written) = virtax_vmm::vm::serial::output();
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

    fn find(&mut self, wanted: &str, until: Until) -> Option<String> {
        let seen = self.seen.lock().expect("the lock is not poisoned");
        let at = seen[self.cursor..].find(wanted)?;
        let start = self.cursor + at;
        let end = match (seen[start..].find('\n'), until) {
            (Some(end), _) => start + end,
            (None, Until::Prompt) => start + wanted.len(),
            (None, Until::Line) => return None,
        };
        let line = seen[start..end].trim_end().to_owned();
        self.cursor = end;
        Some(line)
    }

    async fn wait(&mut self, wanted: &str, patience: Duration) -> String {
        self.wait_until(wanted, Until::Line, patience).await
    }

    async fn prompt(&mut self, wanted: &str, patience: Duration) -> String {
        self.wait_until(wanted, Until::Prompt, patience).await
    }

    async fn wait_until(&mut self, wanted: &str, until: Until, patience: Duration) -> String {
        let started = Instant::now();
        loop {
            if let Some(line) = self.find(wanted, until) {
                return line;
            }
            assert!(
                started.elapsed() < patience,
                "the machine never wrote {wanted:?}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn run(&mut self, vm: &Vm, command: &str, mark: &str) -> String {
        type_line(
            vm,
            &format!("echo virtax-try: {mark}-$((40 + 2)) $({command})"),
        )
        .await;
        self.wait(&format!("virtax-try: {mark}-42"), ANSWER).await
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

fn hardware_addresses(line: &str) -> std::collections::BTreeSet<&str> {
    line.split_whitespace()
        .filter(|word| word.len() == 17 && word.matches(':').count() == 5)
        .filter(|word| *word != "00:00:00:00:00:00")
        .collect()
}

fn machine(cpus: u32, memory: u64, seed: bool, address: Option<&str>) -> Machine {
    let block = |name: &str| Block {
        name: BlockName::from(name),
        volume: VolumeName::from(name),
    };
    Machine {
        id: MachineId::from("virtax-inside-firmware"),
        cpus,
        memory: Bytes(memory),
        most: Most {
            cpus,
            memory: Bytes(memory),
        },
        blocks: Blocks {
            first: block("root"),
            rest: seed.then(|| block("seed")).into_iter().collect(),
        },
        boot: Boot {
            by: By::Firmware,
            block: BlockName::from("root"),
        },
        nets: address
            .map(|address| Net {
                name: NetName::from("eth0"),
                address: MachineAddress::from(address),
            })
            .into_iter()
            .collect(),
    }
}

fn start(
    machine: &Machine,
    fittings: &Fittings,
    backing: &Backing,
    out: virtax_vmm::vm::serial::Output,
    state: Option<&virtax_vmm::proto::saved::State>,
) -> (Vm, mpsc::UnboundedReceiver<Ending>) {
    let (endings, ended) = mpsc::unbounded_channel();
    let storage = Storage::new(
        std::path::Path::new("/nowhere"),
        tokio::runtime::Handle::current(),
    );
    let setup = Setup {
        machine,
        fittings,
        memory: backing,
        storage: &storage,
        assets: None,
        out,
        endings,
    };
    let beginning = match state {
        Some(state) => Beginning::Carry(state),
        None => Beginning::Boot,
    };
    (
        Vm::start(setup, beginning).expect("the machine starts"),
        ended,
    )
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "boots a cloud image by firmware: needs root, KVM and the files that VIRTAX_TRY_* name"]
async fn a_machine_boots_by_firmware_and_carries_on_from_its_state() {
    virtax_program::logs();
    let cpus: u32 = optional("VIRTAX_TRY_CPUS").map_or(2, |cpus| cpus.parse().unwrap());
    let size: u64 =
        optional("VIRTAX_TRY_MEMORY_MIB").map_or(2048, |mib| mib.parse().unwrap()) << 20;
    let seed = optional("VIRTAX_TRY_SEED");
    let tap = optional("VIRTAX_TRY_TAP");
    let address = tap.as_ref().map(|_| wanted("VIRTAX_TRY_ADDRESS"));
    let user = optional("VIRTAX_TRY_USER").unwrap_or_else(|| "debian".to_owned());
    let password = optional("VIRTAX_TRY_PASSWORD").unwrap_or_else(|| "virtax".to_owned());

    let mut files = BTreeMap::from([(
        BlockName::from("root"),
        HostFile::from(wanted("VIRTAX_TRY_DISK")),
    )]);
    if let Some(seed) = &seed {
        files.insert(BlockName::from("seed"), HostFile::from(seed.clone()));
    }
    let fittings = Fittings {
        interrupt_controller: fitting::InterruptController::GicV3,
        seen: None,
        boot: fitting::Boot::Firmware {
            firmware: HostFile::from(wanted("VIRTAX_TRY_FIRMWARE")),
        },
        taps: tap
            .iter()
            .map(|tap| {
                (
                    NetName::from("eth0"),
                    fitting::Tap {
                        tap: fitting::TapName::from(tap.clone()),
                        largest: fitting::Largest::USUAL,
                    },
                )
            })
            .collect(),
        memory: None,
        files,
        state: None,
        assets: None,
    };
    let first = machine(cpus, size, seed.is_some(), address.as_deref());
    let backing = Backing::File(Arc::new(memory::plain(size).unwrap()));

    let (mut console, out) = Console::open();
    let started = Instant::now();
    let (vm, _ended) = {
        let (machine, fittings, backing) = (first.clone(), fittings.clone(), backing.clone());
        tokio::task::spawn_blocking(move || start(&machine, &fittings, &backing, out, None))
            .await
            .unwrap()
    };
    if seed.is_some() {
        console.wait("virtax-try: cloud-init ran", BOOT).await;
    }
    let login = console.prompt(LOGIN, BOOT).await;
    println!(
        "\nvirtax-try: booted by firmware to {login:?} in {:?}",
        started.elapsed()
    );
    type_line(&vm, &user).await;
    console.prompt("assword:", ANSWER).await;
    type_line(&vm, &password).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let efi = console
        .run(
            &vm,
            "test -d /sys/firmware/efi && echo efi; cat /sys/class/dmi/id/sys_vendor /sys/class/dmi/id/product_name /sys/class/dmi/id/bios_vendor",
            "firmware",
        )
        .await;
    println!("\nvirtax-try: {efi}");
    assert!(efi.contains(" efi virtax virtax machine virtax"), "{efi}");
    let before = console
        .run(&vm, "cut -d' ' -f1 /proc/uptime", "uptime")
        .await;
    let links = console
        .run(&vm, "ip -br link | tr '\\n' ' '", "links")
        .await;

    let _ = vm.pause();
    let state =
        virtax_vmm::saved::decode(&virtax_vmm::saved::encode(&vm.save().expect("saved"))).unwrap();
    tokio::task::spawn_blocking(move || drop(vm)).await.unwrap();
    println!("\nvirtax-try: the first machine is saved and gone");

    let moved = optional("VIRTAX_TRY_CARRIED_ADDRESS");
    let second = machine(
        cpus,
        size,
        seed.is_some(),
        moved.as_deref().or(address.as_deref()),
    );
    let (mut console, out) = Console::open();
    let carried = Instant::now();
    let (vm, mut ended) =
        tokio::task::spawn_blocking(move || start(&second, &fittings, &backing, out, Some(&state)))
            .await
            .unwrap();
    println!(
        "\nvirtax-try: carried on from the state in {:?}",
        carried.elapsed()
    );
    let after = console
        .run(&vm, "cut -d' ' -f1 /proc/uptime", "carried")
        .await;
    let seconds = |line: &str| -> f64 {
        line.split_whitespace()
            .nth(2)
            .and_then(|seconds| seconds.parse().ok())
            .unwrap_or_else(|| panic!("no uptime in {line:?}"))
    };
    assert!(
        seconds(&after) >= seconds(&before),
        "the machine started again"
    );
    if moved.is_some() {
        let swapped = Instant::now();
        loop {
            let now = console
                .run(&vm, "ip -br link | tr '\\n' ' '", "links")
                .await;
            let seen = hardware_addresses(&now);
            if !seen.is_empty() && seen != hardware_addresses(&links) {
                println!(
                    "\nvirtax-try: the net was swapped within {:?}: {now}",
                    swapped.elapsed()
                );
                break;
            }
            assert!(swapped.elapsed() < ANSWER, "the net was not swapped: {now}");
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
    let pressed = Instant::now();
    vm.press_power().expect("the power button is pressed");
    let ending = tokio::time::timeout(Duration::from_secs(60), ended.recv())
        .await
        .expect("the machine powers itself off within a minute of its button");
    println!(
        "\nvirtax-try: the power button was pressed; {:?} later the machine ended by itself: {ending:?}",
        pressed.elapsed()
    );
    assert_eq!(ending, Some(Ending::PowerOff));
    tokio::task::spawn_blocking(move || drop(vm)).await.unwrap();
}

/// An efi machine has nothing of ours inside to put its hour right, so a
/// pause leaves its clocks running on: after a pause of VIRTAX_TRY_ASLEEP (10
/// s), the time since it booted has moved by the pause, and its hour is the
/// host's.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "boots a cloud image by firmware: needs root, KVM and the files that VIRTAX_TRY_* name"]
async fn an_efi_machine_s_clocks_run_on_through_a_pause() {
    virtax_program::logs();
    let asleep = Duration::from_secs(
        optional("VIRTAX_TRY_ASLEEP").map_or(10, |seconds| seconds.parse().unwrap()),
    );
    let size: u64 = 2048 << 20;
    let seed = optional("VIRTAX_TRY_SEED");
    let user = optional("VIRTAX_TRY_USER").unwrap_or_else(|| "debian".to_owned());
    let password = optional("VIRTAX_TRY_PASSWORD").unwrap_or_else(|| "virtax".to_owned());
    let mut files = BTreeMap::from([(
        BlockName::from("root"),
        HostFile::from(wanted("VIRTAX_TRY_DISK")),
    )]);
    if let Some(seed) = &seed {
        files.insert(BlockName::from("seed"), HostFile::from(seed.clone()));
    }
    let fittings = Fittings {
        interrupt_controller: fitting::InterruptController::GicV3,
        seen: None,
        boot: fitting::Boot::Firmware {
            firmware: HostFile::from(wanted("VIRTAX_TRY_FIRMWARE")),
        },
        taps: Default::default(),
        memory: None,
        files,
        state: None,
        assets: None,
    };
    let first = machine(2, size, seed.is_some(), None);
    let backing = Backing::File(Arc::new(memory::plain(size).unwrap()));
    let (mut console, out) = Console::open();
    let (vm, _ended) =
        tokio::task::spawn_blocking(move || start(&first, &fittings, &backing, out, None))
            .await
            .unwrap();
    if seed.is_some() {
        console.wait("virtax-try: cloud-init ran", BOOT).await;
    }
    console.prompt(LOGIN, BOOT).await;
    type_line(&vm, &user).await;
    console.prompt("assword:", ANSWER).await;
    type_line(&vm, &password).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let number = |line: &str| -> f64 {
        line.split_whitespace()
            .nth(2)
            .and_then(|number| number.parse().ok())
            .unwrap_or_else(|| panic!("no number in {line:?}"))
    };
    let host = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after 1970")
            .as_secs_f64()
    };
    // How far the machine's hour is from the host's: whatever the image keeps
    // it at (its RTC, to the second), the pause must not move it.
    let ahead = number(&console.run(&vm, "date +%s", "hour-before").await) - host();
    let before = number(
        &console
            .run(&vm, "cut -d' ' -f1 /proc/uptime", "before")
            .await,
    );
    let _ = vm.pause();
    tokio::time::sleep(asleep).await;
    vm.resume().expect("the machine resumes");
    let after = number(
        &console
            .run(&vm, "cut -d' ' -f1 /proc/uptime", "after")
            .await,
    );
    let ahead_after = number(&console.run(&vm, "date +%s", "hour-after").await) - host();
    println!(
        "virtax-try: an efi machine paused {asleep:?}: the time since boot went from {before} to {after}; its hour was {ahead:.1} s from the host's before, {ahead_after:.1} s after"
    );
    assert!(
        after - before >= asleep.as_secs_f64(),
        "an efi machine's clocks stood still through the pause"
    );
    assert!(
        (ahead_after - ahead).abs() <= 2.0,
        "an efi machine's hour moved against the host's through the pause"
    );
    tokio::task::spawn_blocking(move || drop(vm)).await.unwrap();
}

/// The counter the guest of worker/try/nested-inside.pl has reached, as it
/// last printed it, waiting until it is past `past`: a guest that ended
/// counts no more, and the wait says so.
async fn counted(console: &mut Console, past: u64, patience: Duration) -> u64 {
    let started = Instant::now();
    loop {
        let left = patience.saturating_sub(started.elapsed());
        assert!(!left.is_zero(), "the guest's counter never passed {past}");
        let line = console.wait("nest-counter: ", left).await;
        // The console echoes what is typed, the guest's own text among it:
        // only a line that is a count is one.
        let said = line.trim_start_matches("nest-counter: ");
        if let Ok(count) = said.trim().parse::<u64>()
            && count > past
        {
            return count;
        }
    }
}

/// An efi machine that runs a guest of its own on its own KVM (the guest of
/// worker/try/nested-inside.pl: a loop that adds to a counter in its memory,
/// which the machine prints once a second on its console) is saved while
/// that guest runs, and carried on from its state six times, as wakes from
/// a hibernation and moves' carry-ons are: after each, the guest's counter
/// goes on from where it was, and the state says the machine runs a
/// hypervisor of its own. Some saves catch a processor inside that guest
/// (its nested state kept), some between the guest's runs. VIRTAX_TRY_DISK names a raw image
/// whose kernel has KVM (worker/try/nested fetches the one the nightly's
/// operations stage boots); VIRTAX_TRY_USER logs in (root unless given),
/// with VIRTAX_TRY_PASSWORD where it is asked one.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "boots a cloud image by firmware and runs a guest inside it: needs root, nested KVM and the files that VIRTAX_TRY_* name"]
async fn an_efi_machine_running_a_guest_of_its_own_carries_it_on() {
    virtax_program::logs();
    let cpus: u32 = optional("VIRTAX_TRY_CPUS").map_or(2, |cpus| cpus.parse().unwrap());
    let size: u64 =
        optional("VIRTAX_TRY_MEMORY_MIB").map_or(2048, |mib| mib.parse().unwrap()) << 20;
    let user = optional("VIRTAX_TRY_USER").unwrap_or_else(|| "root".to_owned());
    let password = optional("VIRTAX_TRY_PASSWORD");
    let fittings = Fittings {
        interrupt_controller: fitting::InterruptController::GicV3,
        seen: None,
        boot: fitting::Boot::Firmware {
            firmware: HostFile::from(wanted("VIRTAX_TRY_FIRMWARE")),
        },
        taps: BTreeMap::new(),
        memory: None,
        files: BTreeMap::from([(
            BlockName::from("root"),
            HostFile::from(wanted("VIRTAX_TRY_DISK")),
        )]),
        state: None,
        assets: None,
    };
    let backing = Backing::File(Arc::new(memory::plain(size).unwrap()));
    let (mut console, out) = Console::open();
    let (mut vm, _ended) = {
        let (machine, fittings, backing) = (
            machine(cpus, size, false, None),
            fittings.clone(),
            backing.clone(),
        );
        tokio::task::spawn_blocking(move || start(&machine, &fittings, &backing, out, None))
            .await
            .unwrap()
    };
    console.prompt(LOGIN, BOOT).await;
    type_line(&vm, &user).await;
    if let Some(password) = &password {
        console.prompt("assword:", ANSWER).await;
        type_line(&vm, password).await;
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    let kvm = console
        .run(
            &vm,
            "modprobe kvm_amd 2>/dev/null || modprobe kvm_intel 2>/dev/null; ls /dev/kvm",
            "kvm",
        )
        .await;
    assert!(
        kvm.contains("/dev/kvm"),
        "the machine has no KVM of its own: {kvm}"
    );
    type_line(&vm, "cat > /root/nested-inside.pl <<'VIRTAX_END'").await;
    for line in include_str!("../../try/nested-inside.pl").lines() {
        type_line(&vm, line).await;
    }
    type_line(&vm, "VIRTAX_END").await;
    type_line(&vm, "perl /root/nested-inside.pl &").await;
    let mut reached = counted(&mut console, 10, ANSWER).await;
    println!("\nvirtax-try: the machine's own guest counts, at {reached}");

    // Six carries, so that some of the saves catch a processor inside the
    // machine's own guest, and some between its runs: at least one must have
    // held its nested state, so that the path is proven, not only the flag
    // (which stays once set, and on AMD is set by SVM on alone).
    let mut with_nested = 0;
    for carry in [
        "a wake",
        "a move",
        "a second wake",
        "a second move",
        "a third wake",
        "a third move",
    ] {
        reached = counted(&mut console, reached, ANSWER).await;
        let _ = vm.pause();
        let state = virtax_vmm::saved::decode(&virtax_vmm::saved::encode(
            &vm.save().expect("saved with its guest running"),
        ))
        .unwrap();
        let held: Vec<usize> = state
            .processors
            .iter()
            .map(|processor| processor.nested.len())
            .collect();
        println!(
            "\nvirtax-try: saved for {carry} at {reached}, the processors' nested state {held:?} bytes, seen with a hypervisor: {}",
            state.hypervisor_seen
        );
        assert!(
            state.hypervisor_seen,
            "the machine was seen with its hypervisor"
        );
        if held.iter().any(|bytes| *bytes > 0) {
            with_nested += 1;
        }
        tokio::task::spawn_blocking(move || drop(vm)).await.unwrap();
        let (again, out) = Console::open();
        console = again;
        let (machine, fittings, backing) = (
            machine(cpus, size, false, None),
            fittings.clone(),
            backing.clone(),
        );
        let (carried, _) = tokio::task::spawn_blocking(move || {
            start(&machine, &fittings, &backing, out, Some(&state))
        })
        .await
        .unwrap();
        vm = carried;
        let after = counted(&mut console, reached, ANSWER).await;
        println!("\nvirtax-try: carried on as {carry}: the guest counts on, at {after}");
    }
    println!("\nvirtax-try: {with_nested} of the six saves held a processor's nested state");
    assert!(
        with_nested > 0,
        "no save held a processor's nested state: only the flag was carried"
    );
    tokio::task::spawn_blocking(move || drop(vm)).await.unwrap();
}

/// The hash of each 4 KiB page of `memory` (the machine paused), and whether
/// it is all zeros.
fn pages_of(memory: &std::fs::File, size: u64) -> Vec<(u64, bool)> {
    use std::hash::Hasher;
    use std::os::unix::fs::FileExt;
    let mut chunk = vec![0u8; 1 << 20];
    let mut out = Vec::with_capacity(usize::try_from(size / 4096).unwrap());
    let mut at = 0;
    while at < size {
        memory.read_exact_at(&mut chunk, at).unwrap();
        for page in chunk.chunks(4096) {
            // The same keys for every snapshot: a page's hash is the same
            // wherever its bytes are.
            #[allow(deprecated)]
            let mut hasher = std::hash::SipHasher::new_with_keys(0x7669_7274, 0x6178);
            hasher.write(page);
            out.push((hasher.finish(), page.iter().all(|byte| *byte == 0)));
        }
        at += chunk.len() as u64;
    }
    out
}

/// What a first copy of a point `depth` captures deep brings: today, every
/// layer's pages; with only what no newer layer holds, each page once. A
/// layer is read as the pages that changed since the capture before (the
/// first: every page not all zeros), which a page written again with the same
/// bytes is not: a floor of what the module's layers would cover.
fn first_copy(layers: &[Vec<bool>]) -> (usize, usize) {
    let held = layers
        .iter()
        .map(|layer| layer.iter().filter(|x| **x).count())
        .sum();
    let newest = (0..layers[0].len())
        .filter(|page| layers.iter().any(|layer| layer[*page]))
        .count();
    (held, newest)
}

/// The reporter's shape of issue 2929, in a box with no host module: a Debian
/// machine captured, run on and written, captured again, four deep, and at
/// each depth what a first copy brings today against what it would bring of
/// each page once. VIRTAX_TRY_DISK and VIRTAX_TRY_FIRMWARE as for the tests
/// above; read only of the machine's memory, which it owns.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "boots a cloud image by firmware: needs KVM and the files that VIRTAX_TRY_* name"]
async fn a_point_captured_again_and_again_holds_how_much_of_its_layers_twice() {
    virtax_program::logs();
    let size: u64 = 2048 << 20;
    let file = Arc::new(memory::plain(size).unwrap());
    let backing = Backing::File(Arc::clone(&file));
    let fittings = Fittings {
        interrupt_controller: fitting::InterruptController::GicV3,
        seen: None,
        boot: fitting::Boot::Firmware {
            firmware: HostFile::from(wanted("VIRTAX_TRY_FIRMWARE")),
        },
        taps: BTreeMap::new(),
        memory: None,
        files: BTreeMap::from([(
            BlockName::from("root"),
            HostFile::from(wanted("VIRTAX_TRY_DISK")),
        )]),
        state: None,
        assets: None,
    };
    let (mut console, out) = Console::open();
    let (vm, _ended) = {
        let (machine, fittings, backing) = (
            machine(2, size, false, None),
            fittings.clone(),
            backing.clone(),
        );
        tokio::task::spawn_blocking(move || start(&machine, &fittings, &backing, out, None))
            .await
            .unwrap()
    };
    console.prompt(LOGIN, BOOT).await;
    type_line(&vm, "root").await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    // The steps between captures, in the reporter's manner: packages read and
    // written, services restarted, a program that grows, memory rewritten.
    let steps = [
        "sleep 20",
        "cat /usr/lib/x86_64-linux-gnu/*.so* >/dev/null 2>&1; cp -a /usr/share/doc /var/tmp/doc; head -c 300M /dev/urandom >/dev/shm/a; sync",
        "systemctl restart systemd-journald systemd-logind systemd-udevd; cp -a /usr/share/locale /var/tmp/locale 2>/dev/null; dd if=/dev/urandom of=/dev/shm/a bs=1M count=150 conv=notrunc 2>/dev/null; sync",
        "rm -f /dev/shm/a; head -c 200M /dev/urandom >/dev/shm/b; find / -xdev >/var/tmp/files 2>/dev/null; systemctl restart cron 2>/dev/null; sync",
        "rm -rf /var/tmp/doc; head -c 100M /dev/urandom >/dev/shm/c; cat /usr/bin/* >/dev/null 2>&1; sync",
    ];
    let mut snapshots: Vec<Vec<(u64, bool)>> = Vec::new();
    for (at, step) in steps.iter().enumerate() {
        type_line(
            &vm,
            &format!("{step}; echo virtax-try: step{at}-$((40 + 2))"),
        )
        .await;
        console
            .wait(
                &format!("virtax-try: step{at}-42"),
                Duration::from_secs(600),
            )
            .await;
        let _ = vm.pause();
        snapshots.push(pages_of(&file, size));
        vm.resume().expect("resumed");
    }
    let mut layers: Vec<Vec<bool>> = vec![snapshots[0].iter().map(|(_, zero)| !zero).collect()];
    for pair in snapshots.windows(2) {
        layers.push(
            pair[0]
                .iter()
                .zip(&pair[1])
                .map(|(before, after)| before.0 != after.0)
                .collect(),
        );
    }
    // Each layer's runs of pages (first page, pages), oldest first, a line a
    // layer, for the pool's side of the figure (VIRTAX_TRY_LAYERS_OUT).
    if let Some(out) = optional("VIRTAX_TRY_LAYERS_OUT") {
        let lines: Vec<String> = layers
            .iter()
            .map(|layer| {
                let mut runs: Vec<(usize, usize)> = Vec::new();
                for (page, held) in layer.iter().enumerate() {
                    if !*held {
                        continue;
                    }
                    match runs.last_mut() {
                        Some(last) if last.0 + last.1 == page => last.1 += 1,
                        _ => runs.push((page, 1)),
                    }
                }
                runs.iter()
                    .map(|(from, count)| format!("{from}+{count}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect();
        std::fs::write(out, lines.join("\n") + "\n").unwrap();
    }
    for depth in 2..=layers.len() {
        let (held, newest) = first_copy(&layers[..depth]);
        let mib = |pages: usize| pages as f64 * 4096.0 / f64::from(1 << 20);
        println!(
            "\nvirtax-try: {depth} layers: layers {:?} MiB; a first copy brings {:.0} MiB today, {:.0} MiB of each page once: {:.0}% fewer",
            layers[..depth]
                .iter()
                .map(|layer| mib(layer.iter().filter(|x| **x).count()).round())
                .collect::<Vec<_>>(),
            mib(held),
            mib(newest),
            100.0 * (1.0 - newest as f64 / held as f64)
        );
    }
    tokio::task::spawn_blocking(move || drop(vm)).await.unwrap();
}
