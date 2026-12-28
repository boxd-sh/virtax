use anyhow::Context;
use kvm_bindings::{
    CpuId, KVM_IRQCHIP_IOAPIC, KVM_IRQCHIP_PIC_MASTER, KVM_IRQCHIP_PIC_SLAVE,
    KVM_MAX_CPUID_ENTRIES, Msrs, kvm_clock_data, kvm_cpuid_entry2, kvm_irqchip, kvm_msr_entry,
    kvm_vcpu_events, kvm_xsave,
};
use kvm_ioctls::{Cap, Kvm, VcpuFd, VmFd};
use zerocopy::{FromBytes, Immutable, IntoBytes};

use super::cpu;
use super::shown::Shown;
use crate::proto::saved;

const CHUNK: usize = 128;
const TSC: u32 = 0x10;
const TSC_DEADLINE: u32 = 0x6e0;
const CHIPS: [u32; 3] = [
    KVM_IRQCHIP_PIC_MASTER,
    KVM_IRQCHIP_PIC_SLAVE,
    KVM_IRQCHIP_IOAPIC,
];

fn bytes<T: IntoBytes + Immutable>(value: &T) -> Vec<u8> {
    value.as_bytes().to_vec()
}

fn read<T: FromBytes>(bytes: &[u8], what: &str) -> anyhow::Result<T> {
    T::read_from_bytes(bytes).map_err(|_| {
        anyhow::anyhow!(
            "the saved {what} has {} bytes where this vmm keeps {}",
            bytes.len(),
            size_of::<T>()
        )
    })
}

pub struct Host {
    msrs: Vec<u32>,
    cpuid: CpuId,
}

impl Host {
    pub fn new(kvm: &Kvm) -> anyhow::Result<Self> {
        let msrs = kvm
            .get_msr_index_list()
            .context("cannot list the processor's MSRs")?
            .as_slice()
            .to_vec();
        let cpuid = kvm.get_supported_cpuid(KVM_MAX_CPUID_ENTRIES)?;
        let xsave = kvm.check_extension_int(Cap::Xsave2);
        anyhow::ensure!(
            usize::try_from(xsave).unwrap_or(0) <= size_of::<kvm_xsave>(),
            "the processor's XSAVE area of {xsave} bytes is larger than this vmm keeps"
        );
        Ok(Self { msrs, cpuid })
    }
}

/// The MSRs this host's KVM takes: those a machine's state carries can be set
/// back here only when each is among them.
pub fn msrs_here() -> anyhow::Result<Vec<u32>> {
    Ok(Kvm::new()?
        .get_msr_index_list()
        .context("cannot list the processor's MSRs")?
        .as_slice()
        .to_vec())
}

/// The MSRs a machine's state carries when it is saved on this host: those
/// its KVM lists that a processor shown all this host has can be read. Read
/// once, on a processor of a machine of its own; none when that fails, and
/// then nothing is compared before a move.
pub fn msrs_carried() -> Vec<u32> {
    static CARRIED: std::sync::OnceLock<Vec<u32>> = std::sync::OnceLock::new();
    CARRIED
        .get_or_init(|| match read_carried() {
            Ok(carried) => carried,
            Err(error) => {
                tracing::warn!("the MSRs a machine's state carries here are not known, and are not compared before a move: {error:#}");
                Vec::new()
            }
        })
        .clone()
}

fn read_carried() -> anyhow::Result<Vec<u32>> {
    let kvm = Kvm::new()?;
    let host = Host::new(&kvm)?;
    let vm = kvm.create_vm()?;
    vm.create_irq_chip()?;
    let vcpu = vm.create_vcpu(0)?;
    vcpu.set_cpuid2(&host.cpuid)?;
    Ok(read_msrs(&vcpu, &host.msrs)?
        .into_iter()
        .map(|entry| entry.index)
        .collect())
}

fn read_msrs(vcpu: &VcpuFd, indices: &[u32]) -> anyhow::Result<Vec<kvm_msr_entry>> {
    let mut read = Vec::with_capacity(indices.len());
    let mut rest = indices;
    while !rest.is_empty() {
        let chunk = &rest[..rest.len().min(CHUNK)];
        let entries: Vec<_> = chunk
            .iter()
            .map(|&index| kvm_msr_entry {
                index,
                ..Default::default()
            })
            .collect();
        let mut msrs =
            Msrs::from_entries(&entries).map_err(|error| anyhow::anyhow!("{error:?}"))?;
        let count = vcpu.get_msrs(&mut msrs)?.min(chunk.len());
        read.extend_from_slice(&msrs.as_slice()[..count]);
        rest = &rest[count..];
        if count < chunk.len() {
            rest = &rest[1..];
        }
    }
    Ok(read)
}

pub fn save_processor(vcpu: &VcpuFd, host: &Host) -> anyhow::Result<saved::Processor> {
    let mut last = std::time::Instant::now();
    let mut took = Vec::with_capacity(11);
    let mut step = |name: &'static str| {
        took.push(format!("{name}={}", last.elapsed().as_micros()));
        last = std::time::Instant::now();
    };
    let mp_state = vcpu.get_mp_state()?;
    step("mp_state");
    let regs = vcpu.get_regs()?;
    step("regs");
    let sregs = vcpu.get_sregs()?;
    step("sregs");
    let xsave = vcpu.get_xsave()?;
    step("xsave");
    let xcrs = vcpu.get_xcrs()?;
    step("xcrs");
    let debug_regs = vcpu.get_debug_regs()?;
    step("debug_regs");
    let lapic = vcpu.get_lapic()?;
    step("lapic");
    let tsc_khz = vcpu.get_tsc_khz().unwrap_or(0);
    step("tsc_khz");
    let cpuid = vcpu.get_cpuid2(KVM_MAX_CPUID_ENTRIES)?;
    step("cpuid");
    let msrs = read_msrs(vcpu, &host.msrs)?;
    step("msrs");
    let mut events = vcpu.get_vcpu_events()?;
    nmi_cut_short(&mut events);
    step("events");
    tracing::debug!(
        steps_us = took.join(" "),
        msrs = msrs.len(),
        "a processor's state is read"
    );
    Ok(saved::Processor {
        cpuid: cpuid.as_slice().iter().map(bytes).collect(),
        mp_state: bytes(&mp_state),
        regs: bytes(&regs),
        sregs: bytes(&sregs),
        xsave: bytes(&xsave),
        xcrs: bytes(&xcrs),
        debug_regs: bytes(&debug_regs),
        lapic: bytes(&lapic),
        msrs: msrs
            .iter()
            .map(|entry| saved::Msr {
                index: entry.index,
                data: entry.data,
            })
            .collect(),
        events: bytes(&events),
        tsc_khz,
        registers: Vec::new(),
    })
}

fn entries(saved: &saved::Processor) -> anyhow::Result<Vec<kvm_cpuid_entry2>> {
    saved
        .cpuid
        .iter()
        .map(|entry| read::<kvm_cpuid_entry2>(entry, "CPUID entry"))
        .collect()
}

/// What the machine whose processors are `saved` was shown, by any of them,
/// kept by it for life: on whichever host it is restored, it is shown this
/// again, and the restore asks the host for no more than this.
pub fn shown_saved<'a>(
    saved: impl IntoIterator<Item = &'a saved::Processor>,
) -> anyhow::Result<Shown> {
    let mut all = Vec::new();
    for processor in saved {
        all.extend(entries(processor)?);
    }
    Ok(Shown::of_machine(&all))
}

/// What a machine started here with `count` processors is shown.
pub fn shown_here(kvm: &Kvm, count: u8) -> anyhow::Result<Shown> {
    Ok(Shown::of_machine(
        cpu::cpuid(kvm, 0, u32::from(count))?.as_slice(),
    ))
}

/// The CPUID of processor `id` of `count` of the machine whose processor 0
/// is `first`: what `first` shows it, wherever it now runs.
fn placed_as(first: &saved::Processor, id: u8, count: u8) -> anyhow::Result<CpuId> {
    let mut entries = entries(first)?;
    cpu::place(&mut entries, u32::from(id), u32::from(count));
    CpuId::from_entries(&entries).map_err(|error| anyhow::anyhow!("{error:?}"))
}

/// Sets processor `id` of `count`, which the saved state does not hold, to
/// show the machine what `first`, its processor 0, shows it, so that it
/// shows no more when it is plugged in on a host that has more.
pub fn processor_as(
    vcpu: &VcpuFd,
    first: &saved::Processor,
    id: u8,
    count: u8,
) -> anyhow::Result<()> {
    vcpu.set_cpuid2(&placed_as(first, id, count)?)
        .context("this host does not take the machine's CPUID")?;
    count_as(vcpu, first)?;
    cpu::msrs(vcpu)?;
    cpu::local_interrupts(vcpu)
}

/// The rate, in kHz, at which a processor of the machine whose processor
/// was saved counting at `saved` is set to count, here where it would count
/// at `here`: none when it already counts so, or when the state is of a vmm
/// that did not keep it.
fn rate(saved: u32, here: Option<u32>) -> Option<u32> {
    (saved != 0 && here != Some(saved)).then_some(saved)
}

/// Sets `vcpu` to count time at the rate `saved` was saved counting at.
fn count_as(vcpu: &VcpuFd, saved: &saved::Processor) -> anyhow::Result<()> {
    if let Some(khz) = rate(saved.tsc_khz, vcpu.get_tsc_khz().ok()) {
        vcpu.set_tsc_khz(khz)
            .with_context(|| format!("this host cannot run the machine's clock at {khz} kHz"))?;
    }
    Ok(())
}

fn check_features(saved: &[kvm_cpuid_entry2], host: &CpuId) -> anyhow::Result<()> {
    let missing = Shown::of_machine(saved).lacks(&Shown::of_host(host));
    anyhow::ensure!(
        missing.is_empty(),
        "this host's processor lacks features the machine uses: {}",
        missing.join(", ")
    );
    Ok(())
}

/// An NMI whose delivery an exit cut short, as KVM keeps it itself
/// (`__vmx_complete_interrupts`, `svm_complete_interrupts`): injected, with
/// NMIs no longer blocked, as VM entry asks of an NMI injected. A hypervisor
/// under KVM may tell such an exit as one cut short in the delivery of an
/// exception of the NMI's vector, which KVM then reads back as that
/// exception and refuses to be set (KVM_SET_VCPU_EVENTS takes no exception
/// of vector 2): such events are made the NMI's where they are read, and
/// where a state an earlier vmm kept so is restored.
pub(super) fn nmi_cut_short(events: &mut kvm_vcpu_events) {
    if (events.exception.injected == 0 && events.exception.pending == 0)
        || events.exception.nr != NMI_VECTOR
    {
        return;
    }
    events.exception = Default::default();
    events.exception_has_payload = 0;
    events.exception_payload = 0;
    events.nmi.injected = 1;
    events.nmi.masked = 0;
}

const NMI_VECTOR: u8 = 2;

pub fn restore_processor(
    vcpu: &VcpuFd,
    saved: &saved::Processor,
    host: &Host,
) -> anyhow::Result<()> {
    let entries = entries(saved)?;
    check_features(&entries, &host.cpuid)?;
    let cpuid = CpuId::from_entries(&entries).map_err(|error| anyhow::anyhow!("{error:?}"))?;
    vcpu.set_cpuid2(&cpuid)
        .context("this host does not take the machine's CPUID")?;
    count_as(vcpu, saved)?;
    vcpu.set_regs(&read(&saved.regs, "registers")?)
        .context("this host does not take the machine's registers")?;
    vcpu.set_sregs(&read(&saved.sregs, "special registers")?)
        .context("this host does not take the machine's special registers")?;
    // After the special registers: KVM makes a bootstrap processor at the
    // reset vector runnable as they are set, whatever state it was given.
    vcpu.set_mp_state(read(&saved.mp_state, "processor state")?)
        .context("this host does not take the machine's processor state")?;
    let xsave: kvm_xsave = read(&saved.xsave, "XSAVE area")?;
    // SAFETY: the area is a whole kvm_xsave, the size KVM_SET_XSAVE reads.
    unsafe { vcpu.set_xsave(&xsave) }
        .context("this host does not take the machine's XSAVE area")?;
    vcpu.set_xcrs(&read(&saved.xcrs, "extended control registers")?)
        .context("this host does not take the machine's extended control registers")?;
    vcpu.set_debug_regs(&read(&saved.debug_regs, "debug registers")?)
        .context("this host does not take the machine's debug registers")?;
    vcpu.set_lapic(&read(&saved.lapic, "local APIC")?)
        .context("this host does not take the machine's local APIC")?;
    let mut msrs: Vec<_> = saved
        .msrs
        .iter()
        .map(|msr| kvm_msr_entry {
            index: msr.index,
            data: msr.data,
            ..Default::default()
        })
        .collect();
    msrs.sort_by_key(|entry| match entry.index {
        TSC => 0,
        TSC_DEADLINE => 2,
        _ => 1,
    });
    for chunk in msrs.chunks(CHUNK) {
        let wrapped = Msrs::from_entries(chunk).map_err(|error| anyhow::anyhow!("{error:?}"))?;
        let written = vcpu
            .set_msrs(&wrapped)
            .context("this host does not take the machine's MSRs")?;
        if let Some(refused) = chunk.get(written) {
            anyhow::bail!(
                "this host does not take the machine's MSR {:#x}",
                refused.index
            );
        }
    }
    let mut events: kvm_vcpu_events = read(&saved.events, "pending events")?;
    nmi_cut_short(&mut events);
    vcpu.set_vcpu_events(&events)
        .context("this host does not take the machine's pending events")?;
    Ok(())
}

/// What a machine counts its time by, read when its processors are held
/// still: the clock KVM gives it (kvm-clock), and each processor's TSC, the
/// offset KVM adds to the host's to make it, and its TSC deadline. The
/// guest's clock and timers are made of these, whichever of kvm-clock and
/// the TSC its kernel reads. Put back at the resume (`run_on`), they leave
/// the time it was held out, as a restore does for a hibernation; put back
/// before a save while held, they leave it out of the state saved too.
pub struct Still {
    clock: kvm_clock_data,
    processors: Vec<Held>,
}

/// KVM_VCPU_TSC_OFFSET is in every KVM since Linux 5.16, and the host
/// module takes no kernel before 6.17, so a host virtax runs on has it: a
/// processor without it is an error, and the machine counts the pause.
struct Held {
    tsc: u64,
    deadline: u64,
    offset: u64,
}

/// KVM_SET_DEVICE_ATTR and KVM_GET_DEVICE_ATTR, each _IOW(KVMIO, 0xe1 and
/// 0xe2, struct kvm_device_attr): on a vcpu they set and read its TSC offset
/// (KVM_VCPU_TSC_CTRL, KVM_VCPU_TSC_OFFSET), which kvm-ioctls gives on arm64
/// only. A write of the TSC itself, as a restore does, is no use on a
/// machine that ran on: KVM takes a value within a second of the TSC it
/// expects for the processors' own and keeps their offset.
const SET_DEVICE_ATTR: libc::c_ulong = 0x4018_aee1;
const GET_DEVICE_ATTR: libc::c_ulong = 0x4018_aee2;

fn tsc_offset(vcpu: &VcpuFd, request: libc::c_ulong, offset: &mut u64) -> std::io::Result<()> {
    let attr = kvm_bindings::kvm_device_attr {
        flags: 0,
        group: kvm_bindings::KVM_VCPU_TSC_CTRL,
        attr: u64::from(kvm_bindings::KVM_VCPU_TSC_OFFSET),
        addr: std::ptr::from_mut(offset) as u64,
    };
    // SAFETY: the attribute names a u64 that outlives the call, which KVM
    // reads or writes and nothing else.
    let done = unsafe {
        libc::ioctl(
            std::os::fd::AsRawFd::as_raw_fd(vcpu),
            request,
            &raw const attr,
        )
    };
    if done < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn tsc_and_deadline(vcpu: &VcpuFd) -> anyhow::Result<(u64, u64)> {
    let mut msrs = Msrs::from_entries(&[
        kvm_msr_entry {
            index: TSC,
            ..Default::default()
        },
        kvm_msr_entry {
            index: TSC_DEADLINE,
            ..Default::default()
        },
    ])
    .map_err(|error| anyhow::anyhow!("{error:?}"))?;
    let read = vcpu
        .get_msrs(&mut msrs)
        .context("cannot read a processor's TSC")?;
    anyhow::ensure!(read == 2, "a processor's TSC reads {read} of its 2 MSRs");
    let entries = msrs.as_slice();
    Ok((entries[0].data, entries[1].data))
}

pub fn still(vm: &VmFd, vcpus: &[&VcpuFd]) -> anyhow::Result<Still> {
    let clock = vm.get_clock().context("cannot read the machine's clock")?;
    let processors = vcpus
        .iter()
        .map(|vcpu| {
            let mut offset = 0;
            tsc_offset(vcpu, GET_DEVICE_ATTR, &mut offset)
                .context("cannot read a processor's TSC offset")?;
            let (tsc, deadline) = tsc_and_deadline(vcpu)?;
            Ok(Held {
                tsc,
                deadline,
                offset,
            })
        })
        .collect::<anyhow::Result<_>>()?;
    Ok(Still { clock, processors })
}

/// Puts the clocks `still` read back: each processor's TSC offset less what
/// the first processor's TSC ran since (one amount for all, so that
/// processors that were in step stay in step, as KVM's own clock asks),
/// then each one's deadline, which KVM arms again from the TSC as it is
/// now, then the clock KVM gives the machine, as a restore sets it.
pub fn run_on(vm: &VmFd, vcpus: &[&VcpuFd], still: &Still) -> anyhow::Result<()> {
    if let (Some(first), Some(held)) = (vcpus.first(), still.processors.first()) {
        let (now, _) = tsc_and_deadline(first)?;
        let ran = now.wrapping_sub(held.tsc);
        for (vcpu, held) in vcpus.iter().zip(&still.processors) {
            let mut offset = held.offset.wrapping_sub(ran);
            tsc_offset(vcpu, SET_DEVICE_ATTR, &mut offset)
                .context("cannot set a processor's TSC back")?;
        }
    }
    // Only a TSC-deadline timer is carried so: its deadline is a TSC value,
    // which goes back with the TSC. A guest on the local APIC's one-shot or
    // periodic mode has its timer counted in the host's time by KVM: it runs
    // on through the pause and fires at the resume. Our guest's kernel takes
    // the deadline mode, which the vmm offers every machine (`cpu::place`).
    for (vcpu, held) in vcpus.iter().zip(&still.processors) {
        let msrs = Msrs::from_entries(&[kvm_msr_entry {
            index: TSC_DEADLINE,
            data: held.deadline,
            ..Default::default()
        }])
        .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        let written = vcpu
            .set_msrs(&msrs)
            .context("cannot set a processor's TSC deadline back")?;
        anyhow::ensure!(
            written == 1,
            "a processor does not take its TSC deadline back"
        );
    }
    let mut clock = still.clock;
    clock.flags = 0;
    vm.set_clock(&clock)
        .context("cannot set the machine's clock back")?;
    Ok(())
}

/// The interrupt controllers, read before the processors (see `save_chips`).
pub struct Early(Vec<Vec<u8>>);

pub fn chips_early(vm: &VmFd, _irqchip: &super::Irqchip) -> anyhow::Result<Early> {
    let irqchips = CHIPS
        .iter()
        .map(|&chip_id| {
            let mut chip = kvm_irqchip {
                chip_id,
                ..Default::default()
            };
            vm.get_irqchip(&mut chip)?;
            Ok(bytes(&chip))
        })
        .collect::<anyhow::Result<_>>()?;
    Ok(Early(irqchips))
}

/// The machine's chips: its interrupt controllers as `early` read them,
/// before the processors, and its clock now.
pub fn save_chips(
    vm: &VmFd,
    _irqchip: &super::Irqchip,
    early: Early,
) -> anyhow::Result<saved::Chips> {
    let clock = vm.get_clock()?;
    Ok(saved::Chips {
        clock: bytes(&clock),
        irqchips: early.0,
        gic: Vec::new(),
        interrupt_controller: saved::InterruptController::GicV3.into(),
    })
}

pub fn restore_chips(
    vm: &VmFd,
    _irqchip: &super::Irqchip,
    saved: &saved::Chips,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        saved.irqchips.len() == CHIPS.len(),
        "the state has {} interrupt controllers where a machine has {}",
        saved.irqchips.len(),
        CHIPS.len()
    );
    for (chip, &chip_id) in saved.irqchips.iter().zip(&CHIPS) {
        let chip: kvm_irqchip = read(chip, "interrupt controller")?;
        anyhow::ensure!(
            chip.chip_id == chip_id,
            "the state's interrupt controllers are out of order"
        );
        vm.set_irqchip(&chip)?;
    }
    let mut clock: kvm_clock_data = read(&saved.clock, "clock")?;
    clock.flags = 0;
    vm.set_clock(&clock)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(function: u32, ecx: u32, edx: u32) -> kvm_cpuid_entry2 {
        kvm_cpuid_entry2 {
            function,
            ecx,
            edx,
            ..Default::default()
        }
    }

    #[test]
    fn a_feature_the_host_lacks_keeps_the_machine_from_carrying_on() {
        let host = CpuId::from_entries(&[entry(1, 0b0110, 0)]).expect("a CPUID fits");
        assert!(check_features(&[entry(1, 0b0010, 0)], &host).is_ok());
        let refused =
            check_features(&[entry(1, 0b1010, 0)], &host).expect_err("the host lacks bit 3");
        assert!(refused.to_string().contains("0x8"), "{refused}");
    }

    #[test]
    fn a_machine_restored_keeps_what_it_was_shown_where_it_started_not_what_this_host_shows() {
        let older = [entry(1, 0b0010, 0)];
        let saved = saved::Processor {
            cpuid: older.iter().map(bytes).collect(),
            ..Default::default()
        };
        let host = CpuId::from_entries(&[entry(1, 0b0110, 0b1)]).expect("a CPUID fits");
        let kept = shown_saved([&saved]).expect("its CPUID reads");
        assert_eq!(kept, Shown::of_machine(&older));
        assert_ne!(kept, Shown::of_machine(host.as_slice()));
        assert!(kept.lacks(&Shown::of_host(&host)).is_empty());
    }

    /// A machine started on this vmm, as KVM lists leaf 0xb (its first
    /// level alone), and carried to a worker of the build before (the mixed
    /// window of a roll): there it is restored from its saved entries and
    /// a processor it is given is placed from processor 0's, by the same
    /// `placed_as` and `place` the build before has. It keeps its levels:
    /// one package of as many cores as processors, a thread each.
    #[test]
    fn a_machine_started_here_and_carried_to_the_build_before_keeps_its_levels_and_gives_a_processor_them()
     {
        let supported = [
            entry(1, 0, 0),
            kvm_cpuid_entry2 {
                function: 0xb,
                flags: 1,
                ..Default::default()
            },
        ];
        let first = saved::Processor {
            cpuid: cpu::shown(&supported, 0, 4).iter().map(bytes).collect(),
            ..Default::default()
        };
        let restored = entries(&first).expect("its CPUID reads");
        let levels = |entries: &[kvm_cpuid_entry2]| {
            let mut levels: Vec<_> = entries
                .iter()
                .filter(|entry| entry.function == 0xb)
                .map(|entry| {
                    (
                        entry.index,
                        entry.eax,
                        entry.ebx,
                        entry.ecx >> 8 & 0xff,
                        entry.edx,
                    )
                })
                .collect();
            levels.sort_unstable();
            levels
        };
        assert_eq!(
            levels(&restored),
            vec![(0, 0, 1, 1, 0), (1, 2, 4, 2, 0), (2, 0, 0, 0, 0)],
            "processor 0 is restored with its three levels"
        );
        for (id, count) in [(3, 4), (7, 8)] {
            let given = placed_as(&first, id, count).expect("its CPUID reads");
            assert_eq!(
                levels(given.as_slice()),
                vec![
                    (0, 0, 1, 1, u32::from(id)),
                    (
                        1,
                        cpu::width(u32::from(count)),
                        u32::from(count),
                        2,
                        u32::from(id)
                    ),
                    (2, 0, 0, 0, u32::from(id)),
                ],
                "processor {id} of {count}, given after the move, is a core of the one package"
            );
        }
    }

    #[test]
    fn a_processor_given_after_a_restore_shows_what_processor_0_was_shown_not_what_this_host_shows()
    {
        let older = [
            kvm_cpuid_entry2 {
                function: 1,
                ebx: 2 << 16,
                ecx: 0b0010,
                ..Default::default()
            },
            kvm_cpuid_entry2 {
                function: 0xb,
                index: 1,
                ..Default::default()
            },
        ];
        let first = saved::Processor {
            cpuid: older.iter().map(bytes).collect(),
            ..Default::default()
        };
        let host = CpuId::from_entries(&[entry(1, 0b0110, 0b1)]).expect("a CPUID fits");
        let given = placed_as(&first, 1, 2).expect("its CPUID reads");
        let shown = Shown::of_machine(given.as_slice());
        assert_eq!(shown, shown_saved([&first]).expect("its CPUID reads"));
        assert_ne!(shown, Shown::of_machine(host.as_slice()));
        let leaf = |function| {
            given
                .as_slice()
                .iter()
                .find(|entry| entry.function == function)
                .copied()
                .expect("the leaf is kept")
        };
        assert_eq!(leaf(1).ebx >> 24, 1);
        assert_eq!(leaf(0xb).edx, 1);
    }

    #[test]
    fn a_processor_given_after_a_restore_counts_time_at_processor_0_s_saved_rate_not_this_host_s() {
        let first = saved::Processor {
            tsc_khz: 2_100_000,
            ..Default::default()
        };
        let other_host = Some(3_000_000);
        assert_eq!(rate(first.tsc_khz, other_host), Some(2_100_000));
        assert_eq!(
            rate(first.tsc_khz, Some(2_100_000)),
            None,
            "a host that counts so already is left as it is"
        );
        assert_eq!(
            rate(0, other_host),
            None,
            "a state of a vmm that kept no rate leaves the host's"
        );
    }

    /// An NMI that KVM reads back as an exception of its vector, injected or
    /// pending, is made the NMI injected with NMIs no longer blocked; any
    /// other exception, and events with none, are left as they are.
    #[test]
    fn an_nmi_read_as_its_vector_s_exception_is_made_the_nmi_injected() {
        let mut events = kvm_vcpu_events::default();
        events.exception.injected = 1;
        events.exception.nr = 2;
        events.nmi.masked = 1;
        events.nmi.pending = 1;
        events.interrupt.shadow = 0;
        nmi_cut_short(&mut events);
        assert_eq!(
            (
                events.exception.injected,
                events.exception.pending,
                events.exception.nr
            ),
            (0, 0, 0)
        );
        assert_eq!((events.nmi.injected, events.nmi.masked), (1, 0));
        assert_eq!(events.nmi.pending, 1, "an NMI not yet begun stays pending");
        let mut pending = kvm_vcpu_events::default();
        pending.exception.pending = 1;
        pending.exception.nr = 2;
        nmi_cut_short(&mut pending);
        assert_eq!((pending.exception.pending, pending.nmi.injected), (0, 1));
        for nr in [0u8, 1, 3, 6, 13, 14] {
            let mut other = kvm_vcpu_events::default();
            other.exception.injected = 1;
            other.exception.nr = nr;
            other.exception.has_error_code = 1;
            other.exception.error_code = 7;
            other.nmi.masked = 1;
            let before = other;
            nmi_cut_short(&mut other);
            assert_eq!(other, before, "exception {nr} is left as it is");
        }
        let mut none = kvm_vcpu_events::default();
        none.exception.nr = 2;
        let before = none;
        nmi_cut_short(&mut none);
        assert_eq!(
            none, before,
            "a vector with nothing injected or pending is no NMI"
        );
    }

    /// On a real vcpu: a state whose events hold an NMI as an injected
    /// exception of its vector, NMIs still blocked (as a hypervisor under KVM
    /// may tell an NMI whose delivery an exit cut short, and as a vmm before
    /// this one kept it), is restored, and its processor takes the NMI: the
    /// first thing it runs is its NMI handler.
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn on_kvm_a_state_holding_an_nmi_as_its_vector_s_exception_restores_and_takes_it() {
        const SIZE: usize = 0x10000;
        const LOOP: u64 = 0x500;
        const HANDLER: u64 = 0x1000;
        let kvm = Kvm::new().expect("KVM");
        // SAFETY: a fresh anonymous mapping, unmapped once the test is done.
        let memory = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                SIZE,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        assert_ne!(memory, libc::MAP_FAILED);
        let guest = memory.cast::<u8>();
        // SAFETY: every offset lies inside the mapping.
        unsafe {
            // The real-mode IVT's entry for vector 2: offset HANDLER, segment 0.
            guest.add(8).cast::<u16>().write_unaligned(HANDLER as u16);
            guest.add(10).cast::<u16>().write_unaligned(0);
            // At the handler: mov al, 0x5a; out 0x80, al; jmp $. Where the
            // processor runs: out 0x81, al; jmp back, so that a processor
            // that never takes the NMI says so.
            for (at, byte) in [0xb0u8, 0x5a, 0xe6, 0x80, 0xeb, 0xfe]
                .into_iter()
                .enumerate()
            {
                guest.add(HANDLER as usize + at).write(byte);
            }
            for (at, byte) in [0xe6u8, 0x81, 0xeb, 0xfc].into_iter().enumerate() {
                guest.add(LOOP as usize + at).write(byte);
            }
        }
        let made = || {
            let vm = kvm.create_vm().expect("a VM");
            super::super::create(&vm, crate::fitting::InterruptController::GicV3, 1)
                .expect("its interrupt controllers");
            let region = kvm_bindings::kvm_userspace_memory_region {
                slot: 0,
                flags: 0,
                guest_phys_addr: 0,
                memory_size: SIZE as u64,
                userspace_addr: memory as u64,
            };
            // SAFETY: the mapping outlives both VMs.
            unsafe { vm.set_user_memory_region(region) }.expect("its memory");
            vm
        };
        let host = Host::new(&kvm).expect("the host");
        let saving = made();
        let first = saving.create_vcpu(0).expect("processor 0");
        first
            .set_cpuid2(&cpu::cpuid(&kvm, 0, 1).expect("this host's CPUID"))
            .expect("KVM takes it");
        cpu::msrs(&first).expect("its MSRs");
        let mut sregs = first.get_sregs().expect("its special registers");
        sregs.cs.base = 0;
        sregs.cs.selector = 0;
        first.set_sregs(&sregs).expect("set");
        let mut regs = first.get_regs().expect("its registers");
        regs.rip = LOOP;
        regs.rflags = 2;
        regs.rsp = 0x8000;
        first.set_regs(&regs).expect("set");
        let mut saved = save_processor(&first, &host).expect("processor 0 is saved");
        let mut events: kvm_vcpu_events =
            read(&saved.events, "pending events").expect("its events");
        events.exception.injected = 1;
        events.exception.nr = 2;
        events.nmi.injected = 0;
        events.nmi.masked = 1;
        saved.events = bytes(&events);

        let restoring = made();
        let mut zero = restoring.create_vcpu(0).expect("processor 0");
        restore_processor(&zero, &saved, &host).expect("a state holding the NMI so is restored");
        let taken = zero.get_vcpu_events().expect("its events");
        assert_eq!(
            (
                taken.exception.injected,
                taken.nmi.injected,
                taken.nmi.masked
            ),
            (0, 1, 0),
            "the NMI is injected, as KVM keeps one cut short"
        );
        match zero.run().expect("the processor runs") {
            kvm_ioctls::VcpuExit::IoOut(0x80, data) => {
                assert_eq!(data, [0x5a], "its NMI handler ran");
            }
            other => panic!("the processor did not take the NMI first: {other:?}"),
        }
        let regs = zero.get_regs().expect("its registers");
        assert_eq!(regs.rip, HANDLER + 2, "it is at its NMI handler's out");
        drop(zero);
        drop(restoring);
        drop(first);
        drop(saving);
        // SAFETY: the mapping made above, no VM using it any more.
        unsafe { libc::munmap(memory, SIZE) };
    }

    /// On KVM: the clock KVM gives a machine and its processors' TSCs, read
    /// when it is held still and set back after a while, read as they did
    /// then, and go on from there.
    /// A bootstrap processor saved halted with its registers at the reset
    /// vector (as a machine that halted processor 0 there) is restored halted:
    /// its special registers are set before its state, since KVM makes such a
    /// processor runnable as its special registers are set.
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn on_kvm_a_bootstrap_processor_saved_halted_at_the_reset_vector_is_restored_halted() {
        let kvm = Kvm::new().expect("KVM");
        let host = Host::new(&kvm).expect("the host");
        let made = || {
            let vm = kvm.create_vm().expect("a VM");
            super::super::create(&vm, crate::fitting::InterruptController::GicV3, 1)
                .expect("its interrupt controllers");
            vm
        };
        let saving = made();
        let first = saving.create_vcpu(0).expect("processor 0");
        first
            .set_cpuid2(&cpu::cpuid(&kvm, 0, 1).expect("this host's CPUID"))
            .expect("KVM takes it");
        let regs = first.get_regs().expect("its registers");
        let sregs = first.get_sregs().expect("its special registers");
        assert_eq!(
            (regs.rip, sregs.cs.selector, sregs.cs.base),
            (0xfff0, 0xf000, 0xffff_0000),
            "a processor made anew is at the reset vector"
        );
        let mut saved = save_processor(&first, &host).expect("processor 0 is saved");
        saved.mp_state = bytes(&kvm_bindings::kvm_mp_state {
            mp_state: kvm_bindings::KVM_MP_STATE_HALTED,
        });

        let restoring = made();
        let zero = restoring.create_vcpu(0).expect("processor 0");
        restore_processor(&zero, &saved, &host).expect("restored");
        assert_eq!(
            zero.get_mp_state().expect("its state").mp_state,
            kvm_bindings::KVM_MP_STATE_HALTED,
            "it is restored halted, as it was saved"
        );
    }

    #[test]
    #[ignore = "needs /dev/kvm"]
    fn on_kvm_the_clocks_set_back_after_a_hold_leave_the_hold_out() {
        let kvm = Kvm::new().expect("KVM");
        let vm = kvm.create_vm().expect("a VM");
        super::super::create(&vm, crate::fitting::InterruptController::GicV3, 1)
            .expect("its interrupt controllers");
        let vcpus: Vec<VcpuFd> = (0..2u8)
            .map(|id| {
                let vcpu = vm.create_vcpu(u64::from(id)).expect("a processor");
                vcpu.set_cpuid2(&cpu::cpuid(&kvm, u32::from(id), 2).expect("this host's CPUID"))
                    .expect("KVM takes it");
                cpu::msrs(&vcpu).expect("its MSRs");
                vcpu
            })
            .collect();
        let held: Vec<&VcpuFd> = vcpus.iter().collect();
        let tsc = |vcpu: &VcpuFd| {
            let mut msrs = Msrs::from_entries(&[kvm_msr_entry {
                index: TSC,
                ..Default::default()
            }])
            .expect("one MSR");
            vcpu.get_msrs(&mut msrs).expect("the TSC reads");
            msrs.as_slice()[0].data
        };
        let stable = |vm: &VmFd| {
            vm.get_clock().expect("the clock reads").flags & kvm_bindings::KVM_CLOCK_TSC_STABLE
        };
        // KVM works out its masterclock when the clock is set, as the hold's
        // end sets it: a new machine whose clock was never set reads 0 on
        // every host. So the clock is set once first, and what it reads then
        // says whether this host's KVM keeps a masterclock at all (its own
        // clocksource the TSC).
        let clock = vm.get_clock().expect("the clock reads");
        vm.set_clock(&kvm_clock_data {
            clock: clock.clock,
            ..Default::default()
        })
        .expect("the clock is set");
        let masterclock = stable(&vm) != 0;
        if !masterclock {
            crate::lacking::lacks(
                "this host's KVM keeps no masterclock (its clocksource is not the TSC): that a hold leaves the clock stable is not tested here",
            );
        }
        let still = still(&vm, &held).expect("read");
        let khz = u64::from(vcpus[0].get_tsc_khz().expect("its rate"));
        std::thread::sleep(std::time::Duration::from_millis(300));
        run_on(&vm, &held, &still).expect("set back");
        let clock = vm.get_clock().expect("the clock reads").clock;
        assert!(
            clock >= still.clock.clock && clock - still.clock.clock < 10_000_000,
            "the clock goes on from where it was held, not 300 ms later: {} then {clock} ns",
            still.clock.clock
        );
        let (first, second) = (tsc(&vcpus[0]), tsc(&vcpus[1]));
        assert!(
            second.abs_diff(first) < khz,
            "the processors' TSCs stay in step: {first} and {second}"
        );
        if masterclock {
            assert_ne!(
                stable(&vm),
                0,
                "on a host whose KVM keeps a masterclock, the clocks set back after a hold leave KVM's clock stable (KVM_CLOCK_TSC_STABLE)"
            );
        }
        for (vcpu, held) in vcpus.iter().zip(&still.processors) {
            let (now, was) = (tsc(vcpu), held.tsc);
            assert!(
                now >= was && now - was < khz * 10,
                "each TSC goes on from where it was held, not 300 ms later: {was} then {now} at {khz} kHz"
            );
        }
    }

    /// On a real vcpu: a machine saved with one processor present, on a set
    /// older than this host's and at another clock rate, is restored with a
    /// room of two; processor 1, which the state does not hold, is given
    /// processor 0's set and rate, and its own place.
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn on_kvm_a_processor_the_state_does_not_hold_is_given_processor_0_s_set_and_rate() {
        let kvm = Kvm::new().expect("KVM");
        let made = || {
            let vm = kvm.create_vm().expect("a VM");
            super::super::create(&vm, crate::fitting::InterruptController::GicV3, 1)
                .expect("its interrupt controllers");
            vm
        };
        let leaf = |cpuid: &CpuId, function: u32| {
            cpuid
                .as_slice()
                .iter()
                .find(|entry| entry.function == function && entry.index == 0)
                .copied()
                .unwrap_or_else(|| panic!("leaf {function:#x} is there"))
        };

        let saving = made();
        let first = saving.create_vcpu(0).expect("processor 0");
        let mut older = cpu::cpuid(&kvm, 0, 2).expect("this host's CPUID, for a room of two");
        let dropped = {
            let used = cpu::FEATURES
                .iter()
                .find(|feature| feature.function == 7 && feature.index == 0)
                .and_then(|feature| {
                    feature
                        .registers
                        .iter()
                        .find(|(register, _)| *register == cpu::Register::Ebx)
                })
                .map(|(_, mask)| *mask)
                .expect("leaf 7 is a feature leaf");
            let entry = older
                .as_mut_slice()
                .iter_mut()
                .find(|entry| entry.function == 7 && entry.index == 0)
                .expect("leaf 7");
            let given = entry.ebx & used;
            assert_ne!(given, 0, "this host shows something of leaf 7 Ebx");
            let bit = given.isolate_lowest_one();
            entry.ebx &= !bit;
            bit
        };
        first.set_cpuid2(&older).expect("KVM takes the older set");
        cpu::msrs(&first).expect("its MSRs");
        let here_khz = first.get_tsc_khz().expect("this host's rate");
        let scales =
            kvm.check_extension(Cap::TscControl) && first.set_tsc_khz(here_khz / 10 * 9).is_ok();
        let host = Host::new(&kvm).expect("the host");
        let saved = save_processor(&first, &host).expect("processor 0 is saved");

        let restoring = made();
        let zero = restoring.create_vcpu(0).expect("processor 0");
        let one = restoring.create_vcpu(1).expect("processor 1");
        restore_processor(&zero, &saved, &host).expect("processor 0 is restored");
        processor_as(&one, &saved, 1, 2).expect("KVM takes processor 0's set for processor 1");

        let given = one
            .get_cpuid2(KVM_MAX_CPUID_ENTRIES)
            .expect("processor 1's CPUID reads back");
        let kept =
            CpuId::from_entries(&entries(&saved).expect("its CPUID reads")).expect("a CPUID fits");
        assert_eq!(
            leaf(&given, 7),
            leaf(&kept, 7),
            "processor 1 shows leaf 7 as processor 0 was saved with it"
        );
        assert_eq!(leaf(&given, 7).ebx & dropped, 0, "not this host's leaf 7");
        let here = shown_here(&kvm, 2).expect("this host's set");
        let older = shown_saved([&saved]).expect("its CPUID reads");
        assert!(
            older.lacks(&here).is_empty() && !here.lacks(&older).is_empty(),
            "the saved set has fewer bits than this host's: {older} against {here}"
        );
        assert_eq!(
            Shown::of_machine(given.as_slice()),
            older,
            "processor 1 keeps the older set"
        );
        let (one_leaf, kept_leaf) = (leaf(&given, 1), leaf(&kept, 1));
        assert_eq!(
            (
                one_leaf.eax,
                one_leaf.ecx,
                one_leaf.edx,
                one_leaf.ebx & 0x00ff_ffff
            ),
            (
                kept_leaf.eax,
                kept_leaf.ecx,
                kept_leaf.edx,
                kept_leaf.ebx & 0x00ff_ffff
            ),
            "processor 1 shows leaf 1 as processor 0 was saved with it"
        );
        assert_eq!(one_leaf.ebx >> 24, 1, "its APIC id is its own");
        assert_eq!(leaf(&given, 0xb).edx, 1, "its topology id is its own");
        assert_eq!(
            Shown::of_machine(given.as_slice()),
            shown_saved([&saved]).expect("its CPUID reads")
        );
        assert_ne!(
            Shown::of_machine(given.as_slice()),
            shown_here(&kvm, 2).expect("this host's set"),
            "it is not this host's set"
        );

        if scales {
            assert_eq!(
                one.get_tsc_khz().expect("its rate reads"),
                saved.tsc_khz,
                "processor 1 counts at processor 0's saved rate"
            );
            assert_ne!(saved.tsc_khz, here_khz, "not this host's rate");
        } else {
            eprintln!(
                "this host cannot scale the TSC from {here_khz} kHz: the rate given to processor 1 is not checked here"
            );
        }
    }

    #[test]
    fn a_machine_is_shown_what_any_of_its_saved_processors_shows_it() {
        let processor = |ecx| saved::Processor {
            cpuid: vec![bytes(&entry(1, ecx, 0))],
            ..Default::default()
        };
        let (first, second) = (processor(0b0010), processor(0b1000));
        let shown = shown_saved([&first, &second]).expect("their CPUIDs read");
        assert_eq!(shown, Shown::of_machine(&[entry(1, 0b1010, 0)]));
        let host = CpuId::from_entries(&[entry(1, 0b0010, 0)]).expect("a CPUID fits");
        assert!(
            !shown.lacks(&Shown::of_host(&host)).is_empty(),
            "a host that lacks what only the second processor shows is found lacking early, as its restore would find it"
        );
    }

    #[test]
    fn what_the_vmm_or_the_guest_sets_itself_is_not_asked_of_the_host() {
        let host = CpuId::from_entries(&[entry(1, 0, 0)]).expect("a CPUID fits");
        let ours = (1 << 31) | (1 << 24) | (1 << 27);
        assert!(check_features(&[entry(1, ours, (1 << 28) | (1 << 9))], &host).is_ok());
    }

    #[test]
    fn a_saved_structure_of_the_wrong_size_is_refused() {
        let wrong = read::<kvm_clock_data>(&[0; 12], "clock").expect_err("12 bytes are no clock");
        assert!(wrong.to_string().contains("48"), "{wrong}");
    }

    #[test]
    #[ignore = "reads this host's processor: needs KVM"]
    fn every_msr_a_machine_carries_here_is_one_this_host_s_kvm_takes() {
        let carried = msrs_carried();
        let here = msrs_here().unwrap();
        println!("{} MSRs carried of {} listed", carried.len(), here.len());
        assert!(!carried.is_empty());
        assert!(carried.iter().all(|msr| here.contains(msr)));
    }
}
