//! What a machine started by firmware is shown of Hyper-V: the hypervisor a
//! Windows system looks for, beside KVM's, which a Linux system looks for.
//! Only what the host's KVM serves in the kernel is shown, and KVM answers
//! nothing of Hyper-V that is not shown (KVM_CAP_HYPERV_ENFORCE_CPUID).

use std::os::fd::AsRawFd;

use kvm_bindings::{CpuId, KVM_MAX_CPUID_ENTRIES, kvm_cpuid_entry2, kvm_enable_cap};
use kvm_ioctls::{Kvm, VcpuFd};

/// Where the leaves of the first hypervisor a system finds begin.
const BASE: u32 = 0x4000_0000;
/// How far KVM's own leaves are moved, past Hyper-V's: a Linux system looks
/// for KVM's signature at every 0x100 from [`BASE`], Windows for Hyper-V's at
/// [`BASE`] alone.
const MOVED: u32 = 0x100;
/// The last of Hyper-V's leaves shown: the implementation's limits.
const LAST: u32 = BASE + 5;
/// Hyper-V's interface, "Hv#1", in leaf 0x40000001's EAX.
const INTERFACE: u32 = 0x3123_7648;

/// Leaf 0x40000003 EAX: the MSRs a machine may use. The processor's runtime,
/// the reference counter, the APIC's access MSRs, the hypercall MSRs, the
/// processor's index, the reference TSC page and the frequency MSRs; not
/// the synthetic interrupt controller, its timers, the reset, the idle, the
/// debug or the re-enlightenment MSRs.
const PARTITION: u32 = (1 << 0) | (1 << 1) | (1 << 4) | (1 << 5) | (1 << 6) | (1 << 9) | (1 << 11);
/// Leaf 0x40000003 EDX: fast hypercalls by XMM registers, the timers'
/// frequencies, and extended address ranges in a flush; not the guest's
/// debugging, the crash MSRs or direct synthetic timers.
const FEATURES: u32 = (1 << 4) | (1 << 8) | (1 << 14);
/// Leaf 0x40000004 EAX, what the system is asked to do: flush remote TLBs by
/// hypercall, reach the APIC by MSRs, relax its timing, not use AutoEOI,
/// send IPIs to clusters and with processor sets by hypercall.
const RECOMMENDED: u32 = (1 << 2) | (1 << 3) | (1 << 5) | (1 << 9) | (1 << 10) | (1 << 11);

/// KVM_GET_SUPPORTED_HV_CPUID on /dev/kvm: `_IOWR(KVMIO, 0xc1, struct
/// kvm_cpuid2)`.
const GET_SUPPORTED_HV_CPUID: libc::c_ulong = 0xc008_aec1;

/// What this host shows a machine started by firmware of Hyper-V: its KVM's
/// leaves ([`supported`]) masked to what the vmm shows, asked once for the
/// process; none, said once, where its KVM serves no Hyper-V (a kernel
/// without CONFIG_KVM_HYPERV, or before Linux 5.11), or cannot keep to what
/// it shows (no KVM_CAP_HYPERV_ENFORCE_CPUID, before Linux 5.14): its
/// machines are then shown KVM alone, as a kernel's are.
pub fn served(kvm: &Kvm) -> Option<&'static [kvm_cpuid_entry2]> {
    static SERVED: std::sync::OnceLock<Option<Vec<kvm_cpuid_entry2>>> = std::sync::OnceLock::new();
    SERVED
        .get_or_init(|| {
            let enforces = kvm.check_extension_raw(libc::c_ulong::from(
                kvm_bindings::KVM_CAP_HYPERV_ENFORCE_CPUID,
            )) > 0;
            served_of(supported(kvm), enforces)
        })
        .as_deref()
}

/// [`served`] of what a host's KVM answered, and whether it enforces what a
/// processor is shown of Hyper-V.
fn served_of(
    supported: anyhow::Result<Vec<kvm_cpuid_entry2>>,
    enforces: bool,
) -> Option<Vec<kvm_cpuid_entry2>> {
    match (supported, enforces) {
        (Ok(supported), true) => Some(with(&[], &supported)),
        (Ok(_), false) => {
            tracing::warn!(
                "this host's KVM serves Hyper-V but cannot keep to what it shows (it needs Linux 5.14 or later): a machine started by firmware is shown KVM alone, and Windows does not start on it"
            );
            None
        }
        (Err(error), _) => {
            tracing::warn!(%error, "this host's KVM says nothing of the Hyper-V it serves: a machine started by firmware is shown KVM alone, and Windows does not start on it");
            None
        }
    }
}

/// The Hyper-V leaves the host's KVM says it serves, as it says them.
pub fn supported(kvm: &Kvm) -> anyhow::Result<Vec<kvm_cpuid_entry2>> {
    let mut cpuid =
        CpuId::new(KVM_MAX_CPUID_ENTRIES).map_err(|error| anyhow::anyhow!("{error:?}"))?;
    // SAFETY: the structure has room for KVM_MAX_CPUID_ENTRIES entries and
    // says so in its count, which KVM reads and writes, and outlives the call.
    let done = unsafe {
        libc::ioctl(
            kvm.as_raw_fd(),
            GET_SUPPORTED_HV_CPUID,
            cpuid.as_mut_fam_struct_ptr(),
        )
    };
    if done < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(cpuid.as_slice().to_vec())
}

/// `entries`, a machine's CPUID with KVM's leaves where KVM puts them, with
/// KVM's moved past Hyper-V's and Hyper-V's shown of `supported`, as the host
/// serves them, masked to what the vmm shows.
///
/// A machine shown them keeps them in its state. Restored by a vmm of the
/// build before this one (a roll back, or a roll of mixed workers: nothing
/// refuses it, as that worker cannot read a machine's Hyper-V in what it is
/// shown), it runs there with them but without
/// KVM_CAP_HYPERV_ENFORCE_CPUID: its guest reaches every Hyper-V feature
/// that host's KVM serves, more than it was shown. The synthetic interrupt
/// controller and its synthetic timers among them, the one cost on the
/// host: four hrtimers a processor, at the period the guest sets. Also the
/// crash and reset MSRs, and post-message hypercalls, whose exits that vmm
/// logs and enters the processor again. No way out of the machine, but more
/// than shown: that is the cost of a roll back, and it is not refused.
pub fn with(entries: &[kvm_cpuid_entry2], supported: &[kvm_cpuid_entry2]) -> Vec<kvm_cpuid_entry2> {
    let mut shown: Vec<kvm_cpuid_entry2> = entries
        .iter()
        .copied()
        .map(|mut entry| {
            if (BASE..BASE + MOVED).contains(&entry.function) {
                if entry.function == BASE {
                    entry.eax += MOVED;
                }
                entry.function += MOVED;
            }
            entry
        })
        .collect();
    for entry in supported {
        let mut entry = *entry;
        match entry.function {
            BASE => entry.eax = LAST,
            0x4000_0001 | 0x4000_0002 | 0x4000_0005 => {}
            0x4000_0003 => {
                entry.eax &= PARTITION;
                entry.ebx = 0;
                entry.ecx = 0;
                entry.edx &= FEATURES;
            }
            0x4000_0004 => {
                entry.eax &= RECOMMENDED;
                entry.ecx = 0;
                entry.edx = 0;
            }
            _ => continue,
        }
        entry.flags = 0;
        entry.index = 0;
        shown.push(entry);
    }
    shown
}

/// Whether `entries`, a machine's CPUID, shows it Hyper-V.
pub fn shown(entries: &[kvm_cpuid_entry2]) -> bool {
    entries
        .iter()
        .any(|entry| entry.function == BASE + 1 && entry.eax == INTERFACE)
}

/// Sets `vcpu` to answer nothing of Hyper-V that `entries`, its CPUID set
/// already, does not show, where they show Hyper-V at all.
pub fn enforced(vcpu: &VcpuFd, entries: &[kvm_cpuid_entry2]) -> anyhow::Result<()> {
    if !shown(entries) {
        return Ok(());
    }
    let mut cap = kvm_enable_cap {
        cap: kvm_bindings::KVM_CAP_HYPERV_ENFORCE_CPUID,
        ..Default::default()
    };
    cap.args[0] = 1;
    vcpu.enable_cap(&cap).map_err(|error| {
        anyhow::anyhow!("this host's KVM cannot keep to the Hyper-V it shows: {error}")
    })
}

#[cfg(test)]
mod tests;
