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

/// The guest address of the firmware's work area, which it reads before it
/// writes there: its first byte says which kind of guest it runs in.
const WORK_AREA: u64 = 0x80_b000;

/// A machine that restarts itself boots again over memory that reads as
/// zeros wherever it is not given something at its start, as a machine
/// started anew does: the firmware reads its work area before it writes
/// there, and a 2 a program left there (the kind of guest that never reaches
/// Linux here) is not read again. The restart is made as the vmm makes it,
/// over the same memory: `old` puts the old bytes in place between the two.
/// VIRTAX_TRY_BYTE (2 unless given) is the byte left.
async fn restarted_over(backing: Backing, old: impl FnOnce(u8)) {
    let size: u64 = optional("VIRTAX_TRY_MEMORY_MIB").map_or(2048, |mib| {
        mib.parse().expect("VIRTAX_TRY_MEMORY_MIB is a number")
    }) << 20;
    let byte: u8 = optional("VIRTAX_TRY_BYTE")
        .map_or(2, |byte| byte.parse().expect("VIRTAX_TRY_BYTE is a byte"));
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
        taps: BTreeMap::new(),
        memory: None,
        files,
        state: None,
        assets: None,
    };
    let machine = machine(2, size, seed.is_some(), None);

    let (mut console, out) = Console::open();
    let (vm, mut ended) = {
        let (machine, fittings, backing) = (machine.clone(), fittings.clone(), backing.clone());
        tokio::task::spawn_blocking(move || start(&machine, &fittings, &backing, out, None))
            .await
            .expect("the start does not panic")
    };
    console.prompt(LOGIN, BOOT).await;
    type_line(&vm, &user).await;
    console.prompt("assword:", ANSWER).await;
    type_line(&vm, &password).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    type_line(&vm, "sudo reboot -f").await;
    let ending = tokio::time::timeout(Duration::from_secs(60), ended.recv())
        .await
        .expect("the machine restarts itself within a minute");
    assert_eq!(ending, Some(Ending::Reset));
    tokio::task::spawn_blocking(move || drop(vm))
        .await
        .expect("the machine is let go");

    old(byte);
    let mut restarts = 0_u32;
    let booted = loop {
        let (mut console, out) = Console::open();
        let (vm, mut ended) = {
            let (machine, fittings, backing) = (machine.clone(), fittings.clone(), backing.clone());
            tokio::task::spawn_blocking(move || start(&machine, &fittings, &backing, out, None))
                .await
                .expect("the start does not panic")
        };
        let login = tokio::select! {
            login = console.prompt(LOGIN, BOOT) => Some(login),
            ending = ended.recv() => {
                assert_eq!(ending, Some(Ending::Reset), "the machine only restarts itself");
                None
            }
        };
        tokio::task::spawn_blocking(move || drop(vm))
            .await
            .expect("the machine is let go");
        if let Some(login) = login {
            break login;
        }
        restarts += 1;
        assert!(
            restarts < 20,
            "the machine restarted itself {restarts} times over what its memory held and never reached Linux"
        );
    };
    println!(
        "\nvirtax-try: with {byte} left at {WORK_AREA:#x}, booted again to {booted:?} after {restarts} restarts of its own"
    );
    assert_eq!(restarts, 0, "a restart boots as a machine started anew");
}

/// [`restarted_over`] plain memory kept across the restart, as a file: the
/// byte is left in it between the two boots.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "boots a cloud image by firmware: needs root, KVM and the files that VIRTAX_TRY_* name"]
async fn a_machine_that_restarts_itself_boots_again_whatever_its_memory_held() {
    use std::os::unix::fs::FileExt;
    virtax_program::logs();
    let size: u64 =
        optional("VIRTAX_TRY_MEMORY_MIB").map_or(2048, |mib| mib.parse().unwrap()) << 20;
    let file = Arc::new(memory::plain(size).unwrap());
    let kept = file.clone();
    restarted_over(Backing::File(file), move |byte| {
        kept.write_all_at(&[byte], WORK_AREA).unwrap();
    })
    .await;
}

/// A file of `size` bytes, each `byte`, under TMPDIR: a layer's worth of
/// old memory for the host module to import.
pub fn filled(size: u64, byte: u8, name: &str) -> std::path::PathBuf {
    use std::io::Write;
    let path = std::env::temp_dir().join(name);
    let mut file = std::fs::File::create(&path).expect("the old memory's file is made");
    let chunk = vec![byte; 64 << 20];
    let mut left = size;
    while left > 0 {
        let length = left.min(chunk.len() as u64);
        file.write_all(&chunk[..usize::try_from(length).expect("a chunk fits")])
            .expect("the old memory is written");
        left -= length;
    }
    path
}

/// [`restarted_over`] the host module's memory over a layer below that holds
/// the whole of an old memory, every byte VIRTAX_TRY_UNDER (2 unless given),
/// as a machine carried on from a state holds what it had: each boot gives
/// back the machine's own layer, and what reads through from below is the
/// state's, the byte the firmware takes for a guest it cannot boot at its
/// work area among it. Needs the host module loaded (VIRTAX_TRY_MODULE).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "boots a cloud image by firmware over the host module's memory: needs root, KVM, the module and the files that VIRTAX_TRY_* name"]
async fn a_machine_carried_on_from_a_state_that_restarts_itself_boots_again_whatever_the_state_held()
 {
    use virtax_host_module::{Control, MemoryLayerName, MemoryName};
    virtax_program::logs();
    if optional("VIRTAX_TRY_MODULE").is_none() {
        eprintln!("LACKING: VIRTAX_TRY_MODULE is not given: the host module's memory is not tried");
        return;
    }
    let size: u64 =
        optional("VIRTAX_TRY_MEMORY_MIB").map_or(2048, |mib| mib.parse().unwrap()) << 20;
    let byte: u8 = optional("VIRTAX_TRY_UNDER").map_or(2, |byte| byte.parse().unwrap());
    let run = std::process::id();
    let layer =
        |what: &str| MemoryLayerName::try_from(format!("virtax-try-restart-{what}-{run}")).unwrap();
    // What the test makes goes on every way out, a failure's too.
    let mut made = Made {
        control: Control::open().expect("the host module is loaded"),
        file: filled(size, byte, &format!("virtax-try-restart-{run}.old")),
        layers: vec![layer("old"), layer("own")],
        region: None,
    };
    made.control
        .import(&layer("old"), &HostFile::from(made.file.clone()))
        .unwrap()
        .unwrap();
    let region = made
        .control
        .create(Bytes(size), &[layer("old")], &layer("own"))
        .unwrap()
        .unwrap();
    made.region = Some(region.name.clone());
    let name = MemoryName::try_from(format!("virtax-try-restart-{run}")).unwrap();
    made.control
        .map(&region.name, &name, Bytes(0))
        .unwrap()
        .unwrap();
    println!(
        "\nvirtax-try: the machine's memory is over a layer of {} MiB, every byte {byte:#04x}",
        size >> 20
    );
    restarted_over(Backing::Module(name), |_| {}).await;
    drop(made);
}

/// What a test made in the host module and on disk, taken away when it is
/// dropped, on every way out: its region, its layers, the file of old memory.
struct Made {
    control: virtax_host_module::Control,
    file: std::path::PathBuf,
    layers: Vec<virtax_host_module::MemoryLayerName>,
    region: Option<virtax_host_module::RegionName>,
}

impl Drop for Made {
    fn drop(&mut self) {
        if let Some(region) = &self.region {
            let _ = self.control.remove(region);
        }
        for layer in &self.layers {
            let _ = self.control.forget(layer);
        }
        let _ = std::fs::remove_file(&self.file);
    }
}

/// What a Linux system on an efi machine says of its hypervisor, its clock
/// and its paravirtual ways: one line of `name=value`s.
const LINUX_SAYS: &str = "echo hypervisor=$(sudo dmesg | grep -o 'Hypervisor detected: [A-Za-z-]*' | cut -d' ' -f3) clocks=$(tr ' ' , < /sys/devices/system/clocksource/clocksource0/available_clocksource) clock=$(cat /sys/devices/system/clocksource/clocksource0/current_clocksource) steal=$(sudo dmesg | grep -c 'stealtime') eoi=$(sudo dmesg | grep -ci 'pv eoi') hyperv=$(sudo dmesg | grep -ci 'hyper-v') vmbus=$(test -e /sys/bus/vmbus && echo yes || echo no) hv=$(lsmod | grep -c '^hv_') virt=$(systemd-detect-virt) vendor=$(lscpu | sed -n 's/^ *Hypervisor vendor: *//p' | tr ' ' _) seconds=$(date +%s)";

/// Every processor of the machine whose state is `state` has KVM's clock,
/// steal time, asynchronous page faults and paravirtual EOI on, as its
/// Linux turned them on: each MSR's enable bit, as the state carries it.
fn kvm_s_ways(state: &virtax_vmm::proto::saved::State) {
    for (id, processor) in state.processors.iter().enumerate() {
        for (index, what) in [
            (0x4b56_4d01_u32, "kvm-clock"),
            (0x4b56_4d02, "asynchronous page faults"),
            (0x4b56_4d03, "steal time"),
            (0x4b56_4d04, "paravirtual EOI"),
        ] {
            let data = processor
                .msrs
                .iter()
                .find(|msr| msr.index == index)
                .map(|msr| msr.data);
            assert!(
                data.is_some_and(|data| data & 1 == 1),
                "processor {id}: {what} ({index:#x}) is {data:?}"
            );
        }
    }
    println!(
        "\nvirtax-try: the state has kvm-clock, asynchronous page faults, steal time and paravirtual EOI on, on each processor"
    );
}

/// The value of `name` in what [`LINUX_SAYS`] said.
fn said<'a>(line: &'a str, name: &str) -> &'a str {
    line.split_whitespace()
        .find_map(|word| word.strip_prefix(name)?.strip_prefix('='))
        .unwrap_or_else(|| panic!("no {name} in {line:?}"))
}

/// A Linux system on an efi machine, which is shown Hyper-V's leaves beside
/// KVM's, takes KVM for its hypervisor, kvm-clock for its clock and KVM's
/// steal time, as on any machine, and nothing of Hyper-V: no VMBus, no hv_
/// driver. So it stays through a capture (held and let go on), a
/// hibernation and its wake (saved, gone, carried on a while after) and a
/// move (carried on again), its clock never going back. VIRTAX_TRY_STATE_IN
/// starts it from a state a vmm saved (one of a build before), and
/// VIRTAX_TRY_STATE_OUT keeps the state it ends with, for a build before.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "boots a cloud image by firmware: needs root, KVM and the files that VIRTAX_TRY_* name"]
async fn a_linux_efi_machine_takes_kvm_s_clock_and_ways_through_a_capture_a_hibernation_and_a_move()
{
    virtax_program::logs();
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
        taps: BTreeMap::new(),
        memory: None,
        files,
        state: None,
        assets: None,
    };
    let machine = machine(2, size, seed.is_some(), None);
    // A state carried from one process to another needs its memory too:
    // VIRTAX_TRY_MEMORY_FILE names a file both take it from.
    let backing = match optional("VIRTAX_TRY_MEMORY_FILE") {
        Some(path) => {
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&path)
                .expect("the memory's file");
            file.set_len(size).expect("its size");
            Backing::File(Arc::new(file))
        }
        None => Backing::File(Arc::new(memory::plain(size).unwrap())),
    };
    let last = std::sync::Mutex::new(0_i64);
    let check = |line: &str, when: &str, held: bool| {
        println!("\nvirtax-try: {when}: {line}");
        assert_eq!(said(line, "hypervisor"), "KVM", "{when}: {line}");
        assert!(
            said(line, "clocks")
                .split(',')
                .any(|clock| clock == "kvm-clock"),
            "{when}: kvm-clock: {line}"
        );
        assert_eq!(said(line, "hyperv"), "0", "{when}: {line}");
        assert_eq!(said(line, "vmbus"), "no", "{when}: {line}");
        assert_eq!(said(line, "hv"), "0", "{when}: {line}");
        assert_eq!(said(line, "virt"), "kvm", "{when}: {line}");
        // lscpu names the vendor of leaf 0x40000000 alone, and knows not
        // "Linux KVM Hv": on an efi machine shown Hyper-V it names none.
        println!(
            "virtax-try: {when}: lscpu's hypervisor vendor: {:?}",
            said(line, "vendor")
        );
        let guest: i64 = said(line, "seconds").parse().expect("seconds");
        let host = i64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs(),
        )
        .unwrap();
        let mut last = last.lock().unwrap();
        assert!(
            guest >= *last,
            "{when}: the guest's clock went back from {} to {guest}",
            *last
        );
        *last = guest;
        // An efi machine's system has nothing of the vmm's to put its hour
        // right after a hold: only where none was is its clock the host's.
        // Nor after a start from a state a process before saved: it was
        // held from that save on.
        if !held && optional("VIRTAX_TRY_STATE_IN").is_none() {
            assert!(
                (guest - host).abs() <= 2,
                "{when}: the guest's clock is {guest}, the host's {host}"
            );
        }
    };
    let carried_from = |state: virtax_vmm::proto::saved::State| {
        let (machine, fittings, backing) = (machine.clone(), fittings.clone(), backing.clone());
        async move {
            let (console, out) = Console::open();
            let (vm, _ended) = tokio::task::spawn_blocking(move || {
                start(&machine, &fittings, &backing, out, Some(&state))
            })
            .await
            .unwrap();
            (vm, console)
        }
    };
    let saved = |vm: &Vm| {
        let _ = vm.pause();
        let state =
            virtax_vmm::saved::decode(&virtax_vmm::saved::encode(&vm.save().expect("saved")))
                .unwrap();
        kvm_s_ways(&state);
        state
    };

    let (vm, mut console) = match optional("VIRTAX_TRY_STATE_IN") {
        Some(path) => {
            let bytes = std::fs::read(&path).expect("the state given");
            let state = virtax_vmm::saved::decode(&bytes).expect("a state this vmm reads");
            let (vm, mut console) = carried_from(state).await;
            check(
                &console.run(&vm, LINUX_SAYS, "given").await,
                "carried on from the state given",
                true,
            );
            (vm, console)
        }
        None => {
            let (mut console, out) = Console::open();
            let (vm, _ended) = {
                let (machine, fittings, backing) =
                    (machine.clone(), fittings.clone(), backing.clone());
                tokio::task::spawn_blocking(move || start(&machine, &fittings, &backing, out, None))
                    .await
                    .unwrap()
            };
            console.prompt(LOGIN, BOOT).await;
            type_line(&vm, &user).await;
            console.prompt("assword:", ANSWER).await;
            type_line(&vm, &password).await;
            tokio::time::sleep(Duration::from_secs(2)).await;
            check(
                &console.run(&vm, LINUX_SAYS, "booted").await,
                "booted",
                false,
            );
            (vm, console)
        }
    };

    // A capture: held, its state taken, and let go on where it is.
    let _capture = saved(&vm);
    vm.resume().expect("let go on");
    check(
        &console.run(&vm, LINUX_SAYS, "captured").await,
        "after a capture",
        false,
    );

    // A hibernation and its wake: saved, gone, carried on a while after.
    let asleep = saved(&vm);
    tokio::task::spawn_blocking(move || drop(vm)).await.unwrap();
    tokio::time::sleep(Duration::from_secs(5)).await;
    let (vm, mut console) = carried_from(asleep).await;
    check(
        &console.run(&vm, LINUX_SAYS, "woken").await,
        "after a hibernation and its wake",
        true,
    );

    // A move: saved and carried on by another vm.
    let moving = saved(&vm);
    tokio::task::spawn_blocking(move || drop(vm)).await.unwrap();
    let (vm, mut console) = carried_from(moving).await;
    check(
        &console.run(&vm, LINUX_SAYS, "moved").await,
        "after a move",
        true,
    );

    if let Some(path) = optional("VIRTAX_TRY_STATE_OUT") {
        let state = saved(&vm);
        std::fs::write(&path, virtax_vmm::saved::encode(&state)).expect("the state kept");
        println!("\nvirtax-try: the state is kept at {path}");
    }
    tokio::task::spawn_blocking(move || drop(vm)).await.unwrap();
}
