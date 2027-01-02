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
/// Hyper-V's: the guest system's identity, and the hypercall page, which
/// KVM leaves off, even when the host sets it, while the identity is 0.
const GUEST_OS_ID: u32 = 0x4000_0000;
const HYPERCALL: u32 = 0x4000_0001;

/// Where MSR `index` is set among a restore's: the TSC first, as the rest
/// count from it; Hyper-V's guest identity before its hypercall page, which
/// KVM takes only once the identity is set; the TSC's deadline last, as it
/// counts from the TSC.
fn restored_order(index: u32) -> u8 {
    match index {
        TSC => 0,
        GUEST_OS_ID => 1,
        HYPERCALL => 3,
        TSC_DEADLINE => 4,
        _ => 2,
    }
}
/// AMD's TSC ratio, whose reset value is 1.0 in its fixed point.
const TSC_RATIO: u32 = 0xc000_0104;
const PAT: u32 = 0x277;
const SMBASE: u32 = 0x9e;
const KVM_POLL_CONTROL: u32 = 0x4b56_4d05;

/// What MSR `index` holds on a processor KVM makes anew, the same on every
/// host: 0 for all but these. An MSR whose value on a new processor is the
/// host's own (its counters, its microcode, its clock) has none here: 0
/// stands for it, so that only a state holding 0 leaves it out.
fn reset_value(index: u32) -> u64 {
    match index {
        TSC_RATIO => 1 << 32,
        PAT => 0x0007_0406_0007_0406,
        SMBASE => 0x3_0000,
        KVM_POLL_CONTROL => 1,
        _ => 0,
    }
}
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
    /// Whether this host's KVM gives and takes a processor's nested state
    /// (KVM_CAP_NESTED_STATE): what it holds of a hypervisor its machine
    /// runs itself.
    nested: bool,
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
        let nested = kvm.check_extension_int(Cap::NestedState) > 0;
        Ok(Self {
            msrs,
            cpuid,
            nested,
        })
    }

    /// Whether a machine's processors are looked at for a hypervisor it
    /// runs itself: where this host's KVM keeps nested state.
    pub fn watches_hypervisors(&self) -> bool {
        self.nested
    }
}

/// Whether `vcpu`, out of KVM_RUN on its own thread, runs a hypervisor of
/// its machine's own now: SVM on (EFER.SVME, which an SVM hypervisor turns on
/// as it starts, and which is all it holds between its guest's runs), or a
/// nested state [`holds_a_hypervisor`] says holds one (a state larger than
/// kvm-ioctls keeps, E2BIG, does). Read while an access the processor left
/// for is still to be completed at its next run, which changes nothing of
/// it: KVM gives the state as it stands (on VMX syncing its vmcs12 from the
/// processor's own VMCS, as every exit of its guest does).
pub fn holds_a_hypervisor_now(vcpu: &VcpuFd) -> bool {
    if vcpu
        .get_sregs()
        .is_ok_and(|sregs| sregs.efer & EFER_SVME != 0)
    {
        return true;
    }
    let mut buffer = kvm_ioctls::KvmNestedStateBuffer::empty();
    match vcpu.nested_state(&mut buffer) {
        Ok(_) => holds_a_hypervisor(kept(buffer.as_bytes())),
        Err(error) => error.errno() == libc::E2BIG,
    }
}

/// EFER.SVME: SVM is on.
const EFER_SVME: u64 = 1 << 12;

/// Whether the processor `saved` ran a hypervisor of its machine's own as it
/// was saved: SVM on, or a nested state kept.
pub fn ran_a_hypervisor(saved: &saved::Processor) -> bool {
    !saved.nested.is_empty()
        || read::<kvm_bindings::kvm_sregs>(&saved.sregs, "special registers")
            .is_ok_and(|sregs| sregs.efer & EFER_SVME != 0)
}

/// The bytes of a kvm_nested_state that its header says are its own.
fn kept(bytes: &[u8]) -> &[u8] {
    let size = usize::try_from(u32::from_le_bytes(
        bytes[4..8].try_into().expect("four bytes"),
    ))
    .unwrap_or(usize::MAX)
    .min(bytes.len());
    &bytes[..size]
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
    MSRS_CARRIED
        .get_or_init(|| match read_carried() {
            Ok(carried) => carried,
            Err(error) => {
                tracing::warn!("the MSRs a machine's state carries here are not known, and are not compared before a move: {error:#}");
                Vec::new()
            }
        })
        .clone()
}

/// Intel's VMX capability MSRs: BASIC to VMFUNC, and the tertiary and
/// secondary exit controls of a newer processor.
const VMX_CAPABILITIES: std::ops::RangeInclusive<u32> = 0x480..=0x493;

/// The VMX capabilities this host's KVM gives a processor shown all it has,
/// by value: what a hypervisor a machine runs itself here is given, and so
/// what its processors' nested state is checked against wherever it is
/// restored. Read once, on a processor of a machine of its own; none on a
/// host that gives no VMX (AMD, or nested off), or when that read fails.
pub fn vmx_capabilities() -> Vec<saved::Msr> {
    VMX_GIVEN
        .get_or_init(|| match read_vmx_capabilities() {
            Ok(given) => given,
            Err(error) => {
                tracing::warn!("the VMX capabilities this host gives are not known, and are not compared before a move: {error:#}");
                Vec::new()
            }
        })
        .clone()
}

fn read_vmx_capabilities() -> anyhow::Result<Vec<saved::Msr>> {
    let kvm = Kvm::new()?;
    let host = Host::new(&kvm)?;
    let listed: Vec<u32> = host
        .msrs
        .iter()
        .copied()
        .filter(|index| VMX_CAPABILITIES.contains(index))
        .collect();
    if listed.is_empty() {
        return Ok(Vec::new());
    }
    SCRATCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let vm = kvm.create_vm()?;
    vm.create_irq_chip()?;
    let vcpu = vm.create_vcpu(0)?;
    vcpu.set_cpuid2(&host.cpuid)?;
    Ok(read_msrs(&vcpu, &listed)?
        .into_iter()
        .map(|entry| saved::Msr {
            index: entry.index,
            data: entry.data,
        })
        .collect())
}

/// Whether this host's KVM takes `given`, the VMX capabilities a machine
/// was given where it runs, for a processor of its own: they are set on a
/// scratch processor shown all this host gives, as a restore here sets them
/// with the machine's MSRs; KVM takes those that ask no more than it gives
/// (arch/x86/kvm/vmx/nested.c, vmx_set_vmx_msr). Why not, in words, where it
/// refuses one, or where this host gives no VMX.
pub fn vmx_taken(given: &[saved::Msr]) -> Result<(), String> {
    if given.is_empty() {
        return Ok(());
    }
    let refused = |error: &dyn std::fmt::Display| {
        format!("its VMX capabilities cannot be tried on this host's KVM: {error}")
    };
    let kvm = Kvm::new().map_err(|error| refused(&error))?;
    let host = Host::new(&kvm).map_err(|error| refused(&error))?;
    if host_format(&host.cpuid) != Some(FORMAT_VMX) {
        return Err(String::from("this host gives its machines no VMX"));
    }
    let vm = kvm.create_vm().map_err(|error| refused(&error))?;
    vm.create_irq_chip().map_err(|error| refused(&error))?;
    let vcpu = vm.create_vcpu(0).map_err(|error| refused(&error))?;
    vcpu.set_cpuid2(&host.cpuid)
        .map_err(|error| refused(&error))?;
    let entries: Vec<kvm_msr_entry> = given
        .iter()
        .map(|msr| kvm_msr_entry {
            index: msr.index,
            data: msr.data,
            ..Default::default()
        })
        .collect();
    let msrs = Msrs::from_entries(&entries).map_err(|error| refused(&format!("{error:?}")))?;
    let written = vcpu.set_msrs(&msrs).map_err(|error| refused(&error))?;
    match given.get(written) {
        None => Ok(()),
        Some(msr) => Err(format!(
            "the VMX capabilities it was given ask more than this host's KVM gives (it refuses MSR {:#x} of them as {:#x}), so the machine's MSRs could not be set back here",
            msr.index, msr.data
        )),
    }
}

fn read_carried() -> anyhow::Result<Vec<u32>> {
    SCRATCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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

/// KVM_GET_REG_LIST, _IOWR(KVMIO, 0xb0, struct kvm_reg_list), which
/// kvm-ioctls gives on arm64 and riscv only: on x86-64 it names the
/// registers of their own KVM keeps for a processor beside its other state,
/// read and set one by one (KVM_GET_ONE_REG, KVM_SET_ONE_REG). From Linux
/// 6.18 that is the pointer of a shadow stack, for a processor shown shadow
/// stacks; before, a KVM has no such list on x86-64 and names none.
const GET_REG_LIST: libc::c_ulong = 0xc008_aeb0;
/// The most registers of their own a processor is asked for: KVM names one.
const MOST_REGISTERS: usize = 64;
/// KVM_REG_GUEST_SSP as KVM_X86_REG_KVM gives it: KVM_REG_X86, of KVM's own
/// registers (type 3), 64 bits, number 0.
pub(super) const SHADOW_STACK_POINTER: u64 =
    kvm_bindings::KVM_REG_X86 | (3 << 32) | kvm_bindings::KVM_REG_SIZE_U64;
/// The MSRs of control-flow enforcement: U_CET and S_CET, which both
/// shadow stacks and indirect-branch tracking keep, then each privilege
/// level's shadow stack pointer and the interrupt's table of them.
const U_CET: u32 = 0x6a0;
const S_CET: u32 = 0x6a2;
const SHADOW_STACK_MSRS: [u32; 5] = [0x6a4, 0x6a5, 0x6a6, 0x6a7, 0x6a8];

#[repr(C)]
struct RegisterList {
    n: u64,
    reg: [u64; MOST_REGISTERS],
}

/// The registers of their own KVM names for `vcpu`: none on a KVM that has
/// no such list on x86-64.
fn named_registers(vcpu: &VcpuFd) -> anyhow::Result<Vec<u64>> {
    let mut list = RegisterList {
        n: MOST_REGISTERS as u64,
        reg: [0; MOST_REGISTERS],
    };
    // SAFETY: the list has room for `n` registers, as KVM_GET_REG_LIST is
    // told, and KVM writes no more than that.
    let done = unsafe {
        libc::ioctl(
            std::os::fd::AsRawFd::as_raw_fd(vcpu),
            GET_REG_LIST,
            &raw mut list,
        )
    };
    if done < 0 {
        let error = std::io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(libc::EINVAL | libc::ENOTTY) => Ok(Vec::new()),
            _ => Err(error).context("cannot list a processor's registers of their own"),
        };
    }
    let named = usize::try_from(list.n)
        .unwrap_or(MOST_REGISTERS)
        .min(MOST_REGISTERS);
    Ok(list.reg[..named].to_vec())
}

/// The bytes register `id` takes, as its id says.
fn register_size(id: u64) -> usize {
    1 << ((id & kvm_bindings::KVM_REG_SIZE_MASK) >> kvm_bindings::KVM_REG_SIZE_SHIFT)
}

/// The registers of their own this build knows and saves: the pointer of a
/// shadow stack. Another a later kernel names is left out, said once: the
/// version a state is saved in, and what a move is judged by, know only
/// these.
const KNOWN_REGISTERS: [u64; 1] = [SHADOW_STACK_POINTER];

/// Of the registers `named`, those this build knows, and the rest.
fn known_and_not(named: Vec<u64>) -> (Vec<u64>, Vec<u64>) {
    named
        .into_iter()
        .partition(|id| KNOWN_REGISTERS.contains(id))
}

/// Every register of its own KVM names for `vcpu` that this build knows,
/// as KVM_GET_ONE_REG reads it: the state's registers.
fn read_registers(vcpu: &VcpuFd) -> anyhow::Result<Vec<saved::Register>> {
    static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let (known, unknown) = known_and_not(named_registers(vcpu)?);
    if !unknown.is_empty() && !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
        let ids: Vec<String> = unknown.iter().map(|id| format!("{id:#x}")).collect();
        tracing::warn!(
            registers = %ids.join(", "),
            "this host's KVM names registers of a processor that this build does not know: they are left out of the machine's state"
        );
    }
    known
        .into_iter()
        .map(|id| {
            let mut value = vec![0; register_size(id)];
            vcpu.get_one_reg(id, &mut value)
                .with_context(|| format!("cannot read a processor's register {id:#x}"))?;
            Ok(saved::Register { id, value })
        })
        .collect()
}

/// What of a processor's features this host carries in a machine's state:
/// a machine is shown a feature only when all its state is carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Carried {
    /// Shadow stacks: their pointer (a register of KVM's own), U_CET, S_CET,
    /// every privilege level's pointer and their table.
    pub shadow_stacks: bool,
    /// Indirect-branch tracking: U_CET and S_CET.
    pub indirect_branches: bool,
}

impl Carried {
    /// What a host carries whose processors' states hold the MSRs `msrs`
    /// and the registers of their own `registers`.
    pub(super) fn of(msrs: &[u32], registers: &[u64]) -> Self {
        let both = msrs.contains(&U_CET) && msrs.contains(&S_CET);
        Self {
            shadow_stacks: both
                && SHADOW_STACK_MSRS.iter().all(|msr| msrs.contains(msr))
                && registers.contains(&SHADOW_STACK_POINTER),
            indirect_branches: both,
        }
    }
}

static CARRIED: std::sync::OnceLock<Carried> = std::sync::OnceLock::new();

/// How many machines of its own this vmm made to learn what its host
/// carries: none once it was told ([`given_carried`]).
static SCRATCH: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub fn scratch_machines() -> u32 {
    SCRATCH.load(std::sync::atomic::Ordering::Relaxed)
}

impl Carried {
    /// In the words a worker hands each vmm it starts (`--carried`):
    /// `nothing`, or what is carried, a comma between two.
    pub fn words(self) -> String {
        let mut words = Vec::new();
        if self.shadow_stacks {
            words.push("shadow-stacks");
        }
        if self.indirect_branches {
            words.push("indirect-branches");
        }
        if words.is_empty() {
            "nothing".into()
        } else {
            words.join(",")
        }
    }

    pub fn of_words(words: &str) -> anyhow::Result<Self> {
        let mut carried = Self {
            shadow_stacks: false,
            indirect_branches: false,
        };
        if words == "nothing" {
            return Ok(carried);
        }
        for word in words.split(',') {
            match word {
                "shadow-stacks" => carried.shadow_stacks = true,
                "indirect-branches" => carried.indirect_branches = true,
                other => {
                    anyhow::bail!("{other:?} is not a thing a host carries of a machine's state")
                }
            }
        }
        Ok(carried)
    }
}

static MSRS_CARRIED: std::sync::OnceLock<Vec<u32>> = std::sync::OnceLock::new();
static VMX_GIVEN: std::sync::OnceLock<Vec<saved::Msr>> = std::sync::OnceLock::new();

/// What this host's KVM carries and gives a machine, learned here, each on a
/// machine of its own: in the words a worker hands each vmm it starts
/// (`VIRTAX_VMM_HOST`): `carried=<Carried::words> msrs=<hex,..|none>
/// vmx=<index:value hex,..|none>`. An error where any of them cannot be
/// learned: nothing is then told, and each vmm learns them itself.
pub fn learned_here() -> anyhow::Result<String> {
    let registers = registers_carried().context("the registers a state carries")?;
    let msrs = read_carried().context("the MSRs a state carries")?;
    let vmx = read_vmx_capabilities().context("the VMX capabilities given")?;
    let carried = Carried::of(&msrs, &registers);
    let hex = |values: Vec<String>| {
        if values.is_empty() {
            "none".to_owned()
        } else {
            values.join(",")
        }
    };
    Ok(format!(
        "carried={} msrs={} vmx={}",
        carried.words(),
        hex(msrs.iter().map(|msr| format!("{msr:x}")).collect()),
        hex(vmx
            .iter()
            .map(|msr| format!("{:x}:{:x}", msr.index, msr.data))
            .collect()),
    ))
}

/// Takes what this host's KVM carries and gives as `words` ([`learned_here`]),
/// learned once by the worker that starts this vmm, so that neither a start
/// nor a hold here makes a machine of its own to learn it. Refused, with
/// nothing taken, when the words are not such.
pub fn given_host(words: &str) -> anyhow::Result<()> {
    let (carried, msrs, vmx) = host_of_words(words)?;
    let _ = CARRIED.set(carried);
    let _ = MSRS_CARRIED.set(msrs);
    let _ = VMX_GIVEN.set(vmx);
    Ok(())
}

type HostFacts = (Carried, Vec<u32>, Vec<saved::Msr>);

fn host_of_words(words: &str) -> anyhow::Result<HostFacts> {
    let (mut carried, mut msrs, mut vmx) = (None, None, None);
    for field in words.split(' ') {
        let (name, value) = field
            .split_once('=')
            .with_context(|| format!("{field:?} is not a fact of the host"))?;
        let listed = |value: &str| -> Vec<String> {
            if value == "none" {
                Vec::new()
            } else {
                value.split(',').map(str::to_owned).collect()
            }
        };
        match name {
            "carried" => carried = Some(Carried::of_words(value)?),
            "msrs" => {
                msrs = Some(
                    listed(value)
                        .iter()
                        .map(|msr| u32::from_str_radix(msr, 16))
                        .collect::<Result<Vec<_>, _>>()
                        .with_context(|| format!("{value:?} is not a list of MSRs"))?,
                );
            }
            "vmx" => {
                vmx = Some(
                    listed(value)
                        .iter()
                        .map(|pair| {
                            let (index, data) = pair.split_once(':')?;
                            Some(saved::Msr {
                                index: u32::from_str_radix(index, 16).ok()?,
                                data: u64::from_str_radix(data, 16).ok()?,
                            })
                        })
                        .collect::<Option<Vec<_>>>()
                        .with_context(|| format!("{value:?} is not a list of VMX capabilities"))?,
                );
            }
            other => anyhow::bail!("{other:?} is not a fact of the host"),
        }
    }
    let (Some(carried), Some(msrs), Some(vmx)) = (carried, msrs, vmx) else {
        anyhow::bail!("{words:?} lacks a fact of the host");
    };
    Ok((carried, msrs, vmx))
}

/// What this host carries, read once, as the MSRs a state carries are
/// ([`msrs_carried`]): on a processor of a machine of its own shown all this
/// host has, unless the vmm was told it ([`given_carried`]). Nothing when
/// that fails, and then no such feature is shown.
pub fn carried() -> Carried {
    *CARRIED.get_or_init(|| match registers_carried() {
        Ok(registers) => Carried::of(&msrs_carried(), &registers),
        Err(error) => {
            tracing::warn!("the registers a machine's state carries here are not known: no feature that keeps one is shown: {error:#}");
            Carried::of(&msrs_carried(), &[])
        }
    })
}

fn registers_carried() -> anyhow::Result<Vec<u64>> {
    SCRATCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let kvm = Kvm::new()?;
    let host = Host::new(&kvm)?;
    let vm = kvm.create_vm()?;
    vm.create_irq_chip()?;
    let vcpu = vm.create_vcpu(0)?;
    vcpu.set_cpuid2(&host.cpuid)?;
    Ok(read_registers(&vcpu)?
        .into_iter()
        .map(|register| register.id)
        .collect())
}

pub fn save_processor(vcpu: &VcpuFd, host: &Host) -> anyhow::Result<saved::Processor> {
    save_processor_as(vcpu, host, crate::vm::InSmm::Refused).map(|(processor, _)| processor)
}

/// [`save_processor`], doing with a processor in system management mode
/// that holds a hypervisor its machine runs itself as `in_smm` says; and
/// whether it was taken without that hypervisor.
pub fn save_processor_as(
    vcpu: &VcpuFd,
    host: &Host,
    in_smm: crate::vm::InSmm,
) -> anyhow::Result<(saved::Processor, bool)> {
    let mut last = std::time::Instant::now();
    let mut took = Vec::with_capacity(12);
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
    let registers = read_registers(vcpu)?;
    step("registers");
    let mut events = vcpu.get_vcpu_events()?;
    nmi_cut_short(&mut events);
    step("events");
    let mut nested = nested_state(vcpu, host)?;
    step("nested");
    // KVM leaves a processor's nested state whenever SMM is set back
    // otherwise than it is (arch/x86/kvm/x86.c,
    // kvm_vcpu_ioctl_x86_set_vcpu_events), and takes a nested state that
    // says SMM only from a processor already in it (vmx_set_nested_state,
    // svm_set_nested_state): no order of the restore has both back whole, so
    // such a processor is not saved whole. A save refuses it (the worker
    // tries again, and says so), or, where asked, takes it without that
    // hypervisor's state, as a vmm before kept every processor: the
    // machine's own handler runs on, and finds VMX or SVM off at its RSM.
    let mut without = false;
    if !nested.is_empty() && events.smi.smm != 0 {
        match in_smm {
            crate::vm::InSmm::Refused => return Err(crate::vm::HeldInSmm.into()),
            crate::vm::InSmm::LetGo => {
                tracing::warn!(
                    "a processor in system management mode is saved without the hypervisor its machine runs itself, as asked"
                );
                nested = Vec::new();
                without = true;
            }
        }
    }
    tracing::debug!(
        steps_us = took.join(" "),
        msrs = msrs.len(),
        "a processor's state is read"
    );
    Ok((
        saved::Processor {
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
            registers,
            nested,
        },
        without,
    ))
}

/// What the processor holds of a hypervisor its machine runs itself, as
/// KVM_GET_NESTED_STATE gives it: nothing where it holds none (VMX off, or
/// SVM with no guest of its own running: SVM's being on is EFER.SVME, in the
/// special registers, and its host save area an MSR), or where the host's
/// KVM keeps no such state. A processor in VMX operation with no VMCS of its
/// own loaded is given the header alone, which holds where its VMXON region
/// is: that header is kept. The buffer is the largest kvm-ioctls keeps (a
/// header and two pages: VMX's vmcs12 and its shadow); where KVM's state is
/// larger, KVM refuses the read with E2BIG and the save fails here, closed:
/// no state is written that leaves part of the processor out.
fn nested_state(vcpu: &VcpuFd, host: &Host) -> anyhow::Result<Vec<u8>> {
    if !host.nested {
        return Ok(Vec::new());
    }
    let mut buffer = kvm_ioctls::KvmNestedStateBuffer::empty();
    vcpu.nested_state(&mut buffer)
        .context("cannot read what the processor holds of the machine's own hypervisor")?;
    let state = kept(buffer.as_bytes());
    Ok(match holds_a_hypervisor(state) {
        true => state.to_vec(),
        false => Vec::new(),
    })
}

/// Whether `state`, a kvm_nested_state as KVM gives it, holds anything of a
/// hypervisor. On VMX: a VMXON region (all ones where VMX is off), or its own
/// guest running, a VMLAUNCH on its way or an enlightened VMCS. On SVM: its
/// own guest running or a VMRUN on its way, or its global interrupt flag
/// clear (caught between its CLGI and its STGI); a processor with SVM on and
/// none of these holds nothing here (EFER.SVME and its host save area are in
/// its special registers and its MSRs).
fn holds_a_hypervisor(state: &[u8]) -> bool {
    /// kvm_nested_state: flags (u16), format (u16), size (u32), then the
    /// header, whose first field on VMX is vmxon_pa (u64).
    const GUEST_MODE: u16 = 0x1;
    const RUN_PENDING: u16 = 0x2;
    const EVMCS: u16 = 0x4;
    const GIF_SET: u16 = 0x100;
    let word = |at: usize| {
        state
            .get(at..at + 2)
            .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
    };
    let (Some(flags), Some(format)) = (word(0), word(2)) else {
        return false;
    };
    let vmxon = state
        .get(8..16)
        .map(|bytes| u64::from_le_bytes(bytes.try_into().expect("eight bytes")));
    match format {
        FORMAT_VMX => {
            flags & (GUEST_MODE | RUN_PENDING | EVMCS) != 0
                || vmxon.is_some_and(|at| at != u64::MAX)
        }
        FORMAT_SVM => flags & (GUEST_MODE | RUN_PENDING) != 0 || flags & GIF_SET == 0,
        _ => true,
    }
}

/// Gives the processor back what it held of a hypervisor its machine runs
/// itself. The kernel's api.rst gives the struct, its flags and formats, and
/// no order ("TBD"); the order here is what KVM_SET_NESTED_STATE checks
/// against, in Linux 6.17:
/// - VMX (arch/x86/kvm/vmx/nested.c, vmx_set_nested_state): a VMXON region
///   is taken only where CPUID shows VMX, so the CPUID first; vmcs12's
///   controls are checked against the VMX capability MSRs
///   (nested_vmx_check_controls, then the host and guest state checks), and
///   KVM refuses a change to those once in VMX operation (vmx_set_vmx_msr,
///   EBUSY), so the MSRs before; SMM flags are taken only from a processor
///   already in SMM, and none with its guest running or its VMLAUNCH on the
///   way;
/// - SVM (arch/x86/kvm/svm/nested.c, svm_set_nested_state): any flag but
///   GIF_SET needs EFER.SVME, guest mode is refused in SMM, and L2's
///   registers and CR3 are taken from those already set, so the special
///   registers before;
/// - a CR4.VMXE is a reserved bit unless CPUID shows VMX (arch/x86/kvm/x86.c,
///   kvm_is_valid_cr4), and in VMX operation CR4 is held to VMX's fixed bits
///   (arch/x86/kvm/vmx/vmx.c, vmx_is_valid_cr4): the special registers
///   before again;
/// - the pending events after, as QEMU puts them last
///   (target/i386/kvm/kvm.c, kvm_arch_put_registers): where the processor
///   was caught inside its own guest they are that guest's. A change of SMM
///   in them would leave the nested state (x86.c,
///   kvm_vcpu_ioctl_x86_set_vcpu_events): a processor in SMM that holds a
///   hypervisor is never saved (see `save_processor`).
///
/// A state not of this host's kind (VMX on SVM, or SVM on VMX), or whose
/// header says another length than was kept, is refused here, in words,
/// before KVM is asked.
fn set_nested_state(vcpu: &VcpuFd, saved: &saved::Processor, host: &Host) -> anyhow::Result<()> {
    if saved.nested.is_empty() {
        return Ok(());
    }
    if !host.nested {
        return Err(crate::vm::NotTaken(String::from(
            "what its processors hold of the hypervisor it runs itself (this host's KVM keeps no nested state)",
        ))
        .into());
    }
    if let Some(why) = not_of(&saved.nested, host_format(&host.cpuid)) {
        return Err(crate::vm::NotTaken(format!(
            "what its processors hold of the hypervisor it runs itself ({why})"
        ))
        .into());
    }
    let mut buffer = kvm_ioctls::KvmNestedStateBuffer::empty();
    let room = buffer.as_mut_bytes();
    if saved.nested.len() > room.len() {
        return Err(crate::vm::NotTaken(format!(
            "what its processors hold of the hypervisor it runs itself ({} bytes, where this vmm keeps {})",
            saved.nested.len(),
            room.len()
        ))
        .into());
    }
    room[..saved.nested.len()].copy_from_slice(&saved.nested);
    vcpu.set_nested_state(&buffer).map_err(|error| {
        anyhow::Error::from(crate::vm::NotTaken(format!(
            "what its processors hold of the hypervisor it runs itself ({error})"
        )))
    })
}

/// The kvm_nested_state header's size: flags (u16), format (u16), size
/// (u32), then 120 bytes of the format's own (a union padded to 120).
const NESTED_HEADER: usize = 8 + 120;
const FORMAT_VMX: u16 = 0;
const FORMAT_SVM: u16 = 1;

/// The format of the nested state this host's KVM gives and takes: VMX's
/// where it supports VMX (CPUID leaf 1, ECX bit 5), SVM's where it supports
/// SVM (leaf 0x80000001, ECX bit 2), none where neither.
fn host_format(supported: &CpuId) -> Option<u16> {
    let bit = |function: u32, ecx: u32| {
        supported
            .as_slice()
            .iter()
            .any(|entry| entry.function == function && entry.ecx & ecx != 0)
    };
    if bit(1, 1 << 5) {
        Some(FORMAT_VMX)
    } else if bit(0x8000_0001, 1 << 2) {
        Some(FORMAT_SVM)
    } else {
        None
    }
}

/// Why the saved nested `state` cannot be given to a host whose KVM keeps
/// nested state of `format`: it is of another, or its header does not hold
/// the length that was kept. None where it can be asked.
fn not_of(state: &[u8], format: Option<u16>) -> Option<String> {
    let name = |format: Option<u16>| match format {
        Some(FORMAT_VMX) => String::from("Intel's VMX"),
        Some(FORMAT_SVM) => String::from("AMD's SVM"),
        Some(other) => format!("format {other}"),
        None => String::from("neither VMX nor SVM"),
    };
    if state.len() < NESTED_HEADER {
        return Some(format!(
            "{} bytes were kept, less than the {NESTED_HEADER} of its header",
            state.len()
        ));
    }
    let saved = u16::from_le_bytes([state[2], state[3]]);
    if Some(saved) != format {
        return Some(format!(
            "it was saved by {}, and this host gives {}",
            name(Some(saved)),
            name(format)
        ));
    }
    let size = u32::from_le_bytes(state[4..8].try_into().expect("four bytes"));
    (usize::try_from(size).ok() != Some(state.len())).then(|| {
        format!(
            "its header says {size} bytes, and {} were kept",
            state.len()
        )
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
pub fn shown_here(kvm: &Kvm, count: u8, boot: &crate::fitting::Boot) -> anyhow::Result<Shown> {
    let guest = match boot {
        crate::fitting::Boot::Firmware { .. } => cpu::Guest::Firmware,
        crate::fitting::Boot::Kernel { .. } => cpu::Guest::Kernel,
    };
    Ok(Shown::of_machine(
        cpu::cpuid(kvm, 0, u32::from(count), guest)?.as_slice(),
    ))
}

/// The CPUID of processor `id` of `count` of the machine whose processor 0
/// is `first`: what `first` shows it, wherever it now runs.
fn placed_as(first: &saved::Processor, id: u8, count: u8) -> anyhow::Result<CpuId> {
    let mut entries = entries(first)?;
    cpu::place_added(&mut entries, u32::from(id), u32::from(count));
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
    let cpuid = placed_as(first, id, count)?;
    vcpu.set_cpuid2(&cpuid)
        .context("this host does not take the machine's CPUID")?;
    super::hyper_v::enforced(vcpu, cpuid.as_slice())?;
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

fn check_features(
    saved: &[kvm_cpuid_entry2],
    host: &CpuId,
    hyper_v: Option<&[kvm_cpuid_entry2]>,
) -> anyhow::Result<()> {
    let missing = Shown::of_machine(saved).lacks(&Shown::of_host(host).with_hyper_v(hyper_v));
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
    tracing::info!(
        exception_injected = events.exception.injected,
        exception_pending = events.exception.pending,
        nmi_injected = events.nmi.injected,
        nmi_pending = events.nmi.pending,
        nmi_masked = events.nmi.masked,
        "KVM gives an NMI as an exception of its vector, as a hypervisor under it tells one whose delivery was cut short: it is made the NMI injected"
    );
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
    // Hyper-V is asked of this host's KVM only for a machine shown it: a
    // kernel's machine pays nothing for it.
    let hyper_v = if super::hyper_v::shown(&entries) {
        Kvm::new().ok().and_then(|kvm| super::hyper_v::served(&kvm))
    } else {
        None
    };
    check_features(&entries, &host.cpuid, hyper_v)?;
    let cpuid = CpuId::from_entries(&entries).map_err(|error| anyhow::anyhow!("{error:?}"))?;
    vcpu.set_cpuid2(&cpuid)
        .context("this host does not take the machine's CPUID")?;
    super::hyper_v::enforced(vcpu, &entries)?;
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
    // A state carries every MSR its host's KVM let be read, of features the
    // machine was shown or not. One this host's KVM does not list is left out
    // while it holds what a processor made anew holds: it can carry nothing
    // the machine reads. One that holds anything else refuses the restore.
    let (lacked, carried): (Vec<&saved::Msr>, Vec<&saved::Msr>) = saved
        .msrs
        .iter()
        .partition(|msr| !host.msrs.contains(&msr.index) && msr.data == reset_value(msr.index));
    if !lacked.is_empty() {
        let indices: Vec<String> = lacked
            .iter()
            .map(|msr| format!("{:#x}", msr.index))
            .collect();
        tracing::info!(
            msrs = %indices.join(", "),
            "MSRs of the machine's state that this host's KVM does not take hold their reset value and are left out"
        );
    }
    let mut msrs: Vec<_> = carried
        .into_iter()
        .map(|msr| kvm_msr_entry {
            index: msr.index,
            data: msr.data,
            ..Default::default()
        })
        .collect();
    msrs.sort_by_key(|entry| restored_order(entry.index));
    for chunk in msrs.chunks(CHUNK) {
        let wrapped = Msrs::from_entries(chunk).map_err(|error| anyhow::anyhow!("{error:?}"))?;
        let written = vcpu
            .set_msrs(&wrapped)
            .context("this host does not take the machine's MSRs")?;
        if let Some(refused) = chunk.get(written) {
            return Err(crate::vm::NotTaken(format!("MSR {:#x}", refused.index)).into());
        }
    }
    set_nested_state(vcpu, saved, host)?;
    // KVM takes the pointer of a shadow stack only from a processor whose
    // CPUID shows shadow stacks, set above; it checks it against the host's
    // widest addresses, not the machine's, so it needs nothing else set
    // first, and nothing set after writes it.
    for register in &saved.registers {
        vcpu.set_one_reg(register.id, &register.value)
            .with_context(|| match register.id {
                SHADOW_STACK_POINTER => String::from(
                    "this host's KVM does not take the machine's shadow stack pointer: shadow stacks need Linux 6.18 or later",
                ),
                id => format!("this host does not take the machine's register {id:#x}"),
            })?;
    }
    if saved.registers.is_empty() && cpu::shows_shadow_stacks(&entries) {
        // A state of a build before kept no pointer: carried on as that
        // build carried it on, with the pointer at 0, so that the machine
        // has its memory back.
        tracing::warn!(
            "the machine's state is of a build that kept no shadow stack pointer: it is carried on with that pointer at 0, as that build carried it on"
        );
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

/// Sets the helper processor (one the machine is never told of, and that
/// never runs, which puts its memory back in sight: `vm::refill`) to count
/// time as `first`, the machine's processor 0, does: its CPUID (which sets
/// how deep KVM's tables for it are), its TSC's rate and its TSC offset.
/// KVM keeps the clock it gives a machine (kvm-clock's masterclock) only
/// while every processor it has counts the TSC alike, the helper among
/// them: after each write of the processors' TSCs (a start, a restore, a
/// resume), the helper is set as processor 0 is.
/// Each part is set whatever becomes of the one before, so that a CPUID KVM
/// refuses still leaves the TSC as the machine's: the first that failed is
/// answered.
pub fn follow(helper: &VcpuFd, first: &VcpuFd) -> anyhow::Result<()> {
    let cpuid = first
        .get_cpuid2(KVM_MAX_CPUID_ENTRIES)
        .context("cannot read processor 0's CPUID")
        .and_then(|cpuid| {
            helper
                .set_cpuid2(&cpuid)
                .context("the helper does not take processor 0's CPUID")
        });
    cpuid.and(follow_clock(helper, first))
}

/// Gives `helper` processor 0's TSC rate and offset: what [`follow`] sets
/// whatever KVM does with the CPUID, and what is set again after each set
/// of the processors' TSCs (a resume, a save while held).
pub fn follow_clock(helper: &VcpuFd, first: &VcpuFd) -> anyhow::Result<()> {
    let rate = match first.get_tsc_khz() {
        Ok(khz) if helper.get_tsc_khz().ok() != Some(khz) => helper
            .set_tsc_khz(khz)
            .context("the helper does not take processor 0's TSC rate"),
        _ => Ok(()),
    };
    let mut offset = 0;
    let offset = tsc_offset(first, GET_DEVICE_ATTR, &mut offset)
        .context("cannot read processor 0's TSC offset")
        .and_then(|()| {
            tsc_offset(helper, SET_DEVICE_ATTR, &mut offset)
                .context("the helper does not take processor 0's TSC offset")
        });
    rate.and(offset)
}

/// Sets the machine's clock again as `run_on` set it, once the helper has
/// taken processor 0's TSC after it: KVM works its masterclock out at a set
/// of the clock, and otherwise only as the processor whose TSC write matched
/// them all next enters the guest, which the helper, never run, never does.
pub fn clock_again(vm: &VmFd, still: &Still) -> anyhow::Result<()> {
    let mut clock = still.clock;
    clock.flags = 0;
    vm.set_clock(&clock)
        .context("cannot set the machine's clock again")
}

/// Sets the machine's clock again to what it reads, once the helper has
/// taken processor 0's TSC at a start or a restore: for the reason
/// [`clock_again`] gives. The clock is set to the value it had a moment
/// before, which no guest sees: none has run since.
pub fn clock_set_again(vm: &VmFd) -> anyhow::Result<()> {
    let mut clock = vm.get_clock().context("cannot read the machine's clock")?;
    clock.flags = 0;
    vm.set_clock(&clock)
        .context("cannot set the machine's clock again")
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
mod carried_words_tests {
    use super::Carried;

    /// What a worker hands a vmm is read back as what it learned.
    #[test]
    fn what_a_host_carries_goes_through_its_words() {
        for (shadow_stacks, indirect_branches) in
            [(false, false), (false, true), (true, true), (true, false)]
        {
            let carried = Carried {
                shadow_stacks,
                indirect_branches,
            };
            let back = Carried::of_words(&carried.words()).expect("its own words");
            assert_eq!(
                (back.shadow_stacks, back.indirect_branches),
                (shadow_stacks, indirect_branches)
            );
        }
        assert!(Carried::of_words("nothing,shadow-stacks").is_err());
        assert!(Carried::of_words("").is_err());
    }

    /// The host's facts in the words a worker hands over are read back
    /// whole; words lacking one, or of another kind, are refused.
    #[test]
    fn the_host_s_facts_go_through_their_words() {
        let (carried, msrs, vmx) = super::host_of_words(
            "carried=shadow-stacks,indirect-branches msrs=10,1b,6a0 vmx=480:da040000000012,481:ff00000016",
        )
        .expect("facts");
        assert!(carried.shadow_stacks && carried.indirect_branches);
        assert_eq!(msrs, [0x10, 0x1b, 0x6a0]);
        assert_eq!(
            vmx.iter()
                .map(|msr| (msr.index, msr.data))
                .collect::<Vec<_>>(),
            [(0x480, 0x00da_0400_0000_0012), (0x481, 0x00ff_0000_0016)]
        );
        let (_, msrs, vmx) =
            super::host_of_words("carried=nothing msrs=none vmx=none").expect("facts");
        assert!(msrs.is_empty() && vmx.is_empty());
        for wrong in [
            "carried=nothing msrs=none",
            "carried=nothing msrs=zz vmx=none",
            "carried=nothing msrs=none vmx=none other=1",
            "",
        ] {
            assert!(super::host_of_words(wrong).is_err(), "{wrong:?}");
        }
    }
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
        assert!(check_features(&[entry(1, 0b0010, 0)], &host, None).is_ok());
        let refused =
            check_features(&[entry(1, 0b1010, 0)], &host, None).expect_err("the host lacks bit 3");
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
            .set_cpuid2(&cpu::cpuid(&kvm, 0, 1, cpu::Guest::Kernel).expect("this host's CPUID"))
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

    /// A nested state holds a hypervisor where any of its flags is set, or,
    /// on VMX, where its VMXON region is not all ones; else nothing, and
    /// nothing is carried.
    #[test]
    fn a_nested_state_holds_a_hypervisor_where_vmx_is_on_or_its_guest_runs() {
        let header = |flags: u16, format: u16, vmxon: u64| {
            let mut state = vec![0u8; 128];
            state[0..2].copy_from_slice(&flags.to_le_bytes());
            state[2..4].copy_from_slice(&format.to_le_bytes());
            state[4..8].copy_from_slice(&128u32.to_le_bytes());
            state[8..16].copy_from_slice(&vmxon.to_le_bytes());
            state
        };
        assert!(!holds_a_hypervisor(&header(0, 0, u64::MAX)), "VMX off");
        assert!(
            holds_a_hypervisor(&header(0, 0, 0x3000)),
            "VMX on, no VMCS of its own"
        );
        assert!(
            holds_a_hypervisor(&header(1, 0, 0x3000)),
            "inside its own guest, VMX"
        );
        assert!(
            !holds_a_hypervisor(&header(0x100, 1, 0)),
            "SVM, no guest of its own running"
        );
        assert!(
            holds_a_hypervisor(&header(0x101, 1, 0)),
            "inside its own guest, SVM"
        );
        assert!(
            holds_a_hypervisor(&header(0, 1, 0)),
            "SVM, caught between CLGI and STGI"
        );
        assert!(!holds_a_hypervisor(&[]), "nothing given");
    }

    /// On KVM, AMD: a processor with SVM on (EFER.SVME) and its host save
    /// area set (VM_HSAVE_PA), and no guest of its own running, is saved and
    /// restored with both: SVM's being on is in its special registers and its
    /// MSRs, and nothing nested is carried (the state stays of version 1).
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn on_kvm_a_processor_with_svm_on_is_restored_with_it() {
        const VM_HSAVE_PA: u32 = 0xc001_0117;
        let kvm = Kvm::new().expect("KVM");
        let host = Host::new(&kvm).expect("the host");
        let cpuid = cpu::cpuid(&kvm, 0, 1, cpu::Guest::Kernel).expect("this host's CPUID");
        let svm = cpuid
            .as_slice()
            .iter()
            .any(|entry| entry.function == 0x8000_0001 && entry.ecx & (1 << 2) != 0);
        if !svm {
            println!("virtax-try: this host's KVM gives no SVM: nothing to try here");
            return;
        }
        let made = || {
            let vm = kvm.create_vm().expect("a VM");
            super::super::create(&vm, crate::fitting::InterruptController::GicV3, 1)
                .expect("its interrupt controllers");
            vm
        };
        let saving = made();
        let first = saving.create_vcpu(0).expect("processor 0");
        first.set_cpuid2(&cpuid).expect("KVM takes it");
        let mut sregs = first.get_sregs().expect("its special registers");
        sregs.efer |= EFER_SVME;
        first.set_sregs(&sregs).expect("KVM takes SVM on");
        let hsave = Msrs::from_entries(&[kvm_msr_entry {
            index: VM_HSAVE_PA,
            data: 0x7000,
            ..Default::default()
        }])
        .expect("one MSR");
        assert_eq!(first.set_msrs(&hsave).expect("KVM takes it"), 1);
        let saved = save_processor(&first, &host).expect("processor 0 is saved");
        assert!(
            saved.nested.is_empty(),
            "no guest of its own runs: nothing nested"
        );

        let restoring = made();
        let zero = restoring.create_vcpu(0).expect("processor 0");
        restore_processor(&zero, &saved, &host).expect("restored");
        let sregs = zero.get_sregs().expect("its special registers");
        assert_ne!(sregs.efer & EFER_SVME, 0, "SVM is on");
        let mut read = Msrs::from_entries(&[kvm_msr_entry {
            index: VM_HSAVE_PA,
            ..Default::default()
        }])
        .expect("one MSR");
        zero.get_msrs(&mut read).expect("read");
        assert_eq!(read.as_slice()[0].data, 0x7000, "its host save area");
    }

    /// On KVM: a saved nested state larger than this vmm keeps, its header
    /// of this host's kind and its length, is refused as a register the host
    /// does not take (NotTaken), in words, as every refusal of a state is,
    /// and not as a fault.
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn on_kvm_a_nested_state_larger_than_this_vmm_keeps_is_not_taken() {
        let kvm = Kvm::new().expect("KVM");
        let host = Host::new(&kvm).expect("the host");
        let Some(format) = host_format(&host.cpuid).filter(|_| host.nested) else {
            println!("virtax-try: this host's KVM gives neither VMX nor SVM: nothing to try here");
            return;
        };
        let vm = kvm.create_vm().expect("a VM");
        super::super::create(&vm, crate::fitting::InterruptController::GicV3, 1)
            .expect("its interrupt controllers");
        let vcpu = vm.create_vcpu(0).expect("processor 0");
        let room = kvm_ioctls::KvmNestedStateBuffer::empty().as_bytes().len();
        let mut nested = vec![0u8; room + 4096];
        nested[2..4].copy_from_slice(&format.to_le_bytes());
        let size = u32::try_from(nested.len()).expect("small");
        nested[4..8].copy_from_slice(&size.to_le_bytes());
        let saved = saved::Processor {
            nested,
            ..Default::default()
        };
        let refused = set_nested_state(&vcpu, &saved, &host).expect_err("refused");
        assert!(
            refused.downcast_ref::<crate::vm::NotTaken>().is_some(),
            "refused as not taken: {refused:#}"
        );
        assert!(
            format!("{refused:#}").contains("where this vmm keeps"),
            "{refused:#}"
        );
    }

    /// A processor saved with SVM on ran a hypervisor of its machine's own,
    /// though it held nothing nested (an SVM hypervisor between its guest's
    /// runs); one saved with a nested state did; one with neither did not.
    #[test]
    fn a_processor_saved_with_svm_on_or_a_nested_state_ran_a_hypervisor() {
        let with = |efer: u64, nested: Vec<u8>| saved::Processor {
            sregs: bytes(&kvm_bindings::kvm_sregs {
                efer,
                ..Default::default()
            }),
            nested,
            ..Default::default()
        };
        assert!(ran_a_hypervisor(&with(EFER_SVME | 0x500, Vec::new())));
        assert!(ran_a_hypervisor(&with(0x500, vec![1])));
        assert!(!ran_a_hypervisor(&with(0x500, Vec::new())));
    }

    /// A saved nested state of the other vendor's, or whose header says
    /// another length than was kept, is refused in words before KVM sees it.
    #[test]
    fn a_nested_state_of_another_kind_or_length_is_refused_in_words() {
        let state = |format: u16, size: u32, len: usize| {
            let mut bytes = vec![0u8; len];
            bytes[2..4].copy_from_slice(&format.to_le_bytes());
            bytes[4..8].copy_from_slice(&size.to_le_bytes());
            bytes
        };
        assert_eq!(not_of(&state(FORMAT_VMX, 128, 128), Some(FORMAT_VMX)), None);
        assert_eq!(
            not_of(&state(FORMAT_SVM, 4224, 4224), Some(FORMAT_SVM)),
            None
        );
        let refused = |bytes: &[u8], format| not_of(bytes, format).expect("refused");
        assert_eq!(
            refused(&state(FORMAT_VMX, 128, 128), Some(FORMAT_SVM)),
            "it was saved by Intel's VMX, and this host gives AMD's SVM"
        );
        assert_eq!(
            refused(&state(FORMAT_SVM, 4224, 4224), None),
            "it was saved by AMD's SVM, and this host gives neither VMX nor SVM"
        );
        assert_eq!(
            refused(&state(FORMAT_SVM, 4224, 128), Some(FORMAT_SVM)),
            "its header says 4224 bytes, and 128 were kept"
        );
        assert_eq!(
            refused(&[0; 8], Some(FORMAT_VMX)),
            "8 bytes were kept, less than the 128 of its header"
        );
    }

    /// On KVM, on AMD: a processor in system management mode that holds
    /// something of a hypervisor of its own (here its global interrupt flag
    /// clear, with SVM on) is not saved, in the operator's words: KVM could
    /// not be given both back. Asked without that hypervisor, it is saved
    /// in system management mode with nothing of it.
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn on_kvm_a_processor_in_smm_holding_a_hypervisor_is_not_saved() {
        let kvm = Kvm::new().expect("KVM");
        let host = Host::new(&kvm).expect("the host");
        if host_format(&host.cpuid) != Some(FORMAT_SVM) || !host.nested {
            println!("virtax-try: this host's KVM gives no SVM: nothing to try here");
            return;
        }
        let vm = kvm.create_vm().expect("a VM");
        super::super::create(&vm, crate::fitting::InterruptController::GicV3, 1)
            .expect("its interrupt controllers");
        let vcpu = vm.create_vcpu(0).expect("processor 0");
        vcpu.set_cpuid2(&host.cpuid).expect("KVM takes it");
        let mut sregs = vcpu.get_sregs().expect("its special registers");
        sregs.efer |= EFER_SVME;
        vcpu.set_sregs(&sregs).expect("KVM takes SVM on");
        let mut events = vcpu.get_vcpu_events().expect("its events");
        events.flags |= kvm_bindings::KVM_VCPUEVENT_VALID_SMM;
        events.smi.smm = 1;
        vcpu.set_vcpu_events(&events).expect("in SMM");
        let mut buffer = kvm_ioctls::KvmNestedStateBuffer::empty();
        let header = buffer.as_mut_bytes();
        header[..8].fill(0);
        header[2..4].copy_from_slice(&FORMAT_SVM.to_le_bytes());
        header[4..8].copy_from_slice(&u32::try_from(NESTED_HEADER).expect("small").to_le_bytes());
        vcpu.set_nested_state(&buffer)
            .expect("its global interrupt flag clear");
        let refused = save_processor(&vcpu, &host).expect_err("not saved");
        assert!(
            refused.downcast_ref::<crate::vm::HeldInSmm>().is_some(),
            "{refused:#}"
        );
        assert!(
            format!("{refused:#}").contains("stop it, which boots it from its disks"),
            "the operator's words: {refused:#}"
        );
        let (without, left_out) = save_processor_as(&vcpu, &host, crate::vm::InSmm::LetGo)
            .expect("saved without its hypervisor, as asked");
        assert!(left_out, "it says it was taken without it");
        assert!(
            without.nested.is_empty(),
            "nothing of the hypervisor is kept"
        );
        let events: kvm_vcpu_events = read(&without.events, "pending events").expect("its events");
        assert_eq!(events.smi.smm, 1, "it stays in system management mode");
    }

    /// On KVM: the VMX capabilities this host gives are taken by it, and
    /// one that asks a control this host does not give is refused, named. A
    /// host that gives no VMX (AMD) refuses any.
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn on_kvm_vmx_capabilities_are_taken_where_they_ask_no_more_than_kvm_gives() {
        const TRUE_PINBASED: u32 = 0x48d;
        let given = vmx_capabilities();
        if given.is_empty() {
            let one = [saved::Msr {
                index: TRUE_PINBASED,
                data: 0,
            }];
            assert_eq!(
                vmx_taken(&one),
                Err(String::from("this host gives its machines no VMX"))
            );
            println!("virtax-try: this host's KVM gives no VMX: only its refusal is tried");
            return;
        }
        assert_eq!(vmx_taken(&given), Ok(()), "its own are taken");
        let more: Vec<saved::Msr> = given
            .iter()
            .map(|msr| match msr.index {
                TRUE_PINBASED => saved::Msr {
                    index: msr.index,
                    data: msr.data | (1 << 63),
                },
                _ => *msr,
            })
            .collect();
        let refused = vmx_taken(&more).expect_err("a control it does not give is refused");
        assert!(refused.contains("0x48d"), "{refused}");
    }

    /// The flags and the first header field (vmxon_pa on VMX, the VMCB's
    /// address on SVM) of the nested state KVM holds for `vcpu` now.
    fn nested_now(vcpu: &VcpuFd) -> (u16, u64) {
        let mut buffer = kvm_ioctls::KvmNestedStateBuffer::empty();
        vcpu.nested_state(&mut buffer).expect("its nested state");
        let bytes = buffer.as_bytes();
        (
            u16::from_le_bytes([bytes[0], bytes[1]]),
            u64::from_le_bytes(bytes[8..16].try_into().expect("eight bytes")),
        )
    }

    /// The memory of a machine of 2 MiB that runs a hypervisor of its own,
    /// its page tables for long mode written.
    fn nesting() -> vm_memory::GuestMemoryMmap {
        let memory = vm_memory::GuestMemoryMmap::<()>::from_ranges(&[(
            vm_memory::GuestAddress(0),
            0x20_0000,
        )])
        .expect("memory");
        cpu::long_mode(&memory).expect("its page tables");
        memory
    }

    fn nesting_vm(kvm: &Kvm, memory: &vm_memory::GuestMemoryMmap) -> VmFd {
        let vm = kvm.create_vm().expect("a VM");
        super::super::create(&vm, crate::fitting::InterruptController::GicV3, 1)
            .expect("its interrupt controllers");
        crate::vm::memory::register(&vm, memory).expect("its slots");
        vm
    }

    /// On KVM, on AMD: a processor caught inside its own guest (L1 ran
    /// VMRUN, and its L2 came out to this vmm on an `out` L1 does not
    /// intercept) is saved with its nested state, in guest mode, and is
    /// restored so: the CPUID its L2 runs next is L1's to see, and L1 runs on
    /// from its VMRUN. Restored without it, the processor would run L2's code
    /// as if it were L1's.
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn on_kvm_a_processor_caught_inside_its_own_guest_is_restored_inside_it() {
        use vm_memory::{Bytes, GuestAddress};
        const VM_HSAVE_PA: u32 = 0xc001_0117;
        const L1: u64 = 0x1_0000;
        const VMCB: u64 = 0x2_0000;
        const HSAVE: u64 = 0x3_0000;
        const L2: u64 = 0x4_0000;
        const GUEST_MODE: u16 = 0x1;
        let kvm = Kvm::new().expect("KVM");
        let host = Host::new(&kvm).expect("the host");
        let cpuid = cpu::cpuid(&kvm, 0, 1, cpu::Guest::Kernel).expect("this host's CPUID");
        let svm = cpuid
            .as_slice()
            .iter()
            .any(|entry| entry.function == 0x8000_0001 && entry.ecx & (1 << 2) != 0);
        if !svm || !host.nested {
            println!("virtax-try: this host's KVM gives no SVM: nothing to try here");
            return;
        }
        let memory = nesting();
        let at = |offset: u64| GuestAddress(VMCB + offset);
        // L1: mov eax, VMCB; vmrun; out 0x81, al; jmp $.
        memory
            .write_slice(
                &[
                    0xb8, 0x00, 0x00, 0x02, 0x00, 0x0f, 0x01, 0xd8, 0xe6, 0x81, 0xeb, 0xfe,
                ],
                GuestAddress(L1),
            )
            .expect("L1's code");
        // L2: out 0x80, al; cpuid; out 0x82, al; jmp $.
        memory
            .write_slice(
                &[0xe6, 0x80, 0x0f, 0xa2, 0xe6, 0x82, 0xeb, 0xfe],
                GuestAddress(L2),
            )
            .expect("L2's code");
        // Its control area: CPUID and VMRUN intercepted, ASID 1.
        memory.write_obj(1u32 << 18, at(0x0c)).expect("intercepts");
        memory.write_obj(1u32, at(0x10)).expect("intercepts");
        memory.write_obj(1u32, at(0x58)).expect("its ASID");
        // Its save area: L2 in long mode on L1's own page tables.
        let segment = |offset: u64, selector: u16, attributes: u16, limit: u32| {
            memory.write_obj(selector, at(offset)).expect("selector");
            memory
                .write_obj(attributes, at(offset + 2))
                .expect("attributes");
            memory.write_obj(limit, at(offset + 4)).expect("limit");
            memory.write_obj(0u64, at(offset + 8)).expect("base");
        };
        for data in [0x400, 0x420, 0x430, 0x440, 0x450] {
            segment(data, 0x10, 0xc93, 0xffff_ffff);
        }
        segment(0x410, 0x08, 0xa9b, 0xffff_ffff);
        segment(0x490, 0x18, 0x08b, 0x67);
        memory.write_obj(31u32, at(0x464)).expect("its GDT's limit");
        memory
            .write_obj(super::super::layout::GDT, at(0x468))
            .expect("its GDT");
        memory
            .write_obj(super::super::layout::IDT, at(0x488))
            .expect("its IDT");
        memory.write_obj(0x1500u64, at(0x4d0)).expect("EFER");
        memory.write_obj(0x20u64, at(0x548)).expect("CR4");
        memory
            .write_obj(super::super::layout::PML4, at(0x550))
            .expect("CR3");
        memory.write_obj(0x8000_0031u64, at(0x558)).expect("CR0");
        memory.write_obj(0x400u64, at(0x560)).expect("DR7");
        memory.write_obj(0xffff_0ff0u64, at(0x568)).expect("DR6");
        memory.write_obj(2u64, at(0x570)).expect("RFLAGS");
        memory.write_obj(L2, at(0x578)).expect("RIP");
        memory.write_obj(L2 + 0x8000, at(0x5d8)).expect("RSP");
        memory
            .write_obj(0x0007_0406_0007_0406u64, at(0x668))
            .expect("PAT");

        let saving = nesting_vm(&kvm, &memory);
        let mut first = saving.create_vcpu(0).expect("processor 0");
        first.set_cpuid2(&cpuid).expect("KVM takes it");
        cpu::msrs(&first).expect("its MSRs");
        cpu::registers(&first, L1).expect("long mode");
        let mut sregs = first.get_sregs().expect("its special registers");
        sregs.efer |= EFER_SVME;
        first.set_sregs(&sregs).expect("KVM takes SVM on");
        let hsave = Msrs::from_entries(&[kvm_msr_entry {
            index: VM_HSAVE_PA,
            data: HSAVE,
            ..Default::default()
        }])
        .expect("one MSR");
        assert_eq!(first.set_msrs(&hsave).expect("KVM takes it"), 1);
        match first.run().expect("the processor runs") {
            kvm_ioctls::VcpuExit::IoOut(0x80, _) => {}
            other => panic!("L2 did not come to its out: {other:?}"),
        }
        // The out is done as the vmm does before it saves: one entry that
        // runs nothing.
        first.set_kvm_immediate_exit(1);
        let _ = first.run();
        first.set_kvm_immediate_exit(0);
        assert_eq!(
            nested_now(&first).0 & GUEST_MODE,
            GUEST_MODE,
            "caught in L2"
        );
        let saved = save_processor(&first, &host).expect("processor 0 is saved");
        assert!(!saved.nested.is_empty(), "its nested state is kept");

        let restoring = nesting_vm(&kvm, &memory);
        let mut zero = restoring.create_vcpu(0).expect("processor 0");
        restore_processor(&zero, &saved, &host).expect("restored");
        assert_eq!(
            nested_now(&zero),
            (nested_now(&first).0, VMCB),
            "inside L2 again, under the same VMCB"
        );
        match zero.run().expect("the processor runs") {
            kvm_ioctls::VcpuExit::IoOut(0x81, _) => {}
            other => panic!("L1 did not see its L2's CPUID: {other:?}"),
        }
    }

    /// On KVM, on Intel: a processor that ran VMXON is saved with its VMXON
    /// region and restored with it: after the restore it is still in VMX
    /// operation there. Restored without it, its VMX would be off.
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn on_kvm_a_processor_after_vmxon_is_restored_in_vmx_operation() {
        use vm_memory::{Bytes, GuestAddress};
        const FEATURE_CONTROL: u32 = 0x3a;
        const VMX_BASIC: u32 = 0x480;
        const L1: u64 = 0x1_0000;
        const VMXON: u64 = 0x2_0000;
        const POINTER: u64 = 0x2_1000;
        let kvm = Kvm::new().expect("KVM");
        let host = Host::new(&kvm).expect("the host");
        let cpuid = cpu::cpuid(&kvm, 0, 1, cpu::Guest::Kernel).expect("this host's CPUID");
        let vmx = cpuid
            .as_slice()
            .iter()
            .any(|entry| entry.function == 1 && entry.ecx & (1 << 5) != 0);
        if !vmx || !host.nested {
            println!("virtax-try: this host's KVM gives no VMX: nothing to try here");
            return;
        }
        let memory = nesting();
        // mov eax, POINTER; vmxon [rax]; out 0x80, al; jmp $.
        memory
            .write_slice(
                &[
                    0xb8, 0x00, 0x10, 0x02, 0x00, 0xf3, 0x0f, 0xc7, 0x30, 0xe6, 0x80, 0xeb, 0xfe,
                ],
                GuestAddress(L1),
            )
            .expect("L1's code");
        memory
            .write_obj(VMXON, GuestAddress(POINTER))
            .expect("the region's address");

        let saving = nesting_vm(&kvm, &memory);
        let mut first = saving.create_vcpu(0).expect("processor 0");
        first.set_cpuid2(&cpuid).expect("KVM takes it");
        cpu::msrs(&first).expect("its MSRs");
        let control = Msrs::from_entries(&[kvm_msr_entry {
            index: FEATURE_CONTROL,
            data: 0x5,
            ..Default::default()
        }])
        .expect("one MSR");
        assert_eq!(first.set_msrs(&control).expect("KVM takes it"), 1);
        let mut basic = Msrs::from_entries(&[kvm_msr_entry {
            index: VMX_BASIC,
            ..Default::default()
        }])
        .expect("one MSR");
        first.get_msrs(&mut basic).expect("read");
        let revision = (basic.as_slice()[0].data & 0x7fff_ffff) as u32;
        memory
            .write_obj(revision, GuestAddress(VMXON))
            .expect("the region's revision");
        cpu::registers(&first, L1).expect("long mode");
        let mut sregs = first.get_sregs().expect("its special registers");
        sregs.cr0 = 0x8000_0031;
        sregs.cr4 |= 1 << 13;
        first.set_sregs(&sregs).expect("KVM takes VMX on");
        match first.run().expect("the processor runs") {
            kvm_ioctls::VcpuExit::IoOut(0x80, _) => {}
            other => panic!("L1 did not come past its VMXON: {other:?}"),
        }
        first.set_kvm_immediate_exit(1);
        let _ = first.run();
        first.set_kvm_immediate_exit(0);
        assert_eq!(nested_now(&first).1, VMXON, "in VMX operation");
        let saved = save_processor(&first, &host).expect("processor 0 is saved");
        assert!(!saved.nested.is_empty(), "its VMXON region is kept");

        let restoring = nesting_vm(&kvm, &memory);
        let zero = restoring.create_vcpu(0).expect("processor 0");
        restore_processor(&zero, &saved, &host).expect("restored");
        assert_eq!(
            nested_now(&zero).1,
            VMXON,
            "still in VMX operation, on the same region"
        );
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
            .set_cpuid2(&cpu::cpuid(&kvm, 0, 1, cpu::Guest::Kernel).expect("this host's CPUID"))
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
                vcpu.set_cpuid2(
                    &cpu::cpuid(&kvm, u32::from(id), 2, cpu::Guest::Kernel)
                        .expect("this host's CPUID"),
                )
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
                "this host's KVM keeps no masterclock (its clocksource is not the TSC): that a hold leaves the clock stable, and that each processor's TSC goes on from where it was held, are not tested here",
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
        // A host with no masterclock may move a processor's TSC as its
        // thread is taken up on another of the host's processors: what it
        // reads after the set-back need not follow what was held.
        if masterclock {
            for (vcpu, held) in vcpus.iter().zip(&still.processors) {
                let (now, was) = (tsc(vcpu), held.tsc);
                assert!(
                    now >= was && now - was < khz * 10,
                    "each TSC goes on from where it was held, not 300 ms later: {was} then {now} at {khz} kHz"
                );
            }
        }
    }

    /// On KVM: the helper of a machine's refill (`vm::refill`), set as
    /// processor 0 after each write of the processors' TSCs (a start, a
    /// restore, a resume), leaves the clock KVM gives the machine (kvm-clock's
    /// masterclock, KVM_CLOCK_TSC_STABLE) as a machine without it has it, also
    /// when it is given processor 0's rate and offset and not its CPUID; a
    /// helper left out of a write turns it off.
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn on_kvm_the_refill_s_helper_keeps_the_machine_s_clock_at_a_start_a_restore_and_a_resume() {
        let kvm = Kvm::new().expect("KVM");
        let host = Host::new(&kvm).expect("the host");
        let machine = |helper: bool| {
            let vm = kvm.create_vm().expect("a VM");
            super::super::create(&vm, crate::fitting::InterruptController::GicV3, 2)
                .expect("its interrupt controllers");
            let vcpus: Vec<VcpuFd> = (0..2u8)
                .map(|id| {
                    let vcpu = vm.create_vcpu(u64::from(id)).expect("a processor");
                    vcpu.set_cpuid2(
                        &cpu::cpuid(&kvm, u32::from(id), 2, cpu::Guest::Kernel)
                            .expect("this host's CPUID"),
                    )
                    .expect("KVM takes it");
                    cpu::msrs(&vcpu).expect("its MSRs");
                    vcpu
                })
                .collect();
            let helper = helper.then(|| vm.create_vcpu(2).expect("the helper"));
            (vm, vcpus, helper)
        };
        // KVM works its masterclock out again when its clock is set.
        let stable = |vm: &VmFd| {
            let mut clock = vm.get_clock().expect("the clock reads");
            clock.flags = 0;
            vm.set_clock(&clock).expect("the clock is set");
            vm.get_clock().expect("the clock reads").flags & kvm_bindings::KVM_CLOCK_TSC_STABLE != 0
        };
        let (without, _, _) = machine(false);
        if !stable(&without) {
            crate::lacking::lacks(
                "this host's KVM keeps no masterclock for any machine (its own clocksource is not the TSC): nothing to compare",
            );
            return;
        }

        // A start: made, and set as processor 0.
        let (vm, vcpus, helper) = machine(true);
        let helper = helper.expect("a helper");
        follow(&helper, &vcpus[0]).expect("set as processor 0");
        assert!(stable(&vm), "at a start, with the helper made");

        // A restore of processors that counted a long while: their TSCs are
        // far from what KVM gave the helper as it was made.
        let saved: Vec<saved::Processor> = vcpus
            .iter()
            .map(|vcpu| {
                let mut saved = save_processor(vcpu, &host).expect("saved");
                for msr in &mut saved.msrs {
                    if msr.index == TSC {
                        msr.data = 9_000_000_000_000_000;
                    }
                }
                saved
            })
            .collect();
        for follows in [false, true] {
            let (vm, restored, helper) = machine(true);
            let helper = helper.expect("a helper");
            for (vcpu, saved) in restored.iter().zip(&saved) {
                restore_processor(vcpu, saved, &host).expect("restored");
            }
            if follows {
                follow(&helper, &restored[0]).expect("set as processor 0");
            }
            assert_eq!(
                stable(&vm),
                follows,
                "at a restore, the helper set as processor 0: {follows}"
            );
        }

        // A helper whose CPUID KVM refused: `follow` sets its rate and offset
        // all the same, and the clock stays as it was, at a start and at a
        // restore.
        let (vm, vcpus, helper) = machine(true);
        let helper = helper.expect("a helper");
        follow_clock(&helper, &vcpus[0]).expect("its rate and offset");
        assert!(
            stable(&vm),
            "at a start, the helper given processor 0's rate and offset and no CPUID"
        );
        let (vm, restored, helper) = machine(true);
        let helper = helper.expect("a helper");
        for (vcpu, saved) in restored.iter().zip(&saved) {
            restore_processor(vcpu, saved, &host).expect("restored");
        }
        follow_clock(&helper, &restored[0]).expect("its rate and offset");
        assert!(
            stable(&vm),
            "at a restore, the helper given processor 0's rate and offset and no CPUID"
        );

        // A resume: the clocks read at the hold and set back, the helper among
        // the processors or not.
        for among in [false, true] {
            let (vm, vcpus, helper) = machine(true);
            let helper = helper.expect("a helper");
            follow(&helper, &vcpus[0]).expect("set as processor 0");
            let mut clocked: Vec<&VcpuFd> = vcpus.iter().collect();
            if among {
                clocked.push(&helper);
            }
            let held = still(&vm, &clocked).expect("read");
            std::thread::sleep(std::time::Duration::from_millis(50));
            run_on(&vm, &clocked, &held).expect("set back");
            assert_eq!(
                stable(&vm),
                among,
                "at a resume, the helper among the processors: {among}"
            );
        }
    }

    /// Two processors and a helper, made as a machine's are, the helper set
    /// as processor 0 at the start: their VM, the processors, the helper.
    fn helped(kvm: &Kvm) -> (VmFd, Vec<VcpuFd>, VcpuFd) {
        let vm = kvm.create_vm().expect("a VM");
        super::super::create(&vm, crate::fitting::InterruptController::GicV3, 2)
            .expect("its interrupt controllers");
        let vcpus: Vec<VcpuFd> = (0..2u8)
            .map(|id| {
                let vcpu = vm.create_vcpu(u64::from(id)).expect("a processor");
                vcpu.set_cpuid2(
                    &cpu::cpuid(kvm, u32::from(id), 2, cpu::Guest::Kernel)
                        .expect("this host's CPUID"),
                )
                .expect("KVM takes it");
                cpu::msrs(&vcpu).expect("its MSRs");
                vcpu
            })
            .collect();
        let helper = vm.create_vcpu(2).expect("the helper");
        follow(&helper, &vcpus[0]).expect("set as processor 0");
        (vm, vcpus, helper)
    }

    fn msr(vcpu: &VcpuFd, index: u32) -> u64 {
        let mut msrs = Msrs::from_entries(&[kvm_msr_entry {
            index,
            ..Default::default()
        }])
        .expect("one MSR");
        assert_eq!(vcpu.get_msrs(&mut msrs).expect("it reads"), 1);
        msrs.as_slice()[0].data
    }

    /// On KVM: the helper of a machine's refill is a favour to its clocks,
    /// never a condition. One whose every call fails (here its file is made
    /// /dev/null under it) leaves a set-back after a hold (a resume, a save
    /// while held) as one without a refill: the processors' TSCs go on from
    /// where they were held, their deadlines are set back, KVM's clock goes
    /// on from the hold, and the clocks read again after it, as a save does.
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn on_kvm_a_helper_whose_clock_cannot_be_set_leaves_a_set_back_as_without_it() {
        use std::os::fd::AsRawFd;
        let kvm = Kvm::new().expect("KVM");
        let (vm, vcpus, helper) = helped(&kvm);
        let null = std::fs::File::open("/dev/null").expect("/dev/null");
        // SAFETY: dup2 onto the helper's own open descriptor: it stays open,
        // now /dev/null, and is closed once, by the helper's drop.
        assert!(unsafe { libc::dup2(null.as_raw_fd(), helper.as_raw_fd()) } >= 0);
        assert!(
            follow_clock(&helper, &vcpus[0]).is_err(),
            "its clock cannot be set"
        );
        let held: Vec<&VcpuFd> = vcpus.iter().collect();
        let deadlines: Vec<u64> = vcpus
            .iter()
            .map(|vcpu| {
                // Its local APIC's timer in TSC-deadline mode, unmasked: KVM
                // takes a deadline only then.
                let mut lapic = vcpu.get_lapic().expect("its local APIC");
                let lvtt = (0xec_u32 | (0b10 << 17)).to_le_bytes();
                for (at, byte) in lvtt.iter().enumerate() {
                    lapic.regs[0x320 + at] = i8::from_le_bytes([*byte]);
                }
                vcpu.set_lapic(&lapic).expect("its local APIC is set");
                let deadline = msr(vcpu, TSC).wrapping_add(1 << 40);
                let msrs = Msrs::from_entries(&[kvm_msr_entry {
                    index: TSC_DEADLINE,
                    data: deadline,
                    ..Default::default()
                }])
                .expect("one MSR");
                assert_eq!(vcpu.set_msrs(&msrs).expect("it is set"), 1);
                deadline
            })
            .collect();
        let still = still(&vm, &held).expect("read");
        let khz = u64::from(vcpus[0].get_tsc_khz().expect("its rate"));
        std::thread::sleep(std::time::Duration::from_millis(300));
        crate::vm::set_back(&vm, &held, Some(&helper), &still)
            .expect("set back, the helper's failure said and no more");
        let clock = vm.get_clock().expect("the clock reads").clock;
        assert!(
            clock >= still.clock.clock && clock - still.clock.clock < 10_000_000,
            "KVM's clock goes on from the hold: {} then {clock} ns",
            still.clock.clock
        );
        for ((vcpu, held), deadline) in vcpus.iter().zip(&still.processors).zip(&deadlines) {
            let now = msr(vcpu, TSC);
            assert!(
                now >= held.tsc && now - held.tsc < khz * 10,
                "each TSC goes on from where it was held: {} then {now}",
                held.tsc
            );
            assert_eq!(
                msr(vcpu, TSC_DEADLINE),
                *deadline,
                "each deadline is set back"
            );
        }
        drop(super::still(&vm, &held).expect("the clocks read again, as a save reads them"));
    }

    /// On KVM: a machine held and set back with its helper kept out of the
    /// hold and set as processor 0 after it (a pause and a resume; a save
    /// while held) keeps the clock KVM gives it (kvm-clock's masterclock).
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn on_kvm_a_helper_set_after_a_set_back_keeps_the_machine_s_clock() {
        let kvm = Kvm::new().expect("KVM");
        let (vm, vcpus, helper) = helped(&kvm);
        // KVM works its masterclock out again when its clock is set.
        let stable = |vm: &VmFd| {
            let mut clock = vm.get_clock().expect("the clock reads");
            clock.flags = 0;
            vm.set_clock(&clock).expect("the clock is set");
            vm.get_clock().expect("the clock reads").flags & kvm_bindings::KVM_CLOCK_TSC_STABLE != 0
        };
        if !stable(&vm) {
            crate::lacking::lacks(
                "this host's KVM keeps no masterclock for any machine (its own clocksource is not the TSC): nothing to compare",
            );
            return;
        }
        let held: Vec<&VcpuFd> = vcpus.iter().collect();
        // A pause and a resume.
        let still = still(&vm, &held).expect("read");
        std::thread::sleep(std::time::Duration::from_millis(50));
        crate::vm::set_back(&vm, &held, Some(&helper), &still).expect("set back");
        assert!(
            stable(&vm),
            "after a resume, the helper set after the processors"
        );
        // A save while held: set back, then read again.
        let still = super::still(&vm, &held).expect("read");
        std::thread::sleep(std::time::Duration::from_millis(50));
        crate::vm::set_back(&vm, &held, Some(&helper), &still).expect("set back");
        drop(super::still(&vm, &held).expect("read again"));
        assert!(
            stable(&vm),
            "after a save while held, the helper set after the processors"
        );
        // And one left out of the set-back: what the helper is set for.
        let still = super::still(&vm, &held).expect("read");
        std::thread::sleep(std::time::Duration::from_millis(50));
        crate::vm::set_back(&vm, &held, None, &still).expect("set back");
        assert!(
            !stable(&vm),
            "a helper left as it was turns the machine's clock off"
        );
    }

    /// Runs each of `vcpus` once, to an `out`: what KVM asks of a processor
    /// (a masterclock update among it) is done as it enters the guest.
    fn entered(vm: &VmFd, vcpus: &mut [VcpuFd]) -> vm_memory::GuestMemoryMmap {
        let memory =
            vm_memory::GuestMemoryMmap::<()>::from_ranges(&[(vm_memory::GuestAddress(0), 0x10000)])
                .expect("memory");
        crate::vm::memory::register(vm, &memory).expect("its slots");
        // mov al, 0x5a; out 0x80, al
        vm_memory::Bytes::write_slice(
            &memory,
            &[0xb0, 0x5a, 0xe6, 0x80],
            vm_memory::GuestAddress(0x1000),
        )
        .expect("the code");
        for vcpu in vcpus.iter_mut() {
            run_once(vcpu);
        }
        memory
    }

    fn run_once(vcpu: &mut VcpuFd) {
        // An application processor waits for its start-up IPI otherwise.
        vcpu.set_mp_state(kvm_bindings::kvm_mp_state {
            mp_state: kvm_bindings::KVM_MP_STATE_RUNNABLE,
        })
        .expect("runnable");
        let mut sregs = vcpu.get_sregs().expect("its special registers");
        sregs.cs.base = 0;
        sregs.cs.selector = 0;
        vcpu.set_sregs(&sregs).expect("set");
        let mut regs = vcpu.get_regs().expect("its registers");
        regs.rip = 0x1000;
        regs.rflags = 2;
        vcpu.set_regs(&regs).expect("set");
        match vcpu.run().expect("it runs") {
            kvm_ioctls::VcpuExit::IoOut(0x80, _) => {}
            other => panic!("the processor did not come to its out: {other:?}"),
        }
    }

    /// The masterclock as a guest has it once its processors run again: the
    /// flag KVM gives, read with no set of the clock of the test's own.
    fn stable_as_run(vm: &VmFd, vcpus: &mut [VcpuFd]) -> bool {
        for vcpu in vcpus.iter_mut() {
            run_once(vcpu);
        }
        vm.get_clock().expect("the clock reads").flags & kvm_bindings::KVM_CLOCK_TSC_STABLE != 0
    }

    /// Holds `vcpus` and sets them back after 50 ms, as a pause and a resume
    /// do; `saved` reads them again between, as a save while held does.
    fn held_and_set_back(vm: &VmFd, vcpus: &[VcpuFd], helper: &VcpuFd, saved: bool) {
        let held: Vec<&VcpuFd> = vcpus.iter().collect();
        let mut still = still(vm, &held).expect("read");
        if saved {
            std::thread::sleep(std::time::Duration::from_millis(50));
            crate::vm::set_back(vm, &held, Some(helper), &still).expect("set back");
            still = super::still(vm, &held).expect("read again, as a save does");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        crate::vm::set_back(vm, &held, Some(helper), &still).expect("set back");
    }

    /// On KVM, as a guest has it: a machine with a refill's helper keeps the
    /// clock KVM gives it (kvm-clock's masterclock) once its processors run
    /// again after a start, a resume, and a save while held then a resume.
    /// No set of the clock of the test's own: KVM works the masterclock out
    /// again only at a set of the clock or as the processor that asked for it
    /// enters the guest, and the helper, which never runs, never does.
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn on_kvm_a_machine_with_a_helper_runs_on_with_its_clock_stable() {
        let kvm = Kvm::new().expect("KVM");
        // A machine without a helper says whether this host's KVM keeps a
        // masterclock at all.
        let plain = kvm.create_vm().expect("a VM");
        super::super::create(&plain, crate::fitting::InterruptController::GicV3, 2)
            .expect("its interrupt controllers");
        let mut plain_vcpus: Vec<VcpuFd> = (0..2u8)
            .map(|id| {
                let vcpu = plain.create_vcpu(u64::from(id)).expect("a processor");
                vcpu.set_cpuid2(
                    &cpu::cpuid(&kvm, u32::from(id), 2, cpu::Guest::Kernel)
                        .expect("this host's CPUID"),
                )
                .expect("KVM takes it");
                cpu::msrs(&vcpu).expect("its MSRs");
                vcpu
            })
            .collect();
        let _plain_memory = entered(&plain, &mut plain_vcpus);
        let (vm, mut vcpus, helper) = helped(&kvm);
        let _memory = entered(&vm, &mut vcpus);
        if !stable_as_run(&plain, &mut plain_vcpus) {
            crate::lacking::lacks(
                "this host's KVM keeps no masterclock for any machine (its own clocksource is not the TSC): nothing to compare",
            );
            return;
        }
        assert!(stable_as_run(&vm, &mut vcpus), "after a start");
        held_and_set_back(&vm, &vcpus, &helper, false);
        assert!(stable_as_run(&vm, &mut vcpus), "after a resume");
        held_and_set_back(&vm, &vcpus, &helper, true);
        assert!(
            stable_as_run(&vm, &mut vcpus),
            "after a save while held, then a resume"
        );

        // A restore, as `Built::restore` then `finish` do it: the processors
        // from the state (counting far from this host's TSC), the clock from
        // the state, and only then the helper set as processor 0.
        let host = Host::new(&kvm).expect("the host");
        let saved: Vec<saved::Processor> = vcpus
            .iter()
            .map(|vcpu| {
                let mut saved = save_processor(vcpu, &host).expect("saved");
                for msr in &mut saved.msrs {
                    if msr.index == TSC {
                        msr.data = 9_000_000_000_000_000;
                    }
                }
                saved
            })
            .collect();
        let clock = vm.get_clock().expect("the clock reads");
        let restoring = kvm.create_vm().expect("a VM");
        super::super::create(&restoring, crate::fitting::InterruptController::GicV3, 2)
            .expect("its interrupt controllers");
        let mut restored: Vec<VcpuFd> = (0..2u8)
            .map(|id| restoring.create_vcpu(u64::from(id)).expect("a processor"))
            .collect();
        let restored_helper = restoring.create_vcpu(2).expect("the helper");
        for (vcpu, saved) in restored.iter().zip(&saved) {
            restore_processor(vcpu, saved, &host).expect("restored");
        }
        restoring
            .set_clock(&kvm_clock_data {
                clock: clock.clock,
                ..Default::default()
            })
            .expect("the clock from the state");
        assert!(
            crate::vm::helper_follows(&restoring, &restored_helper, &restored[0]),
            "set as processor 0, as `finish` sets it"
        );
        let _restored_memory = entered(&restoring, &mut restored);
        assert!(
            stable_as_run(&restoring, &mut restored),
            "after a restore, the helper set after the clock"
        );

        // A restore into a VM whose masterclock is off before the restore's
        // writes (its processors counted apart): the restore puts them in
        // step, `finish` sets the helper as processor 0, and the clock is
        // stable as the machine runs.
        let off = kvm.create_vm().expect("a VM");
        super::super::create(&off, crate::fitting::InterruptController::GicV3, 2)
            .expect("its interrupt controllers");
        // Their CPUID as the state's: KVM takes no other once they have run.
        let mut off_vcpus: Vec<VcpuFd> = (0..2u8)
            .map(|id| {
                let vcpu = off.create_vcpu(u64::from(id)).expect("a processor");
                vcpu.set_cpuid2(
                    &cpu::cpuid(&kvm, u32::from(id), 2, cpu::Guest::Kernel)
                        .expect("this host's CPUID"),
                )
                .expect("KVM takes it");
                vcpu
            })
            .collect();
        let off_helper = off.create_vcpu(2).expect("the helper");
        let _off_memory = entered(&off, &mut off_vcpus);
        let apart = Msrs::from_entries(&[kvm_msr_entry {
            index: TSC,
            data: 1 << 40,
            ..Default::default()
        }])
        .expect("one MSR");
        assert_eq!(off_vcpus[1].set_msrs(&apart).expect("written"), 1);
        assert!(
            !stable_as_run(&off, &mut off_vcpus),
            "the VM's clock is off before the restore"
        );
        for (vcpu, saved) in off_vcpus.iter().zip(&saved) {
            restore_processor(vcpu, saved, &host).expect("restored");
        }
        off.set_clock(&kvm_clock_data {
            clock: clock.clock,
            ..Default::default()
        })
        .expect("the clock from the state");
        assert!(
            crate::vm::helper_follows(&off, &off_helper, &off_vcpus[0]),
            "set as processor 0, as `finish` sets it"
        );
        assert!(
            stable_as_run(&off, &mut off_vcpus),
            "after a restore into a VM whose clock was off before it"
        );

        // A machine restored whose helper was not set at its start (`follow`
        // failed: it runs without its refill, and its clock is off, the
        // helper counting apart): at a set-back the helper takes processor
        // 0's TSC, and the clock is stable again as the machine runs, though
        // KVM asks that of the processor whose write matched them all.
        let unset = kvm.create_vm().expect("a VM");
        super::super::create(&unset, crate::fitting::InterruptController::GicV3, 2)
            .expect("its interrupt controllers");
        let mut unset_vcpus: Vec<VcpuFd> = (0..2u8)
            .map(|id| unset.create_vcpu(u64::from(id)).expect("a processor"))
            .collect();
        let unset_helper = unset.create_vcpu(2).expect("the helper");
        for (vcpu, saved) in unset_vcpus.iter().zip(&saved) {
            restore_processor(vcpu, saved, &host).expect("restored");
        }
        unset
            .set_clock(&kvm_clock_data {
                clock: clock.clock,
                ..Default::default()
            })
            .expect("the clock from the state");
        let _unset_memory = entered(&unset, &mut unset_vcpus);
        assert!(
            !stable_as_run(&unset, &mut unset_vcpus),
            "a helper not set at a restore leaves the clock off"
        );
        held_and_set_back(&unset, &unset_vcpus, &unset_helper, false);
        assert!(
            stable_as_run(&unset, &mut unset_vcpus),
            "after a resume of a machine whose helper was not set at its start"
        );

        // And what it is for: a helper left as it was at a set-back turns
        // the clock off, as the guest has it.
        let held: Vec<&VcpuFd> = vcpus.iter().collect();
        let still = super::still(&vm, &held).expect("read");
        std::thread::sleep(std::time::Duration::from_millis(50));
        crate::vm::set_back(&vm, &held, None, &still).expect("set back");
        drop(held);
        assert!(
            !stable_as_run(&vm, &mut vcpus),
            "a helper left out of the set-back turns the machine's clock off"
        );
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
        let mut older = cpu::cpuid(&kvm, 0, 2, cpu::Guest::Kernel)
            .expect("this host's CPUID, for a room of two");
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
        let here = shown_here(&kvm, 2, &kernel_s_boot()).expect("this host's set");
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
            shown_here(&kvm, 2, &kernel_s_boot()).expect("this host's set"),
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
        assert!(check_features(&[entry(1, ours, (1 << 28) | (1 << 9))], &host, None).is_ok());
    }

    #[test]
    fn a_saved_structure_of_the_wrong_size_is_refused() {
        let wrong = read::<kvm_clock_data>(&[0; 12], "clock").expect_err("12 bytes are no clock");
        assert!(wrong.to_string().contains("48"), "{wrong}");
    }

    /// An MSR another host's KVM lists and this one's does not: Intel's
    /// feature control, AMD's TSC ratio, AMD's host save area.
    fn an_msr_this_host_lacks(host: &Host) -> u32 {
        [0x3a, TSC_RATIO, 0xc001_0117]
            .into_iter()
            .find(|msr| !host.msrs.contains(msr))
            .expect("this host's KVM lists none of Intel's and AMD's own")
    }

    #[test]
    #[ignore = "needs /dev/kvm"]
    fn on_kvm_an_msr_this_host_lacks_is_left_out_at_its_reset_value_and_refuses_at_any_other() {
        let kvm = Kvm::new().expect("KVM");
        let host = Host::new(&kvm).expect("the host");
        let lacked = an_msr_this_host_lacks(&host);
        let made = || {
            let vm = kvm.create_vm().expect("a VM");
            super::super::create(&vm, crate::fitting::InterruptController::GicV3, 1)
                .expect("its interrupt controllers");
            vm
        };
        let saving = made();
        let first = saving.create_vcpu(0).expect("processor 0");
        first
            .set_cpuid2(&cpu::cpuid(&kvm, 0, 1, cpu::Guest::Kernel).expect("this host's CPUID"))
            .expect("KVM takes it");
        let saved = save_processor(&first, &host).expect("processor 0 is saved");
        let with = |data: u64| {
            let mut saved = saved.clone();
            saved.msrs.push(saved::Msr {
                index: lacked,
                data,
            });
            saved
        };
        let restoring = made();
        let zero = restoring.create_vcpu(0).expect("processor 0");
        restore_processor(&zero, &with(reset_value(lacked)), &host)
            .expect("an MSR this host lacks, at its reset value, is left out");
        let restoring = made();
        let zero = restoring.create_vcpu(0).expect("processor 0");
        let refused = restore_processor(&zero, &with(reset_value(lacked) ^ 5), &host)
            .expect_err("one that holds anything else refuses the restore");
        assert_eq!(
            refused.to_string(),
            format!("this host does not take the machine's MSR {lacked:#x}")
        );
    }

    /// Whether MSR `index` is one a processor KVM makes anew holds a value of
    /// its host's in: what another host's new processor holds is not known,
    /// so a state leaves them out only at 0.
    fn the_host_s(index: u32) -> bool {
        VMX_CAPABILITIES.contains(&index)
            || matches!(
                index,
                TSC
                | 0x8b // the microcode's revision
                | 0x10a // the processor's capabilities
                | 0xce // the platform's information
                | 0x1a0 // the processor's enabled features
                | 0x345 // Intel's counters' capabilities
                | 0x38f // Intel's counters, enabled
                | 0xc000_0301 // AMD's counters, enabled
                | 0x4000_0010 // Hyper-V's: the TSC's frequency
                | 0x4000_0020 // Hyper-V's: the reference TSC's frequency
                | 0x4000_0022 // Hyper-V's: the frequencies, again
                | 0x4000_0023 // Hyper-V's: the APIC's frequency
            )
    }

    /// Intel's VMX capabilities, which a host with nested VMX lists, each its
    /// host's: BASIC to VMFUNC, and the tertiary and secondary exit controls a
    /// newer one lists beside them.
    const VMX_CAPABILITIES: std::ops::RangeInclusive<u32> = 0x480..=0x493;

    /// What a new processor held on an Intel host with nested VMX (a Xeon
    /// Platinum 8124M) that the table of reset values did not know: each
    /// is its host's.
    #[test]
    fn what_a_new_processor_of_an_intel_host_with_nested_vmx_holds_is_its_host_s() {
        let held: [(u32, u64); 13] = [
            (0x345, 0x2005),
            (0x480, 0xd8_1000_011e_57ed),
            (0x48d, 0xff_0000_0016),
            (0x48e, 0xfff9_fffe_0400_6172),
            (0x48f, 0xff_ffff_0003_6dfb),
            (0x490, 0x1_f3ff_0000_11fb),
            (0x485, 0x2000_0165),
            (0x486, 0x8000_0021),
            (0x488, 0x2000),
            (0x48a, 0x32),
            (0x48b, 0x213_7bff_0000_0000),
            (0x48c, 0xf01_0633_4041),
            (0x491, 0x1),
        ];
        let unlike: Vec<String> = held
            .iter()
            .filter(|(index, data)| *data != reset_value(*index) && !the_host_s(*index))
            .map(|(index, data)| format!("{index:#x} holds {data:#x}"))
            .collect();
        assert!(
            unlike.is_empty(),
            "not as the table says: {}",
            unlike.join(", ")
        );
    }

    /// The host's processor, as its kernel names it, for a failure to say.
    fn processor() -> String {
        std::fs::read_to_string("/proc/cpuinfo")
            .ok()
            .and_then(|info| {
                info.lines()
                    .find_map(|line| line.strip_prefix("model name"))
                    .map(|name| name.trim_start_matches([' ', '\t', ':']).to_owned())
            })
            .unwrap_or_else(|| String::from("a processor that does not say its name"))
    }

    /// Keeps the table of reset values honest: every MSR a processor KVM
    /// makes anew here holds what the table says, or is one whose value is
    /// its host's. An MSR a newer KVM lists, at another value, fails here
    /// until it is put in one or the other.
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn on_kvm_every_msr_of_a_new_processor_holds_its_reset_value_or_its_host_s() {
        let kvm = Kvm::new().expect("KVM");
        let host = Host::new(&kvm).expect("the host");
        let vm = kvm.create_vm().expect("a VM");
        super::super::create(&vm, crate::fitting::InterruptController::GicV3, 1)
            .expect("its interrupt controllers");
        let vcpu = vm.create_vcpu(0).expect("processor 0");
        vcpu.set_cpuid2(&cpu::cpuid(&kvm, 0, 1, cpu::Guest::Kernel).expect("this host's CPUID"))
            .expect("KVM takes it");
        let unlike: Vec<String> = read_msrs(&vcpu, &host.msrs)
            .expect("its MSRs read")
            .into_iter()
            .filter(|msr| msr.data != reset_value(msr.index) && !the_host_s(msr.index))
            .map(|msr| format!("{:#x} holds {:#x}", msr.index, msr.data))
            .collect();
        assert!(
            unlike.is_empty(),
            "not as the table says, on {}: {}",
            processor(),
            unlike.join(", ")
        );
    }

    #[test]
    fn an_msr_s_reset_value_is_0_but_for_those_a_new_processor_sets() {
        assert_eq!(reset_value(0x3a), 0);
        assert_eq!(reset_value(0x48), 0);
        assert_eq!(reset_value(TSC_RATIO), 1 << 32);
        assert_eq!(reset_value(PAT), 0x0007_0406_0007_0406);
        // The host's own, on a new processor: 0 stands for them, so that a
        // state holding a host's values there is refused where they are not.
        for host_s in [0x345, 0x480, 0x48c, 0x491, 0x493] {
            assert_eq!(reset_value(host_s), 0, "{host_s:#x}");
        }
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

    /// What this host carries decides from the MSRs a state carries and its
    /// registers of their own: shadow stacks need their pointer and all
    /// their MSRs, indirect-branch tracking U_CET and S_CET.
    #[test]
    fn shadow_stacks_are_carried_only_with_their_pointer_and_their_msrs() {
        let all = [U_CET, S_CET, 0x6a4, 0x6a5, 0x6a6, 0x6a7, 0x6a8, 0x10];
        assert_eq!(
            Carried::of(&all, &[SHADOW_STACK_POINTER]),
            Carried {
                shadow_stacks: true,
                indirect_branches: true
            }
        );
        assert_eq!(
            Carried::of(&all, &[]),
            Carried {
                shadow_stacks: false,
                indirect_branches: true
            },
            "no pointer: no shadow stacks"
        );
        assert_eq!(
            Carried::of(&[U_CET, S_CET], &[SHADOW_STACK_POINTER]),
            Carried {
                shadow_stacks: false,
                indirect_branches: true
            },
            "no pointer of each privilege level"
        );
        assert_eq!(
            Carried::of(&[0x10], &[SHADOW_STACK_POINTER]),
            Carried {
                shadow_stacks: false,
                indirect_branches: false
            }
        );
        assert_eq!(register_size(SHADOW_STACK_POINTER), 8);
    }

    /// Only the registers this build knows are saved: one a later kernel
    /// names is left out, so a state's version and a move's judging, which
    /// know only these, never meet one they do not.
    #[test]
    fn only_the_registers_this_build_knows_are_kept() {
        let later = kvm_bindings::KVM_REG_X86 | (3 << 32) | kvm_bindings::KVM_REG_SIZE_U64 | 1;
        assert_eq!(
            known_and_not(vec![later, SHADOW_STACK_POINTER]),
            (vec![SHADOW_STACK_POINTER], vec![later])
        );
        assert_eq!(known_and_not(Vec::new()), (Vec::new(), Vec::new()));
    }

    /// The processor, of a machine of its own, of a host whose KVM shows
    /// shadow stacks to a machine; none, said, where it does not.
    fn shadow_stacked(kvm: &Kvm) -> Option<(VmFd, VcpuFd)> {
        let cpuid = cpu::cpuid(kvm, 0, 1, cpu::Guest::Kernel).expect("this host's CPUID");
        if !cpu::shows_shadow_stacks(cpuid.as_slice()) {
            crate::lacking::lacks(
                "this host's KVM shows a machine no shadow stacks (it has none, or keeps no pointer of them as a register of its own, before Linux 6.18): nothing to carry",
            );
            return None;
        }
        let vm = kvm.create_vm().expect("a VM");
        super::super::create(&vm, crate::fitting::InterruptController::GicV3, 1)
            .expect("its interrupt controllers");
        let vcpu = vm.create_vcpu(0).expect("processor 0");
        vcpu.set_cpuid2(&cpuid).expect("KVM takes it");
        Some((vm, vcpu))
    }

    fn pointer(vcpu: &VcpuFd) -> u64 {
        let mut value = [0; 8];
        vcpu.get_one_reg(SHADOW_STACK_POINTER, &mut value)
            .expect("its shadow stack pointer reads");
        u64::from_le_bytes(value)
    }

    /// On KVM with shadow stacks: a processor's shadow stack pointer is in
    /// its saved state, and set back as it was at the restore (public 3274:
    /// it was left at 0, and the machine's next checked return faulted).
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn on_kvm_a_shadow_stack_pointer_is_saved_and_set_back() {
        let kvm = Kvm::new().expect("KVM");
        let host = Host::new(&kvm).expect("this host");
        let Some((_saving, first)) = shadow_stacked(&kvm) else {
            return;
        };
        let at: u64 = 0x7fff_f000;
        first
            .set_one_reg(SHADOW_STACK_POINTER, &at.to_le_bytes())
            .expect("KVM takes a pointer");
        let saved = save_processor(&first, &host).expect("processor 0 is saved");
        assert!(
            saved
                .registers
                .iter()
                .any(|register| register.id == SHADOW_STACK_POINTER
                    && register.value == at.to_le_bytes()),
            "the state holds the pointer: {:?}",
            saved.registers
        );
        let Some((_restoring, zero)) = shadow_stacked(&kvm) else {
            return;
        };
        restore_processor(&zero, &saved, &host).expect("restored");
        assert_eq!(pointer(&zero), at, "set back as it was");
    }

    /// On KVM with shadow stacks: a state of a build before, which kept no
    /// pointer, is carried on all the same, with the pointer at 0, as that
    /// build carried it on.
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn on_kvm_a_state_of_a_build_before_without_the_pointer_is_carried_on() {
        let kvm = Kvm::new().expect("KVM");
        let host = Host::new(&kvm).expect("this host");
        let Some((_saving, first)) = shadow_stacked(&kvm) else {
            return;
        };
        let mut saved = save_processor(&first, &host).expect("processor 0 is saved");
        saved.registers.clear();
        let Some((_restoring, zero)) = shadow_stacked(&kvm) else {
            return;
        };
        restore_processor(&zero, &saved, &host).expect("carried on");
        assert_eq!(pointer(&zero), 0);
    }

    /// How a kernel's machine boots, for what it is shown.
    fn kernel_s_boot() -> crate::fitting::Boot {
        crate::fitting::Boot::Kernel {
            kernel: virtax_machine::HostFile::from(String::from("/nowhere/bzImage")),
            command_line: String::new(),
            initramfs: None,
        }
    }

    /// On KVM: what a machine started by firmware is built as shown (the
    /// `shown` the vmm says it was built with, which the worker carries and
    /// the next placement and prepare compare) holds its Hyper-V; so it is
    /// refused where a host serves none, before it is held, though it was
    /// never restored. A kernel's machine holds none.
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn on_kvm_a_firmware_s_machine_is_built_shown_its_hyper_v_and_refused_where_none_is_served() {
        let kvm = Kvm::new().expect("KVM");
        let firmware = crate::fitting::Boot::Firmware {
            firmware: virtax_machine::HostFile::from(String::from("/nowhere/CLOUDHV.fd")),
        };
        let built = shown_here(&kvm, 2, &firmware).expect("what it is built shown");
        let said = built.to_string();
        assert!(
            said.contains("hyper-v 0x40000001.0 Eax 0x31237648"),
            "{said}"
        );
        let carried: Shown = said.parse().expect("carried by the worker as words");
        let supported = kvm
            .get_supported_cpuid(KVM_MAX_CPUID_ENTRIES)
            .expect("CPUID");
        let lacking = carried.lacks(&Shown::of_host(&supported).with_hyper_v(None));
        assert!(
            !lacking.is_empty() && lacking.iter().all(|said| said.starts_with("Hyper-V's")),
            "refused where none is served: {lacking:?}"
        );
        assert!(
            carried
                .lacks(&Shown::here_for(&carried).expect("here"))
                .is_empty(),
            "taken here, which serves it"
        );
        let kernel = shown_here(&kvm, 2, &kernel_s_boot()).expect("a kernel's");
        assert!(!kernel.shows_hyper_v());
        assert!(!kernel.to_string().contains("hyper-v"));
    }

    /// A restore sets the TSC first, Hyper-V's guest identity before its
    /// hypercall page, and the TSC's deadline last, whatever order the state
    /// lists them in; the rest as the state lists them.
    #[test]
    fn a_restore_sets_hyper_v_s_guest_identity_before_its_hypercall_page() {
        let mut listed = [TSC_DEADLINE, HYPERCALL, 0x174, GUEST_OS_ID, TSC, 0x175];
        listed.sort_by_key(|index| restored_order(*index));
        assert_eq!(
            listed,
            [TSC, GUEST_OS_ID, 0x174, 0x175, HYPERCALL, TSC_DEADLINE]
        );
    }

    /// On KVM: a machine started by firmware whose system set Hyper-V's
    /// guest identity and enabled its hypercall page is saved with both, and
    /// restored with the page enabled, though its state lists the page first:
    /// KVM leaves the page off while the identity is 0.
    #[test]
    #[ignore = "needs /dev/kvm"]
    fn on_kvm_hyper_v_s_hypercall_page_is_restored_whatever_order_the_state_lists() {
        const SIZE: usize = 0x10000;
        const PAGE: u64 = 0x3000;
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
        let firmware = cpu::cpuid(&kvm, 0, 1, cpu::Guest::Firmware).expect("a firmware's CPUID");
        assert!(
            super::super::hyper_v::shown(firmware.as_slice()),
            "this host's KVM serves Hyper-V"
        );
        let saving = made();
        let first = saving.create_vcpu(0).expect("processor 0");
        first.set_cpuid2(&firmware).expect("KVM takes it");
        super::super::hyper_v::enforced(&first, firmware.as_slice()).expect("enforced");
        cpu::msrs(&first).expect("its MSRs");
        let enabled = PAGE | 1;
        let set = Msrs::from_entries(&[
            kvm_msr_entry {
                index: GUEST_OS_ID,
                data: 0x8100_0a00_0000_4a61,
                ..Default::default()
            },
            kvm_msr_entry {
                index: HYPERCALL,
                data: enabled,
                ..Default::default()
            },
        ])
        .expect("two");
        assert_eq!(first.set_msrs(&set).expect("KVM takes them"), 2);
        let mut saved = save_processor(&first, &host).expect("processor 0 is saved");
        let held = |index: u32| {
            saved
                .msrs
                .iter()
                .find(|msr| msr.index == index)
                .map(|msr| msr.data)
        };
        assert_eq!(
            held(GUEST_OS_ID),
            Some(0x8100_0a00_0000_4a61),
            "the identity is carried"
        );
        assert_eq!(held(HYPERCALL), Some(enabled), "the page is carried");
        saved
            .msrs
            .sort_by_key(|msr| u8::from(msr.index != HYPERCALL));
        let restoring = made();
        let zero = restoring.create_vcpu(0).expect("processor 0");
        restore_processor(&zero, &saved, &host).expect("restored");
        let mut read = Msrs::from_entries(&[kvm_msr_entry {
            index: HYPERCALL,
            ..Default::default()
        }])
        .expect("one");
        assert_eq!(zero.get_msrs(&mut read).expect("read"), 1);
        assert_eq!(
            read.as_slice()[0].data,
            enabled,
            "the page is enabled again"
        );
        drop(restoring);
        drop(saving);
        // SAFETY: the mapping made above, no VM left that maps it.
        unsafe { libc::munmap(memory, SIZE) };
    }
}
