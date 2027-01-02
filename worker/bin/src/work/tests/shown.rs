//! A machine moves only to a worker whose processors can show it all that
//! its own show it where it runs: one that cannot says so at once, and the
//! move ends before the machine is held still.

use virtax_vmm::vm::arch::Shown;

use super::handover::{Handed, hand_over_ending, hand_over_named};
use super::*;

/// What processors show, in this architecture's words: x86-64's cpuid
/// leaves, arm64's ID registers. The same cases in each: what the moving
/// machine is shown, a worker that shows less, one that shows more, what the
/// one that shows less lacks and what it does not, and a form this worker
/// cannot read.
#[cfg(not(target_arch = "aarch64"))]
mod words {
    pub const SHOWN: &str =
        "leaf 0x7.0 Ebx 0x1, leaf 0x7.0 Ecx 0x40, leaf 0x80000008.0 Ebx 0x100000";
    pub const LESS: &str = "leaf 0x7.0 Ebx 0xffffffff, leaf 0x80000008.0 Ebx 0x1";
    pub const MORE: &str =
        "leaf 0x7.0 Ebx 0xffffffff, leaf 0x7.0 Ecx 0xffffffff, leaf 0x80000008.0 Ebx 0xffffffff";
    pub const LACKING: [&str; 2] = [
        "leaf 0x7.0 Ecx 0x40 (bit 6)",
        "leaf 0x80000008.0 Ebx 0x100000 (bit 20)",
    ];
    pub const NOT_LACKING: &str = "Ebx 0x1 ";
    pub const UNREADABLE: &str = "leaf 0x7.0 Ecx 0x80 avx512f";
}

#[cfg(target_arch = "aarch64")]
mod words {
    pub const SHOWN: &str = "ID_AA64ISAR0_EL1 0x10, ID_AA64ISAR1_EL1 0x1, ID_AA64MMFR2_EL1 0x100";
    pub const LESS: &str = "ID_AA64ISAR0_EL1 0x0, ID_AA64ISAR1_EL1 0x1, ID_AA64MMFR2_EL1 0x0";
    pub const MORE: &str = "ID_AA64ISAR0_EL1 0x20, ID_AA64ISAR1_EL1 0x2, ID_AA64MMFR2_EL1 0x200";
    pub const LACKING: [&str; 2] = [
        "ID_AA64ISAR0_EL1 bits 4..7 0x1 (this host has 0x0)",
        "ID_AA64MMFR2_EL1 bits 8..11 0x1 (this host has 0x0)",
    ];
    pub const NOT_LACKING: &str = "ID_AA64ISAR1_EL1";
    pub const UNREADABLE: &str = "ID_AA64ISAR0_EL1 0x10 aes";
}

/// What the moving machine's processors show it where it runs.
const SHOWN: &str = words::SHOWN;

/// What worker-1's processors can show a machine, for a machine named so:
/// less than [`SHOWN`], the same, or more. `None` for every other machine,
/// whose worker-1 does not know and so compares nothing.
pub(super) fn here_for(machine: &str) -> Option<Shown> {
    let here = if machine.contains("shows-less") {
        words::LESS
    } else if machine.contains("shows-same") {
        SHOWN
    } else if machine.contains("shows-more") {
        words::MORE
    } else if machine.contains("hyper-v-unserved") {
        SHOWN
    } else {
        return None;
    };
    Some(here.parse().expect("what a host shows reads"))
}

/// The MSRs worker-1's KVM takes, for a machine named so: all those the
/// moving machine's state carries, or all but one. `None` for every other
/// machine, whose MSRs worker-1 does not compare.
pub(super) fn msrs_for(machine: &str) -> Option<Vec<u32>> {
    if machine.contains("msrs-lacking") {
        Some(vec![0x10, 0x174])
    } else if machine.contains("msrs-all") {
        Some(vec![0x10, 0x174, 0x1db, 0x1dc])
    } else {
        None
    }
}

/// The MSRs the moving machine's state carries where it runs.
const CARRIED: [u32; 3] = [0x10, 0x1db, 0x1dc];

/// The VMX capabilities worker-1 gives, for a machine named so: fewer than
/// the moving machine was given, the same, more, or none. `None` for every
/// other machine, whose VMX capabilities worker-1 does not try.
pub(super) fn vmx_for(machine: &str) -> Option<Vec<(u32, u64)>> {
    if machine.contains("vmx-differing") {
        Some(vec![(0x480, 0xda_0400_0000_0004), (0x48b, 0x7f_0000_0000)])
    } else if machine.contains("vmx-alike") {
        Some(GIVEN_VMX.to_vec())
    } else if machine.contains("vmx-more") {
        Some(vec![
            (0x480, 0xda_0400_0000_0004),
            (0x48b, 0x3ff_0000_0000),
            (0x491, 0x1),
        ])
    } else if machine.contains("vmx-none") {
        Some(Vec::new())
    } else {
        None
    }
}

/// A stand-in for KVM's own taking of VMX capabilities, over a host that
/// gives `here`: none where it gives no VMX; each given one taken where it
/// asks no bit `here` does not give (as KVM takes a control MSR's
/// allowed-1 bits), the first that asks more refused.
pub(super) fn taken_as_kvm(
    here: Vec<(u32, u64)>,
) -> impl Fn(&[virtax_vmm::proto::saved::Msr]) -> Result<(), String> + Send + Sync + 'static {
    let here: std::collections::BTreeMap<u32, u64> = here.into_iter().collect();
    move |given| {
        if given.is_empty() {
            return Ok(());
        }
        if here.is_empty() {
            return Err(String::from("this host gives its machines no VMX"));
        }
        match given.iter().find(|msr| {
            here.get(&msr.index)
                .is_none_or(|have| msr.data & !have != 0)
        }) {
            None => Ok(()),
            Some(msr) => Err(format!(
                "the VMX capabilities it was given ask more than this host's KVM gives (it refuses MSR {:#x} of them as {:#x})",
                msr.index, msr.data
            )),
        }
    }
}

/// The VMX capabilities the moving machine was given where it runs.
const GIVEN_VMX: [(u32, u64); 2] = [(0x480, 0xda_0400_0000_0004), (0x48b, 0x1ff_0000_0000)];

fn given_vmx() -> Vec<virtax_vmm::proto::saved::Msr> {
    GIVEN_VMX
        .iter()
        .map(|&(index, data)| virtax_vmm::proto::saved::Msr { index, data })
        .collect()
}

/// A machine shown VMX whose VMX capabilities worker-1 does not give alike
/// is refused at once, naming those that differ: the nested state a
/// hypervisor it runs itself may hold would not be taken there, and the move
/// ends before the machine is held still.
#[tokio::test]
async fn a_worker_whose_vmx_capabilities_differ_refuses_the_machine_before_it_is_held_still() {
    let Handed {
        expected,
        stayed,
        pauses,
        state,
        ..
    } = hand_over_ending(
        "vmx-differing",
        Some(vmm::AsBuilt {
            vmx: given_vmx(),
            ..built("")
        }),
        "worker-0",
    )
    .await;
    assert!(
        expected.is_empty(),
        "worker-1 keeps nothing for the machine: {expected:?}"
    );
    assert_eq!(pauses, 0, "the machine is never held still");
    let [why] = stayed.as_slice() else {
        panic!("the move ends once, and says why: {stayed:?}");
    };
    for named in [
        "worker-1 can never run the machine",
        "VMX capabilities",
        "0x48b",
    ] {
        assert!(why.contains(named), "it names {named}: {why}");
    }
    assert!(!why.contains("0x480"), "what agrees is not named: {why}");
    let machine = &state.machines[&MachineId::from("vmx-differing")];
    assert_eq!(machine.on, Some("worker-0".into()));
}

/// A machine shown VMX goes to a worker whose KVM gives more VMX
/// capabilities than it was given (another processor model, a newer host
/// kernel): they ask no more than it gives, its MSRs are set back there, and
/// the move goes on as it did before the nested state was carried.
#[tokio::test]
async fn a_worker_whose_kvm_gives_more_vmx_capabilities_takes_the_machine() {
    let Handed {
        expected, stayed, ..
    } = hand_over_named(
        "vmx-more",
        Some(vmm::AsBuilt {
            vmx: given_vmx(),
            ..built("")
        }),
    )
    .await;
    assert_eq!(expected.len(), 1, "worker-1 expects it: {expected:?}");
    assert!(stayed.is_empty(), "the move goes on: {stayed:?}");
}

/// A machine shown VMX is refused by a worker that gives no VMX.
#[tokio::test]
async fn a_worker_that_gives_no_vmx_refuses_a_machine_shown_it_before_it_is_held_still() {
    let Handed { stayed, pauses, .. } = hand_over_ending(
        "vmx-none",
        Some(vmm::AsBuilt {
            vmx: given_vmx(),
            ..built("")
        }),
        "worker-0",
    )
    .await;
    assert_eq!(pauses, 0, "the machine is never held still");
    let [why] = stayed.as_slice() else {
        panic!("the move ends once, and says why: {stayed:?}");
    };
    assert!(why.contains("gives its machines no VMX"), "{why}");
}

/// A machine whose VMX capabilities worker-1 gives alike is taken.
#[tokio::test]
async fn a_worker_whose_vmx_capabilities_agree_takes_the_machine() {
    let Handed { expected, .. } = hand_over_named(
        "vmx-alike",
        Some(vmm::AsBuilt {
            vmx: given_vmx(),
            ..built("")
        }),
    )
    .await;
    assert_eq!(expected.len(), 1, "worker-1 expects it: {expected:?}");
}

/// A machine whose processors may hold a hypervisor it runs itself (its
/// state may be saved in version 2) does not move to a worker that does not
/// say it reads version 2, as one of the build before: the move ends before
/// the machine is held still, in words, and the machine stays where it is.
#[tokio::test]
async fn a_machine_that_may_hold_a_hypervisor_is_not_moved_to_a_worker_that_reads_only_the_version_before()
 {
    let Handed {
        stayed,
        pauses,
        state,
        ..
    } = hand_over_ending(
        "nesting-reads-unsaid",
        Some(vmm::AsBuilt {
            saved_in: 2,
            ..built("")
        }),
        "worker-0",
    )
    .await;
    assert_eq!(pauses, 0, "the machine is never held still");
    let [why] = stayed.as_slice() else {
        panic!("the move ends once, and says why: {stayed:?}");
    };
    for named in [
        "worker-1 can never run the machine",
        "only up to version 1",
        "version 2",
        "a hypervisor it runs itself",
    ] {
        assert!(why.contains(named), "it names {named}: {why}");
    }
    let machine = &state.machines[&MachineId::from("nesting-reads-unsaid")];
    assert_eq!(machine.on, Some("worker-0".into()));
}

/// A machine whose state is saved in version 1 moves to such a worker.
#[tokio::test]
async fn a_machine_that_holds_no_hypervisor_moves_to_a_worker_that_reads_only_the_version_before() {
    let Handed {
        expected, stayed, ..
    } = hand_over_named(
        "plain-reads-unsaid",
        Some(vmm::AsBuilt {
            saved_in: 1,
            ..built("")
        }),
    )
    .await;
    assert_eq!(expected.len(), 1, "worker-1 expects it: {expected:?}");
    assert!(stayed.is_empty(), "the move goes on: {stayed:?}");
}

/// A version a worker or a vmm does not say is read as the first.
#[test]
fn a_version_unsaid_is_the_first() {
    use crate::peers::newer_than_read;
    assert!(newer_than_read(2, 0).is_some());
    assert!(newer_than_read(2, 1).is_some());
    assert_eq!(newer_than_read(2, 2), None);
    assert_eq!(newer_than_read(1, 0), None);
    assert_eq!(newer_than_read(0, 0), None);
}

fn built(shown: &str) -> vmm::AsBuilt {
    vmm::AsBuilt {
        memory: 64 * MIB,
        room_cpus: 1,
        room_memory: 64 * MIB,
        queues: 1,
        present: vec![0],
        reporting: true,
        blocks: vec![vmm::BlockQueues {
            name: "root".into(),
            queues: 1,
        }],
        shown: shown.to_owned(),
        ..Default::default()
    }
}

#[tokio::test]
async fn a_worker_whose_processors_show_less_refuses_the_machine_at_once_and_it_is_never_held_still()
 {
    let Handed {
        expected,
        comings,
        redirects,
        stayed,
        took,
        pauses,
        state,
        ..
    } = hand_over_ending("shows-less", Some(built(SHOWN)), "worker-0").await;
    assert!(
        expected.is_empty(),
        "worker-1 keeps nothing for the machine: {expected:?}"
    );
    assert_eq!(pauses, 0, "the machine is never held still");
    assert!(
        !CHUNKS
            .lock()
            .unwrap()
            .iter()
            .any(|(machine, _)| machine == "shows-less"),
        "nothing of its memory is sent"
    );
    assert!(
        comings.is_empty() && redirects.is_empty(),
        "nothing else of it is sent: {comings:?} {redirects:?}"
    );
    assert!(
        state.points.is_empty(),
        "it is not tried the longer way, through a point: {:?}",
        state.points.keys().collect::<Vec<_>>()
    );
    let [why] = stayed.as_slice() else {
        panic!("the move ends once, and says why: {stayed:?}");
    };
    for named in [
        "worker-1 can never run the machine",
        words::LACKING[0],
        words::LACKING[1],
    ] {
        assert!(
            why.contains(named),
            "it names the worker and what it lacks ({named}): {why}"
        );
    }
    assert!(
        !why.contains(words::NOT_LACKING),
        "what worker-1 can show is not named: {why}"
    );
    assert!(
        took < crate::work::REACHING,
        "a worker that can never run the machine is not asked again: the move ended after {took:?}"
    );
    let machine = &state.machines[&MachineId::from("shows-less")];
    assert_eq!(machine.on, Some("worker-0".into()));
    assert_eq!(machine.moving, None);
}

/// A machine started by firmware, built shown Hyper-V and never restored,
/// is refused by a worker whose KVM serves no Hyper-V (or cannot keep to
/// it), at once and in words: the move ends before the machine is held
/// still, as for any processor's feature that worker lacks.
#[cfg(not(target_arch = "aarch64"))]
#[tokio::test]
async fn a_worker_that_serves_no_hyper_v_refuses_a_firmware_s_machine_before_it_is_held_still() {
    let shown =
        format!("{SHOWN}, hyper-v 0x40000001.0 Eax 0x31237648, hyper-v 0x40000003.0 Eax 0xa73");
    let Handed {
        expected,
        stayed,
        pauses,
        state,
        ..
    } = hand_over_ending("hyper-v-unserved", Some(built(&shown)), "worker-0").await;
    assert!(
        expected.is_empty(),
        "worker-1 keeps nothing for the machine: {expected:?}"
    );
    assert_eq!(pauses, 0, "the machine is never held still");
    let [why] = stayed.as_slice() else {
        panic!("the move ends once, and says why: {stayed:?}");
    };
    for named in [
        "worker-1 can never run the machine",
        "Hyper-V's leaf 0x40000001 Eax 0x31237648",
        "Hyper-V's leaf 0x40000003 Eax 0xa73",
        "Linux 5.14 or later",
    ] {
        assert!(why.contains(named), "it names {named}: {why}");
    }
    let machine = &state.machines[&MachineId::from("hyper-v-unserved")];
    assert_eq!(machine.on, Some("worker-0".into()));
}

#[tokio::test]
async fn a_worker_whose_processors_show_as_much_or_more_takes_the_machine() {
    for name in ["shows-same", "shows-more"] {
        let Handed {
            expected, pauses, ..
        } = hand_over_named(name, Some(built(SHOWN))).await;
        let [Some(said)] = expected.as_slice() else {
            panic!("{name}: worker-1 expects the machine once: {expected:?}");
        };
        assert_eq!(
            said.shown, SHOWN,
            "{name}: it is told what the machine is shown"
        );
        assert!(
            pauses > 0,
            "{name}: the machine moves, held still at the end"
        );
    }
}

/// A worker whose KVM does not take an MSR the machine's state carries
/// takes the machine all the same: what the state carries is the host's
/// list, not the machine's, and an MSR left at its reset value is left out
/// of the restore, whose answer decides.
#[tokio::test]
async fn a_worker_whose_kvm_lacks_an_msr_the_machine_carries_takes_it_and_its_restore_decides() {
    let Handed { expected, .. } = hand_over_named(
        "msrs-lacking",
        Some(vmm::AsBuilt {
            msrs: CARRIED.to_vec(),
            ..built("")
        }),
    )
    .await;
    assert_eq!(expected.len(), 1, "worker-1 expects it: {expected:?}");
}

/// A worker whose KVM takes every MSR the machine's state carries takes it.
#[tokio::test]
async fn a_worker_whose_kvm_takes_every_msr_the_machine_carries_takes_it() {
    let Handed { expected, .. } = hand_over_named(
        "msrs-all",
        Some(vmm::AsBuilt {
            msrs: CARRIED.to_vec(),
            ..built("")
        }),
    )
    .await;
    assert_eq!(expected.len(), 1, "worker-1 expects it: {expected:?}");
}

/// A vmm of a build before says nothing of the MSRs: nothing is compared, and
/// the restore decides, as before.
#[tokio::test]
async fn a_machine_whose_vmm_does_not_say_its_msrs_moves_as_before() {
    let Handed { expected, .. } = hand_over_named("msrs-lacking-unsaid", Some(built(""))).await;
    assert_eq!(expected.len(), 1, "worker-1 expects it: {expected:?}");
}

/// A worker of a build before says nothing of what the machine is shown:
/// then nothing is compared, and the move goes as it went before.
#[tokio::test]
async fn a_machine_whose_worker_does_not_say_what_it_is_shown_moves_as_before() {
    let Handed { expected, .. } = hand_over_named("shows-less-unsaid", Some(built(""))).await;
    assert_eq!(
        expected.len(),
        1,
        "worker-1 expects it though its processors show less: {expected:?}"
    );
}

/// A worker of a later build may say what the machine is shown in a form this
/// one cannot read: it is not compared, and the restore decides.
#[tokio::test]
async fn a_machine_whose_shown_this_worker_cannot_read_moves_and_its_restore_decides() {
    let Handed { expected, .. } =
        hand_over_named("shows-less-unread", Some(built(words::UNREADABLE))).await;
    assert_eq!(
        expected.len(),
        1,
        "worker-1 expects it though its processors show less: {expected:?}"
    );
}

/// A worker of a build before reads an expect that says what the machine is
/// shown as one that does not: the field is new, and skipped by it.
#[test]
fn a_worker_of_a_build_before_reads_what_the_machine_is_shown_as_nothing() {
    use prost::Message;

    #[derive(Clone, PartialEq, prost::Message)]
    struct Before {
        #[prost(uint64, tag = "1")]
        memory: u64,
        #[prost(uint32, tag = "4")]
        queues: u32,
        #[prost(optional, string, tag = "8")]
        assets: Option<String>,
    }
    #[derive(Clone, PartialEq, prost::Message)]
    struct ExpectBefore {
        #[prost(string, tag = "1")]
        machine: String,
        #[prost(message, optional, tag = "3")]
        built: Option<Before>,
    }
    let sent = crate::proto::ExpectRequest {
        machine: "m".into(),
        built: Some(vmm::AsBuilt {
            assets: Some("a".into()),
            ..built(SHOWN)
        }),
        ..Default::default()
    };
    let read = ExpectBefore::decode(sent.encode_to_vec().as_slice()).expect("it reads");
    assert_eq!(
        read,
        ExpectBefore {
            machine: "m".into(),
            built: Some(Before {
                memory: 64 * MIB,
                queues: 1,
                assets: Some("a".into()),
            }),
        }
    );
}

/// A worker whose processors cannot show the machine what it is shown says so
/// at the Expect, and is not asked again in that run of the machine: a
/// second move to it, as a drain that picks it again asks, is called off at
/// once, holding nothing.
#[tokio::test]
async fn a_second_move_to_a_worker_whose_processors_show_less_is_called_off_at_once() {
    let handed = hand_over_ending("shows-less-moved-again", Some(built(SHOWN)), "worker-0").await;
    let (pauses_before, _, took) = handed.twice.expect("moved twice");
    assert_eq!(handed.pauses, pauses_before, "never held still");
    assert!(
        took < Duration::from_secs(2),
        "called off at once: {took:?}"
    );
    let [.., last] = handed.stayed.as_slice() else {
        panic!("the moves end, each saying why: {:?}", handed.stayed);
    };
    assert!(
        last.contains("worker-1 can never run the machine, as it said before in this run of it"),
        "{last}"
    );
}
