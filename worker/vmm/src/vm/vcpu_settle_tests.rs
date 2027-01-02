//! A machine held still finishes every access its processors had begun: an
//! access split across two pages, held at its first half, is done whole
//! within the hold; a rep string held at its first element has that element
//! done, goes on from the next at the resume, and gives each byte once.

use std::sync::atomic::{AtomicBool, Ordering};

use kvm_ioctls::Kvm;
use zerocopy::IntoBytes;

use super::*;
use crate::vm::bus::{Device, shared};

const SIZE: usize = 0x10000;
const CODE: u64 = 0x1000;
const STRING: u64 = 0x3000;
/// Where the split write goes: the last two bytes of one page of devices
/// and the first two of the next.
const DEVICES: u64 = 0x20000;
const PORT: u16 = 0x3f0;

/// Real mode at CODE: a write of four bytes across the pages of DEVICES,
/// then sixteen bytes of STRING out to PORT by `rep outsb`, then a loop.
const PROGRAM: [u8; 29] = [
    0xb8, 0x00, 0x20, // mov ax, 0x2000
    0x8e, 0xc0, // mov es, ax
    0x66, 0xb8, 0x11, 0x22, 0x33, 0x44, // mov eax, 0x44332211
    0x26, 0x66, 0xa3, 0xfe, 0x0f, // mov es:[0x0ffe], eax
    0xbe, 0x00, 0x30, // mov si, 0x3000
    0xba, 0xf0, 0x03, // mov dx, 0x3f0
    0xb9, 0x10, 0x00, // mov cx, 16
    0xfc, // cld
    0xf3, 0x6e, // rep outsb
    0xeb, // jmp $ (with the byte below)
];

/// What a device was given: each write's offset and bytes.
type Given = Arc<Mutex<Vec<(u64, Vec<u8>)>>>;

/// What a device was given, and a hold of the machine asked at its first.
struct Held {
    gate: Arc<Gate>,
    asked: Arc<AtomicBool>,
    given: Given,
}

impl Device for Held {
    fn read(&mut self, _offset: u64, data: &mut [u8]) {
        data.fill(0);
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        lock(&self.given).push((offset, data.to_vec()));
        if !self.asked.swap(true, Ordering::SeqCst) {
            self.gate.set(Wanted::Pause);
        }
    }
}

fn given(of: &Mutex<Vec<(u64, Vec<u8>)>>) -> Vec<(u64, Vec<u8>)> {
    lock(of).clone()
}

/// Waits until a device has asked the machine held, and it is.
fn held(gate: &Gate) -> bool {
    let until = std::time::Instant::now() + Duration::from_secs(5);
    while gate.wanted() != Wanted::Pause {
        if std::time::Instant::now() > until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    gate.all_parked(1, Duration::from_secs(5))
}

#[test]
#[ignore = "needs /dev/kvm"]
fn a_split_access_and_a_rep_string_held_at_their_first_part_give_each_byte_once() {
    let kvm = Kvm::new().expect("KVM");
    let vm = kvm.create_vm().expect("a VM");
    // SAFETY: an anonymous private mapping of SIZE bytes, unmapped below.
    let memory = unsafe {
        libc::mmap(
            null_mut(),
            SIZE,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    assert_ne!(memory, libc::MAP_FAILED);
    let guest = memory.cast::<u8>();
    // SAFETY: every offset written is below SIZE.
    unsafe {
        for (at, byte) in PROGRAM.iter().chain(&[0xfe]).enumerate() {
            guest.add(CODE as usize + at).write(*byte);
        }
        for at in 0..16u8 {
            guest
                .add(STRING as usize + usize::from(at))
                .write(0xa0 + at);
        }
    }
    let region = kvm_bindings::kvm_userspace_memory_region {
        slot: 0,
        flags: 0,
        guest_phys_addr: 0,
        memory_size: SIZE as u64,
        userspace_addr: memory as u64,
    };
    // SAFETY: the mapping outlives the VM.
    unsafe { vm.set_user_memory_region(region) }.expect("its memory");
    let vcpu = vm.create_vcpu(0).expect("a processor");
    let mut sregs = vcpu.get_sregs().expect("its special registers");
    sregs.cs.base = 0;
    sregs.cs.selector = 0;
    vcpu.set_sregs(&sregs).expect("set");
    let mut regs = vcpu.get_regs().expect("its registers");
    regs.rip = CODE;
    regs.rflags = 2;
    vcpu.set_regs(&regs).expect("set");

    let gate = Arc::new(Gate::new(Wanted::Run, vec![true]));
    let (split, string) = (Arc::default(), Arc::default());
    let mut buses = Buses {
        ports: Bus::default(),
        memory: Bus::default(),
        psci: super::super::arch::Psci,
        readonly: Vec::new(),
        hypervisor: super::Hypervisor::default(),
    };
    buses.memory.insert(
        DEVICES,
        0x2000,
        shared(Held {
            gate: gate.clone(),
            asked: Arc::default(),
            given: Arc::clone(&split),
        }),
    );
    buses.ports.insert(
        u64::from(PORT),
        1,
        shared(Held {
            gate: gate.clone(),
            asked: Arc::default(),
            given: Arc::clone(&string),
        }),
    );
    let (endings, _ended) = tokio::sync::mpsc::unbounded_channel();
    let processors =
        Processors::start(gate.clone(), vec![vcpu], Arc::new(buses), endings).expect("started");

    assert!(held(&gate), "the split write holds the machine");
    assert_eq!(
        given(&split),
        [(0xffe, vec![0x11, 0x22]), (0x1000, vec![0x33, 0x44])],
        "both halves of the split write are done within the hold"
    );
    assert!(given(&string).is_empty(), "nothing after it ran");
    gate.set(Wanted::Run);
    let until = std::time::Instant::now() + Duration::from_secs(5);
    while gate.wanted() != Wanted::Pause {
        assert!(
            std::time::Instant::now() < until,
            "the rep string is reached"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        gate.all_parked(1, Duration::from_secs(5)),
        "the rep string holds the machine"
    );
    assert_eq!(
        given(&string),
        [(0, vec![0xa0])],
        "the element begun is done within the hold, and no other"
    );
    gate.set(Wanted::Run);
    std::thread::sleep(Duration::from_millis(100));
    let whole: Vec<(u64, Vec<u8>)> = (0..16u8).map(|at| (0, vec![0xa0 + at])).collect();
    assert_eq!(
        given(&string),
        whole,
        "the rest goes on from the next element at the resume, each byte once"
    );
    assert_eq!(given(&split).len(), 2);
    drop(processors);
    drop(vm);
    // SAFETY: the mapping made above, no VM using it any more.
    unsafe { libc::munmap(memory, SIZE) };
}

/// A start whose thread for a processor cannot be made (a host out of
/// threads) ends the threads it had made for the others: none is left
/// parked, holding its processor, until the vmm ends.
#[test]
#[ignore = "needs /dev/kvm"]
fn a_start_whose_thread_cannot_be_made_ends_the_threads_it_had_made() {
    let kvm = kvm_ioctls::Kvm::new().expect("KVM");
    let vm = kvm.create_vm().expect("a VM");
    let vcpus: Vec<_> = (0..3)
        .map(|id| vm.create_vcpu(id).expect("a processor"))
        .collect();
    let gate = Arc::new(Gate::new(Wanted::Pause, vec![true; 3]));
    let buses = Buses {
        ports: Bus::default(),
        memory: Bus::default(),
        psci: super::super::arch::Psci,
        readonly: Vec::new(),
        hypervisor: super::Hypervisor::default(),
    };
    let (endings, _ended) = tokio::sync::mpsc::unbounded_channel();
    SPAWNED.with(|spawned| spawned.set(0));
    SPAWN_FAILS_AT.with(|at| at.set(Some(2)));
    let started = Processors::start(gate.clone(), vcpus, Arc::new(buses), endings);
    SPAWN_FAILS_AT.with(|at| at.set(None));
    assert!(started.is_err(), "the start fails");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        lock(&gate.state).parked,
        0,
        "none of the threads it made is left parked"
    );
    assert_eq!(gate.wanted(), Wanted::Stop);
}

/// A start whose processors cannot all be started, after a replug was set
/// going beside the machine (a carried machine's stale net): the replug,
/// which takes the machine to run as soon as a run is wanted, is ended and
/// waited for, and the start's error comes back.
#[test]
#[ignore = "needs /dev/kvm"]
fn a_start_that_fails_after_a_replug_was_set_going_ends_it_and_says_why() {
    use crate::vm::{Hotplug, Running, started_or_ended};
    let kvm = kvm_ioctls::Kvm::new().expect("KVM");
    let vm = Arc::new(kvm.create_vm().expect("a VM"));
    let vcpus: Vec<_> = (0..2)
        .map(|id| vm.create_vcpu(id).expect("a processor"))
        .collect();
    let gate = Arc::new(Gate::new(Wanted::Run, vec![true; 2]));
    let buses = Buses {
        ports: Bus::default(),
        memory: Bus::default(),
        psci: super::super::arch::Psci,
        readonly: Vec::new(),
        hypervisor: super::Hypervisor::default(),
    };
    let (endings, _ended) = tokio::sync::mpsc::unbounded_channel();
    let root = Arc::new(Mutex::new(crate::vm::pci::Root::new()));
    let hotplug = Hotplug::new(root, vm.clone(), crate::vm::arch::EVENT_INTERRUPT);
    let running = Arc::new(Running::new(true));
    let ended = Arc::new(AtomicBool::new(false));
    let replug = {
        let (running, ended) = (running.clone(), ended.clone());
        std::thread::spawn(move || {
            // As replace_stale and keep_asking: on once a run is wanted, and
            // asking for as long as the machine runs.
            if running.runs_after(Duration::ZERO) {
                while running.runs() {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            ended.store(true, Ordering::SeqCst);
        })
    };
    let (done, answered) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            // The start's own thread: the failure it is given is its own.
            SPAWNED.with(|spawned| spawned.set(0));
            SPAWN_FAILS_AT.with(|at| at.set(Some(1)));
            let started = started_or_ended(
                || Processors::start(gate.clone(), vcpus, Arc::new(buses), endings),
                &running,
                &hotplug,
                vec![replug],
            );
            let _ = done.send(started.err().map(|error| format!("{error:#}")));
        });
        let answered = answered.recv_timeout(Duration::from_secs(5));
        if answered.is_err() {
            running.end();
        }
        let error = answered.expect("the start answers, its replug ended and waited for");
        assert!(error.is_some(), "the start's error comes back");
    });
    assert!(ended.load(Ordering::SeqCst), "the replug is ended");
}

/// A carried machine's second replug that cannot be made (a host out of
/// threads), its first already going: the first is ended and waited for,
/// and the spawn's error comes back.
#[test]
#[ignore = "needs /dev/kvm"]
fn a_replug_that_cannot_be_made_ends_the_ones_made_before_it() {
    use crate::vm::{Hotplug, Running, spawned_beside};
    let kvm = kvm_ioctls::Kvm::new().expect("KVM");
    let vm = Arc::new(kvm.create_vm().expect("a VM"));
    let root = Arc::new(Mutex::new(crate::vm::pci::Root::new()));
    let hotplug = Hotplug::new(root, vm, crate::vm::arch::EVENT_INTERRUPT);
    let running = Arc::new(Running::new(true));
    let ended = Arc::new(AtomicBool::new(false));
    let mut replugs = Vec::new();
    let first = {
        let (running, ended) = (running.clone(), ended.clone());
        move || {
            std::thread::Builder::new().spawn(move || {
                if running.runs_after(Duration::ZERO) {
                    while running.runs() {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                ended.store(true, Ordering::SeqCst);
            })
        }
    };
    spawned_beside(&mut replugs, first, &running, &hotplug).expect("the first is made");
    let (done, answered) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let second = spawned_beside(
                &mut replugs,
                || Err(std::io::Error::from(std::io::ErrorKind::OutOfMemory)),
                &running,
                &hotplug,
            );
            let _ = done.send(second.is_err());
        });
        let answered = answered.recv_timeout(Duration::from_secs(5));
        if answered.is_err() {
            running.end();
        }
        assert_eq!(
            answered,
            Ok(true),
            "the spawn's error comes back, the first waited for"
        );
    });
    assert!(ended.load(Ordering::SeqCst), "the first replug is ended");
}

/// A machine whose processor, as it runs, runs a hypervisor of the
/// machine's own is seen to by the processor's own thread at an exit it
/// handles, and kept so: SVM on with nothing nested (an SVM hypervisor
/// between its guest's runs, as kvm_amd is once loaded), and SVM on with its
/// global interrupt flag clear (between its CLGI and its STGI); one whose
/// processor runs none (SVM off) is not.
#[test]
#[ignore = "needs /dev/kvm"]
fn a_processor_holding_a_hypervisor_as_it_runs_is_seen_by_its_thread() {
    const LOOP: u64 = 0x1000;
    const EFER_SVME: u64 = 1 << 12;
    let kvm = Kvm::new().expect("KVM");
    let supported = kvm
        .get_supported_cpuid(kvm_bindings::KVM_MAX_CPUID_ENTRIES)
        .expect("this host's CPUID");
    let svm = supported
        .as_slice()
        .iter()
        .any(|entry| entry.function == 0x8000_0001 && entry.ecx & (1 << 2) != 0);
    if !svm || kvm.check_extension_int(kvm_ioctls::Cap::NestedState) <= 0 {
        println!("virtax-try: this host's KVM gives no SVM: nothing to try here");
        return;
    }
    let seen = |svm: bool, gif_clear: bool| {
        let vm = kvm.create_vm().expect("a VM");
        // SAFETY: an anonymous private mapping of SIZE bytes, unmapped below.
        let memory = unsafe {
            libc::mmap(
                null_mut(),
                SIZE,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        assert_ne!(memory, libc::MAP_FAILED);
        // out 0x80, al; jmp back: an exit to this vmm each turn.
        for (at, byte) in [0xe6u8, 0x80, 0xeb, 0xfc].into_iter().enumerate() {
            // SAFETY: inside the mapping.
            unsafe { memory.cast::<u8>().add(LOOP as usize + at).write(byte) };
        }
        let region = kvm_bindings::kvm_userspace_memory_region {
            slot: 0,
            flags: 0,
            guest_phys_addr: 0,
            memory_size: SIZE as u64,
            userspace_addr: memory as u64,
        };
        // SAFETY: the mapping outlives the VM.
        unsafe { vm.set_user_memory_region(region) }.expect("its memory");
        let vcpu = vm.create_vcpu(0).expect("a processor");
        vcpu.set_cpuid2(&supported).expect("KVM takes it");
        let mut sregs = vcpu.get_sregs().expect("its special registers");
        sregs.cs.base = 0;
        sregs.cs.selector = 0;
        if svm {
            sregs.efer |= EFER_SVME;
        }
        vcpu.set_sregs(&sregs).expect("set");
        let mut regs = vcpu.get_regs().expect("its registers");
        regs.rip = LOOP;
        regs.rflags = 2;
        vcpu.set_regs(&regs).expect("set");
        if gif_clear {
            let mut buffer = kvm_ioctls::KvmNestedStateBuffer::empty();
            let header = buffer.as_mut_bytes();
            header[..8].fill(0);
            header[2..4].copy_from_slice(&1u16.to_le_bytes());
            header[4..8].copy_from_slice(&128u32.to_le_bytes());
            vcpu.set_nested_state(&buffer)
                .expect("its global interrupt flag clear");
        }
        let gate = Arc::new(Gate::new(Wanted::Run, vec![true]));
        let buses = Arc::new(Buses {
            ports: Bus::default(),
            memory: Bus::default(),
            psci: super::super::arch::Psci,
            readonly: Vec::new(),
            hypervisor: super::Hypervisor::new(true, false),
        });
        let (endings, _ended) = tokio::sync::mpsc::unbounded_channel();
        let processors =
            Processors::start(gate, vec![vcpu], Arc::clone(&buses), endings).expect("started");
        let until = std::time::Instant::now() + Duration::from_millis(500);
        while !buses.hypervisor.seen() && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        let seen = buses.hypervisor.seen();
        drop(processors);
        drop(vm);
        // SAFETY: the mapping made above, no VM using it any more.
        unsafe { libc::munmap(memory, SIZE) };
        seen
    };
    assert!(
        !seen(false, false),
        "a processor running none is not seen to"
    );
    assert!(
        seen(true, false),
        "SVM on, nothing nested: its thread sees it at an exit, at once"
    );
    assert!(
        seen(true, true),
        "SVM on, its global interrupt flag clear: seen as well"
    );
}
