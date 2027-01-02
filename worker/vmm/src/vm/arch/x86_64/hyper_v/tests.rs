use kvm_bindings::kvm_cpuid_entry2;

use super::*;

fn leaf(function: u32, [eax, ebx, ecx, edx]: [u32; 4]) -> kvm_cpuid_entry2 {
    kvm_cpuid_entry2 {
        function,
        eax,
        ebx,
        ecx,
        edx,
        ..Default::default()
    }
}

fn of(entries: &[kvm_cpuid_entry2], function: u32) -> Option<[u32; 4]> {
    entries
        .iter()
        .find(|entry| entry.function == function)
        .map(|entry| [entry.eax, entry.ebx, entry.ecx, entry.edx])
}

/// KVM's leaves as a host's KVM gives them: "KVMKVMKVM", and its features.
fn kvm_s() -> Vec<kvm_cpuid_entry2> {
    vec![
        leaf(1, [0x806f8, 0, 0x8000_0000, 0]),
        leaf(BASE, [BASE + 1, 0x4b4d_564b, 0x564b_4d56, 0x4d]),
        leaf(BASE + 1, [0x0100_7afb, 0, 0, 0]),
    ]
}

/// Hyper-V's leaves as a host's KVM 6.18 says it serves them: every bit it
/// can, the nested ones and the synthetic interrupt controller's among them.
fn hyper_v_s() -> Vec<kvm_cpuid_entry2> {
    vec![
        leaf(BASE, [0x4000_0082, 0x756e_694c, 0x564b_2078, 0x7648_204d]),
        leaf(BASE + 1, [INTERFACE, 0, 0, 0]),
        leaf(BASE + 2, [0x3839, 0xa_0000, 0, 0]),
        leaf(BASE + 3, [0xaaff, 0x0010_0830, 0, 0x0008_4d12]),
        leaf(BASE + 4, [0x0004_0e2c, 0xfff, 0, 0]),
        leaf(BASE + 5, [0x400, 0x40, 0, 0]),
        leaf(BASE + 0xa, [0xa_0000, 1, 0, 0]),
        leaf(BASE + 0x80, [0, 0x756e_694c, 0x564b_2078, 0x7648_204d]),
        leaf(BASE + 0x81, [0x3123_5356, 0, 0, 0]),
        leaf(BASE + 0x82, [2, 0, 0, 0]),
    ]
}

/// A machine started by firmware is shown Hyper-V first, as the host serves
/// it and under KVM's vendor ("Linux KVM Hv", so that Linux does not take it
/// for Hyper-V's own), and KVM's leaves 0x100 further, as a Linux system
/// finds them; every other leaf as it was.
#[test]
fn hyper_v_is_shown_first_and_kvm_s_own_0x100_further() {
    let given = with(&kvm_s(), &hyper_v_s());
    assert_eq!(
        of(&given, BASE),
        Some([LAST, 0x756e_694c, 0x564b_2078, 0x7648_204d]),
        "Linux KVM Hv, its leaves up to the limits'"
    );
    assert_eq!(of(&given, BASE + 1), Some([INTERFACE, 0, 0, 0]), "Hv#1");
    assert_eq!(
        of(&given, BASE + MOVED),
        Some([BASE + MOVED + 1, 0x4b4d_564b, 0x564b_4d56, 0x4d]),
        "KVMKVMKVM, its last leaf moved with it"
    );
    assert_eq!(of(&given, BASE + MOVED + 1), Some([0x0100_7afb, 0, 0, 0]));
    assert_eq!(of(&given, 1), Some([0x806f8, 0, 0x8000_0000, 0]));
    assert!(shown(&given));
    assert!(!shown(&kvm_s()), "KVM's alone show no Hyper-V");
}

/// Of Hyper-V, only what KVM serves in the kernel is shown: no synthetic
/// interrupt controller or timers (their messages and events would come to
/// the vmm), no crash, reset, debugging or nested leaves.
#[test]
fn of_hyper_v_only_what_kvm_serves_alone_is_shown() {
    let given = with(&kvm_s(), &hyper_v_s());
    let [eax, ebx, ecx, edx] = of(&given, BASE + 3).expect("the features");
    assert_eq!(eax, 0xaaff & PARTITION);
    for (bit, what) in [
        (2, "the synthetic interrupt controller"),
        (3, "the synthetic timers"),
        (7, "the reset"),
        (13, "re-enlightenment"),
    ] {
        assert_eq!(eax & (1 << bit), 0, "{what}");
    }
    assert_eq!(
        [ebx, ecx],
        [0, 0],
        "no post messages, events or extended hypercalls"
    );
    assert_eq!(edx, 0x0008_4d12 & FEATURES);
    for (bit, what) in [
        (1, "debugging"),
        (10, "the crash MSRs"),
        (19, "direct timers"),
    ] {
        assert_eq!(edx & (1 << bit), 0, "{what}");
    }
    let [eax, ..] = of(&given, BASE + 4).expect("the recommendations");
    assert_eq!(eax, 0x0004_0e2c & RECOMMENDED);
    assert_eq!(eax & (1 << 18), 0, "nothing of the host's core sharing");
    for leaf in [BASE + 0xa, BASE + 0x80, BASE + 0x81, BASE + 0x82] {
        assert_eq!(of(&given, leaf), None, "{leaf:#x} is not shown");
    }
    assert_eq!(of(&given, BASE + 5), Some([0x400, 0x40, 0, 0]));
}

/// On KVM: a machine started by firmware is shown Hyper-V at 0x40000000 and
/// KVM at 0x40000100; one whose kernel the vmm starts, KVM at 0x40000000
/// alone, as before.
#[test]
#[ignore = "needs /dev/kvm"]
fn on_kvm_a_firmware_s_machine_is_shown_hyper_v_and_a_kernel_s_kvm_alone() {
    use super::super::cpu::{Guest, cpuid};
    let kvm = Kvm::new().expect("KVM");
    let kvm_at = |entries: &[kvm_cpuid_entry2], base: u32| {
        of(entries, base)
            .is_some_and(|[_, ebx, ecx, edx]| [ebx, ecx, edx] == [0x4b4d_564b, 0x564b_4d56, 0x4d])
    };
    let kernel = cpuid(&kvm, 0, 2, Guest::Kernel).expect("a kernel's");
    assert!(kvm_at(kernel.as_slice(), BASE));
    assert!(!shown(kernel.as_slice()));
    assert_eq!(of(kernel.as_slice(), BASE + MOVED), None);
    let firmware = cpuid(&kvm, 0, 2, Guest::Firmware).expect("a firmware's");
    assert!(shown(firmware.as_slice()));
    assert!(kvm_at(firmware.as_slice(), BASE + MOVED));
    let [_, ebx, ecx, edx] = of(firmware.as_slice(), BASE).expect("Hyper-V's vendor");
    assert_ne!(
        [ebx, ecx, edx],
        [0x7263_694d, 0x666f_736f, 0x7648_2074],
        "not Microsoft Hv"
    );
    let vm = kvm.create_vm().expect("a VM");
    let vcpu = vm.create_vcpu(0).expect("a processor");
    vcpu.set_cpuid2(&firmware).expect("KVM takes it");
    enforced(&vcpu, firmware.as_slice()).expect("KVM keeps to what it shows");
}

/// What a host shows of Hyper-V: its KVM's leaves masked, where it serves
/// them and enforces what it shows; none where it enforces nothing (Linux
/// 5.11 to 5.13), as where it serves none: its machines started by
/// firmware are then shown KVM alone, as a kernel's are.
#[test]
fn a_host_that_cannot_keep_to_hyper_v_shows_none_of_it() {
    let served = served_of(Ok(hyper_v_s()), true).expect("served");
    assert_eq!(served, with(&[], &hyper_v_s()));
    assert!(shown(&served));
    assert_eq!(served_of(Ok(hyper_v_s()), false), None, "no enforcement");
    assert_eq!(
        served_of(Err(anyhow::anyhow!("no Hyper-V in this KVM")), true),
        None
    );
}
