use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use kvm_ioctls::VmFd;

use super::bus::{Device, lock};
use super::pci::{Root, slot_bit as bit};

pub const SIZE: u64 = 0x10;
pub const UP: u64 = 0x0;
pub const DOWN: u64 = 0x4;
pub const EJECTED: u64 = 0x8;
pub const EVENTS: u64 = 0xc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Generation = 1,
    Slots = 2,
    Processors = 4,
    Power = 8,
}

#[derive(Default)]
struct Pending {
    up: u32,
    down: u32,
    events: u32,
    ejected: u32,
    /// The slots an unplug waits on: the device the machine lets go of there
    /// is the unplug's to tell, never `late`'s.
    awaited: u32,
}

pub struct Hotplug {
    pending: Mutex<Pending>,
    ejecting: Condvar,
    root: Arc<Mutex<Root>>,
    vm: Arc<VmFd>,
    line: u32,
    /// The line a change of the slots is raised on: `line`, unless the
    /// architecture tells its slots elsewhere (arm64: the guest module's).
    slots_line: u32,
    /// Whether a device the machine does not give up in time is taken away
    /// all the same (x86-64), or kept and the unplug refused (arm64).
    takes_away: bool,
    /// Told of every device the machine lets go of: its kind and name. It
    /// may be one whose unplug this vmm answered Kept, or one asked for in the
    /// vmm the machine was carried on from: either way the machine no longer
    /// has it.
    late: std::sync::OnceLock<LetGoLate>,
}

/// What is told of a device the machine let go of late.
pub type LetGoLate = Arc<dyn Fn(crate::proto::saved::Kind, String) + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ejected {
    ByTheMachine,
    TakenAway,
    /// Not given up in time, and kept: never pulled from under its guest.
    Kept,
}

impl Hotplug {
    pub fn new(root: Arc<Mutex<Root>>, vm: Arc<VmFd>, line: u32) -> Self {
        Self {
            pending: Mutex::new(Pending::default()),
            ejecting: Condvar::new(),
            root,
            vm,
            line,
            slots_line: line,
            takes_away: true,
            late: std::sync::OnceLock::new(),
        }
    }

    /// Has `late` told of each device the machine lets go of.
    pub fn on_let_go_late(&self, late: LetGoLate) {
        let _ = self.late.set(late);
    }

    /// Tells a change of the slots on `line`, and takes a device the machine
    /// does not give up in time away only when `takes_away`.
    #[must_use]
    pub fn slots_on(mut self, line: u32, takes_away: bool) -> Self {
        self.slots_line = line;
        self.takes_away = takes_away;
        self
    }

    /// Notes `event` and raises its line, a new edge for each change.
    pub fn raise(&self, event: Event) -> std::io::Result<()> {
        lock(&self.pending).events |= event as u32;
        let line = match event {
            Event::Slots => self.slots_line,
            Event::Generation | Event::Processors | Event::Power => self.line,
        };
        self.vm.set_irq_line(line, true)?;
        self.vm.set_irq_line(line, false)?;
        Ok(())
    }

    pub fn plugged(&self, slot: usize) -> std::io::Result<()> {
        {
            let mut pending = lock(&self.pending);
            pending.up |= bit(slot);
            pending.ejected &= !bit(slot);
        }
        self.raise(Event::Slots)
    }

    pub fn eject(&self, slot: usize, patience: Duration) -> std::io::Result<Ejected> {
        {
            let mut pending = lock(&self.pending);
            pending.down |= bit(slot);
            pending.awaited |= bit(slot);
        }
        if let Err(error) = self.raise(Event::Slots) {
            lock(&self.pending).awaited &= !bit(slot);
            return Err(error);
        }
        let deadline = Instant::now() + patience;
        let mut pending = lock(&self.pending);
        while pending.ejected & bit(slot) == 0 {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                drop(pending);
                // The root's lock before the slots', as the machine's eject
                // takes them: the machine let go of the device as the wait
                // ended, or it did not and never will in this wait.
                let mut root = lock(&self.root);
                let mut pending = lock(&self.pending);
                pending.awaited &= !bit(slot);
                if pending.ejected & bit(slot) != 0 {
                    pending.ejected &= !bit(slot);
                    return Ok(Ejected::ByTheMachine);
                }
                pending.down &= !bit(slot);
                drop(pending);
                if !self.takes_away {
                    return Ok(Ejected::Kept);
                }
                let taken = root.take_away(slot);
                // Ended once the root's lock is let go: a device's threads
                // end within the vmm's own bound, and nothing of the machine
                // waits on them meanwhile.
                drop(root);
                drop(taken);
                return Ok(Ejected::TakenAway);
            }
            pending = self
                .ejecting
                .wait_timeout(pending, left)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        pending.ejected &= !bit(slot);
        pending.awaited &= !bit(slot);
        Ok(Ejected::ByTheMachine)
    }

    fn take(&self, which: impl FnOnce(&mut Pending) -> &mut u32) -> u32 {
        std::mem::take(which(&mut lock(&self.pending)))
    }

    fn ejected(&self, slots: u32) {
        // Slot 0 holds no device the machine can let go of.
        let slots = slots & !bit(0);
        let removed: Vec<usize> = (0..32).filter(|slot| slots & bit(*slot) != 0).collect();
        let mut late = Vec::new();
        let mut taken = Vec::new();
        {
            let mut root = lock(&self.root);
            // Under the root's lock, as an unplug that stops waiting looks:
            // a device an unplug waits on is that unplug's to tell.
            let awaited = lock(&self.pending).awaited;
            let mut let_go = 0;
            for slot in &removed {
                if let Some(function) = root.ejected(*slot) {
                    tracing::info!(slot, "the machine ejected a device");
                    if awaited & bit(*slot) == 0 {
                        let label = function.label();
                        late.push((label.kind, label.name.clone()));
                    }
                    let_go |= bit(*slot);
                    taken.push(function);
                }
            }
            // Before the root is let go, so that an unplug whose wait ends
            // now finds the device ejected by the machine: only a slot whose
            // device the machine let go of, or one an unplug waits on, so
            // that nothing is left said of a slot no unplug asked about.
            lock(&self.pending).ejected |= let_go | (slots & awaited);
        }
        // Ended once the root's lock is let go (see `eject`).
        drop(taken);
        self.ejecting.notify_all();
        if late.is_empty() {
            return;
        }
        if let Some(told) = self.late.get().cloned() {
            // Off the processor's thread, which wrote EJECTED: what is told
            // may wait on the vmm's orders.
            std::thread::spawn(move || {
                for (kind, name) in late {
                    tracing::info!(device = %name, "the machine let go of a device: it no longer has it");
                    told(kind, name);
                }
            });
        }
    }
}

/// How long an unplug waits for the machine to let the device go: `usual`,
/// unless a test of the vmm's own said otherwise.
pub fn patience(usual: Duration) -> Duration {
    #[cfg(feature = "testing")]
    if let Some(patience) = testing::patience() {
        return patience;
    }
    usual
}

/// For the vmm's own tests: how long an unplug waits for the machine.
#[cfg(feature = "testing")]
pub mod testing {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    static PATIENCE_US: AtomicU64 = AtomicU64::new(0);

    /// An unplug waits `patience` from now on (none: the usual wait).
    pub fn eject_patience(patience: Option<Duration>) {
        let us = patience.map_or(0, |patience| {
            u64::try_from(patience.as_micros())
                .unwrap_or(u64::MAX)
                .max(1)
        });
        PATIENCE_US.store(us, Ordering::SeqCst);
    }

    pub(super) fn patience() -> Option<Duration> {
        match PATIENCE_US.load(Ordering::SeqCst) {
            0 => None,
            us => Some(Duration::from_micros(us)),
        }
    }
}

pub struct Registers(pub Arc<Hotplug>);

impl Device for Registers {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        let value = match offset {
            UP => self.0.take(|pending| &mut pending.up),
            DOWN => self.0.take(|pending| &mut pending.down),
            // A read of EVENTS clears every event's bit, Power and Processors
            // too: on arm64 the guest module alone reads it, and nothing
            // else waits on those bits there.
            EVENTS => self.0.take(|pending| &mut pending.events),
            _ => 0,
        };
        let bytes = value.to_le_bytes();
        for (index, byte) in data.iter_mut().enumerate() {
            *byte = bytes.get(index).copied().unwrap_or(0);
        }
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        if offset == EJECTED {
            let mut bytes = [0; 4];
            for (slot, byte) in bytes.iter_mut().zip(data) {
                *slot = *byte;
            }
            self.0.ejected(u32::from_le_bytes(bytes));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;
    use crate::proto::saved;
    use crate::vm::virtio::Label;

    /// A device that is only its name.
    struct Named(Label);

    impl super::super::pci::Function for Named {
        fn label(&self) -> &Label {
            &self.0
        }
        fn config_read(&mut self, _offset: usize, data: &mut [u8]) {
            data.fill(0);
        }
        fn config_write(&mut self, _offset: usize, _data: &[u8]) {}
        fn bar(&self) -> Option<(u64, u64)> {
            None
        }
        fn bar_read(&mut self, _offset: u64, data: &mut [u8]) {
            data.fill(0);
        }
        fn bar_write(&mut self, _offset: u64, _data: &[u8]) {}
        fn quiesce(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
        fn thaw(&mut self) {}
        fn save(&mut self) -> anyhow::Result<saved::Device> {
            Ok(saved::Device::default())
        }
        fn restore(&mut self, _device: &saved::Device) -> anyhow::Result<()> {
            Ok(())
        }
    }

    /// A device whose ending waits until it is let end, saying meanwhile
    /// that it began ending.
    struct Slow(
        Label,
        Arc<(Mutex<bool>, std::sync::Condvar)>,
        Arc<AtomicBool>,
    );

    impl super::super::pci::Function for Slow {
        fn label(&self) -> &Label {
            &self.0
        }
        fn config_read(&mut self, _offset: usize, data: &mut [u8]) {
            data.fill(0);
        }
        fn config_write(&mut self, _offset: usize, _data: &[u8]) {}
        fn bar(&self) -> Option<(u64, u64)> {
            None
        }
        fn bar_read(&mut self, _offset: u64, data: &mut [u8]) {
            data.fill(0);
        }
        fn bar_write(&mut self, _offset: u64, _data: &[u8]) {}
        fn quiesce(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
        fn thaw(&mut self) {}
        fn save(&mut self) -> anyhow::Result<saved::Device> {
            Ok(saved::Device::default())
        }
        fn restore(&mut self, _device: &saved::Device) -> anyhow::Result<()> {
            Ok(())
        }
    }

    impl Drop for Slow {
        fn drop(&mut self) {
            self.2.store(true, Ordering::SeqCst);
            let (ended, told) = &*self.1;
            let mut ended = ended.lock().unwrap();
            while !*ended {
                ended = told.wait(ended).unwrap();
            }
        }
    }

    /// The machine ejects a device nobody asked it to let go of, and names
    /// slot 0 and an empty slot with it: the device is taken away and told
    /// of, and nothing else. While the device ends, the PCI root's lock is
    /// free: another of the machine's devices is reached meanwhile.
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn an_eject_takes_only_a_device_in_its_slot_and_ends_it_with_the_root_free() {
        let vm = crate::vm::arch::machine_for_tests();
        let root = Arc::new(Mutex::new(Root::new()));
        let hotplug = Arc::new(Hotplug::new(
            root.clone(),
            Arc::new(vm),
            crate::vm::arch::EVENT_INTERRUPT,
        ));
        let told: Arc<Mutex<Vec<String>>> = Arc::default();
        hotplug.on_let_go_late(Arc::new({
            let told = told.clone();
            move |_, name| told.lock().unwrap().push(name)
        }));
        let ending: Arc<(Mutex<bool>, std::sync::Condvar)> = Arc::default();
        let began = Arc::new(AtomicBool::new(false));
        let slot = lock(&root).free().expect("a free slot");
        let label = Label {
            kind: saved::Kind::Block,
            name: String::from("data"),
        };
        assert!(lock(&root).place(slot, Box::new(Slow(label, ending.clone(), began.clone()))));
        let other = lock(&root).free().expect("another free slot");
        assert!(lock(&root).place(other, disk("other")));
        let empty = lock(&root).free().expect("an empty slot");

        let ejecting = std::thread::spawn({
            let hotplug = hotplug.clone();
            move || {
                Registers(hotplug).write(EJECTED, &(bit(slot) | bit(0) | bit(empty)).to_le_bytes());
            }
        });
        let asked = Instant::now();
        while !began.load(Ordering::SeqCst) {
            assert!(asked.elapsed() < Duration::from_secs(5), "the device ends");
            std::thread::sleep(Duration::from_millis(1));
        }
        let reached = (0..2000).find_map(|_| match root.try_lock() {
            Ok(root) => Some(root.slot_of(saved::Kind::Block, "other")),
            Err(_) => {
                std::thread::sleep(Duration::from_millis(1));
                None
            }
        });
        if reached.is_none() {
            *ending.0.lock().unwrap() = true;
            ending.1.notify_all();
        }
        assert_eq!(
            reached,
            Some(Some(other)),
            "the root is reached while the device ends"
        );
        assert!(
            !ejecting.is_finished(),
            "the eject ends its device before it returns"
        );
        *ending.0.lock().unwrap() = true;
        ending.1.notify_all();
        ejecting.join().unwrap();

        assert_eq!(lock(&root).slot_of(saved::Kind::Block, "data"), None);
        assert_eq!(
            lock(&root).slot_of(saved::Kind::Block, "other"),
            Some(other)
        );
        let asked = Instant::now();
        while told.lock().unwrap().is_empty() && asked.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            *told.lock().unwrap(),
            vec![String::from("data")],
            "only the device in its slot is told of"
        );
    }

    /// A machine's root and hotplug, and what it tells as let go late.
    struct Bench {
        root: Arc<Mutex<Root>>,
        hotplug: Arc<Hotplug>,
        told: Arc<Mutex<Vec<String>>>,
    }

    fn with_late() -> Bench {
        let vm = crate::vm::arch::machine_for_tests();
        let root = Arc::new(Mutex::new(Root::new()));
        let hotplug = Arc::new(Hotplug::new(
            root.clone(),
            Arc::new(vm),
            crate::vm::arch::EVENT_INTERRUPT,
        ));
        let told: Arc<Mutex<Vec<String>>> = Arc::default();
        hotplug.on_let_go_late(Arc::new({
            let told = told.clone();
            move |_, name| told.lock().unwrap().push(name)
        }));
        Bench {
            root,
            hotplug,
            told,
        }
    }

    /// An unplug waits for the machine to let its device go, and it does:
    /// the device is that unplug's to tell, and nothing is told of it as let
    /// go late, which, coming after the unplug, would forget a device of the
    /// same name plugged in the meantime.
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn a_device_an_unplug_waits_on_is_told_by_that_unplug_alone() {
        let Bench {
            root,
            hotplug,
            told,
        } = with_late();
        let slot = lock(&root).free().expect("a free slot");
        assert!(lock(&root).place(slot, disk("data")));
        let waiting = std::thread::spawn({
            let hotplug = hotplug.clone();
            move || hotplug.eject(slot, Duration::from_secs(5))
        });
        let asked = Instant::now();
        while lock(&hotplug.pending).down & bit(slot) == 0 {
            assert!(asked.elapsed() < Duration::from_secs(5), "the unplug asks");
            std::thread::sleep(Duration::from_millis(1));
        }
        Registers(hotplug.clone()).write(EJECTED, &bit(slot).to_le_bytes());
        assert_eq!(
            waiting.join().unwrap().expect("ejected"),
            Ejected::ByTheMachine
        );
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(
            *told.lock().unwrap(),
            Vec::<String>::new(),
            "nothing is told as let go late"
        );
        assert_eq!(lock(&root).slot_of(saved::Kind::Block, "data"), None);
    }

    /// The machine lets go of a device just as its unplug stops waiting and
    /// takes it away: the slot is empty already, and it is free again, never
    /// owed an eject the machine has made and will not make again.
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn a_device_let_go_as_its_unplug_stops_waiting_leaves_its_slot_free() {
        let Bench { root, hotplug, .. } = with_late();
        let slot = lock(&root).free().expect("a free slot");
        assert!(lock(&root).place(slot, disk("data")));
        let mut held = lock(&root);
        let waiting = std::thread::spawn({
            let hotplug = hotplug.clone();
            move || hotplug.eject(slot, Duration::from_millis(50))
        });
        // The unplug's wait ends while the root is held: it waits for it.
        std::thread::sleep(Duration::from_millis(300));
        assert!(!waiting.is_finished(), "the unplug waits for the root");
        // The machine's eject reaches the root first and the device leaves.
        assert!(held.ejected(slot).is_some(), "the device leaves its slot");
        drop(held);
        let answer = waiting.join().unwrap().expect("an answer");
        assert_ne!(answer, Ejected::Kept);
        assert_eq!(
            lock(&root).owed(),
            Vec::<u32>::new(),
            "no eject is owed for a slot the machine let go of"
        );
    }

    fn disk(name: &str) -> Box<dyn super::super::pci::Function> {
        Box::new(Named(Label {
            kind: saved::Kind::Block,
            name: name.to_owned(),
        }))
    }

    /// A disk taken away after the machine was given its patience to let go
    /// of it, and a disk of the same name plugged again at once, as a detach
    /// and an attach of the same name are: the machine, slow to let go, has
    /// read that the slot goes and ejects it late. The new disk is never put
    /// where the machine's driver of the old one may still reach, and that
    /// late eject never takes it away.
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn a_disk_plugged_again_by_the_same_name_is_neither_put_where_the_old_one_was_let_go_late_nor_ejected_with_it()
     {
        let vm = crate::vm::arch::machine_for_tests();
        let root = Arc::new(Mutex::new(Root::new()));
        let hotplug = Arc::new(Hotplug::new(
            root.clone(),
            Arc::new(vm),
            crate::vm::arch::EVENT_INTERRUPT,
        ));
        let mut registers = Registers(hotplug.clone());
        let old = lock(&root).free().expect("a free slot");
        assert!(lock(&root).place(old, disk("data")));
        hotplug.plugged(old).expect("raised");
        let mut read = [0u8; 4];
        registers.read(UP, &mut read);

        let going = std::thread::spawn({
            let hotplug = hotplug.clone();
            move || hotplug.eject(old, Duration::from_millis(200))
        });
        let asked = Instant::now();
        loop {
            registers.read(DOWN, &mut read);
            if u32::from_le_bytes(read) & bit(old) != 0 {
                break;
            }
            assert!(
                asked.elapsed() < Duration::from_secs(5),
                "the machine is never asked to let go"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(going.join().unwrap().expect("ejected"), Ejected::TakenAway);

        let again = lock(&root).free().expect("a free slot");
        assert!(lock(&root).place(again, disk("data")));
        hotplug.plugged(again).expect("raised");
        registers.write(EJECTED, &bit(old).to_le_bytes());
        assert_eq!(
            lock(&root).slot_of(saved::Kind::Block, "data"),
            Some(again),
            "the machine's late eject of the old disk takes the new one away"
        );
        assert_ne!(
            again, old,
            "the new disk is put in the slot, and so behind the window, the machine's driver of the old one has not let go of"
        );
    }

    #[test]
    fn a_slot_is_one_bit() {
        assert_eq!(bit(0), 1);
        assert_eq!(bit(5), 32);
        assert_eq!(bit(31), 1 << 31);
        assert_eq!(bit(32), 0);
    }

    /// A hotplug that keeps a device the machine does not give up in time
    /// (arm64's): the unplug says Kept, the device stays in its slot, and the
    /// slot is no longer asked to go.
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn a_device_not_given_up_in_time_is_kept_where_the_hotplug_never_takes_away() {
        let vm = crate::vm::arch::machine_for_tests();
        let root = Arc::new(Mutex::new(Root::new()));
        let hotplug = Arc::new(
            Hotplug::new(root.clone(), Arc::new(vm), crate::vm::arch::EVENT_INTERRUPT)
                .slots_on(crate::vm::arch::EVENT_INTERRUPT, false),
        );
        let slot = lock(&root).free().expect("a free slot");
        assert!(lock(&root).place(slot, disk("data")));
        hotplug.plugged(slot).expect("raised");
        assert_eq!(
            hotplug
                .eject(slot, Duration::from_millis(100))
                .expect("asked"),
            Ejected::Kept
        );
        assert_eq!(
            lock(&root).slot_of(saved::Kind::Block, "data"),
            Some(slot),
            "the device stays where the machine's driver has it"
        );
        let mut read = [0u8; 4];
        Registers(hotplug.clone()).read(DOWN, &mut read);
        assert_eq!(
            u32::from_le_bytes(read) & bit(slot),
            0,
            "the slot is no longer asked to go"
        );
    }

    /// A machine carried on lets go of a device whose unplug was asked in the
    /// vmm before: in this vmm an eject never asked. What is told hears of it
    /// all the same, so that the vmm's record lets the device go.
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn an_eject_this_vmm_never_asked_for_is_told() {
        let vm = crate::vm::arch::machine_for_tests();
        let root = Arc::new(Mutex::new(Root::new()));
        let hotplug = Arc::new(Hotplug::new(
            root.clone(),
            Arc::new(vm),
            crate::vm::arch::EVENT_INTERRUPT,
        ));
        let (telling, told) = std::sync::mpsc::channel();
        hotplug.on_let_go_late(Arc::new(move |kind, name| {
            let _ = telling.send((kind, name));
        }));
        let slot = lock(&root).free().expect("a free slot");
        assert!(lock(&root).place(slot, disk("data")));
        Registers(hotplug.clone()).write(EJECTED, &bit(slot).to_le_bytes());
        assert_eq!(
            told.recv_timeout(Duration::from_secs(5)).expect("told"),
            (saved::Kind::Block, "data".to_owned())
        );
        assert_eq!(
            lock(&root).slot_of(saved::Kind::Block, "data"),
            None,
            "off the bus"
        );
    }

    /// The machine ejects its boot block, its vsock and a data block, and
    /// names an empty slot with them: only the data block goes, and nothing
    /// is said of the empty slot, which a later unplug there must wait on.
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn the_machine_lets_go_only_of_its_other_blocks_and_nets() {
        let vm = crate::vm::arch::machine_for_tests();
        let root = Arc::new(Mutex::new(Root::new()));
        lock(&root).boots_from("boot");
        let hotplug = Arc::new(Hotplug::new(
            root.clone(),
            Arc::new(vm),
            crate::vm::arch::EVENT_INTERRUPT,
        ));
        let mut slots = Vec::new();
        for device in [
            disk("boot"),
            Box::new(Named(Label {
                kind: saved::Kind::Vsock,
                name: String::from("vsock"),
            })) as Box<dyn super::super::pci::Function>,
            disk("data"),
        ] {
            let slot = lock(&root).free().expect("a free slot");
            assert!(lock(&root).place(slot, device));
            slots.push(slot);
        }
        let empty = lock(&root).free().expect("an empty slot");
        let written = slots
            .iter()
            .fold(bit(empty), |bits, slot| bits | bit(*slot));
        Registers(hotplug.clone()).write(EJECTED, &written.to_le_bytes());
        let root = lock(&root);
        assert_eq!(root.slot_of(saved::Kind::Block, "boot"), Some(slots[0]));
        assert_eq!(root.slot_of(saved::Kind::Vsock, "vsock"), Some(slots[1]));
        assert_eq!(
            root.slot_of(saved::Kind::Block, "data"),
            None,
            "the data block went"
        );
        drop(root);
        let said = lock(&hotplug.pending).ejected;
        assert_eq!(
            said,
            bit(slots[2]),
            "only the data block's slot is said ejected"
        );
    }
}
