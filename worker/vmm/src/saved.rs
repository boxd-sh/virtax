use prost::Message;

use crate::proto::saved::{Architecture, State};

const MAGIC: &[u8; 8] = b"virtax-s";
/// The newest version of the state this vmm reads and writes.
pub const VERSION: u32 = 3;
/// The version of a state some of whose processors hold something of a
/// hypervisor the machine runs itself, and none a register of its own that
/// a vmm of a build before would leave out.
const WITH_NESTED: u32 = 2;
/// The version of a state none of whose processors holds anything of a
/// hypervisor the machine runs itself: such a state is written so, and a vmm
/// of a build before reads it as it always did.
const WITHOUT_NESTED: u32 = 1;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Undecodable {
    #[error("it is not a state a vmm saved")]
    Foreign,
    #[error(
        "it was saved in version {0} of the state, and this vmm reads only versions {WITHOUT_NESTED} to {VERSION}"
    )]
    Version(u32),
    #[error("it is damaged: {0}")]
    Damaged(String),
}

/// Whether a processor of the x86-64 machine `state` holds a register of its
/// own (the pointer of a shadow stack) that is not 0: a vmm of a build
/// before reads no such register, and would set it back at 0.
fn holds_registers(state: &State) -> bool {
    state.architecture() == Architecture::X8664
        && state.processors.iter().any(|processor| {
            processor
                .registers
                .iter()
                .any(|register| register.value.iter().any(|byte| *byte != 0))
        })
}

/// The version a state is written in: [`VERSION`] where an x86-64 processor
/// holds a register of its own that is not 0, which a vmm of a build before
/// leaves out; [`WITH_NESTED`] where one holds something of a hypervisor the
/// machine runs itself; [`WITHOUT_NESTED`] else, which every vmm reads. A
/// vmm that cannot read a state's version refuses it in words rather than
/// restore the machine without what it holds.
fn version_of(state: &State) -> u32 {
    if holds_registers(state) {
        return VERSION;
    }
    match state
        .processors
        .iter()
        .any(|processor| !processor.nested.is_empty())
    {
        true => WITH_NESTED,
        false => WITHOUT_NESTED,
    }
}

/// Whether this vmm reads a state of `version`.
pub fn reads(version: u32) -> bool {
    (WITHOUT_NESTED..=VERSION).contains(&version)
}

/// The newest version a machine's state may be saved in: [`VERSION`] where
/// it is `shown` shadow stacks, whose pointer may be anything once its guest
/// turns them on; [`WITH_NESTED`] where its processors were `seen` to hold
/// a hypervisor it runs itself; the first version otherwise.
pub fn saved_in(seen: bool, shown_shadow_stacks: bool) -> u32 {
    match (shown_shadow_stacks, seen) {
        (true, _) => VERSION,
        (false, true) => WITH_NESTED,
        (false, false) => WITHOUT_NESTED,
    }
}

/// Whether the machine whose state is `state` was seen to hold a hypervisor
/// it runs itself: its state says it was, here or where it ran before, or a
/// processor of it was saved with its nested state.
pub fn hypervisor_seen(state: &State) -> bool {
    state.hypervisor_seen
        || state
            .processors
            .iter()
            .any(|processor| !processor.nested.is_empty())
}

/// The newest version of the saved state a worker reads, from what it said:
/// a worker that said nothing reads the first version alone.
pub fn read_up_to(said: u32) -> u32 {
    said.max(WITHOUT_NESTED)
}

pub fn encode(state: &State) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(MAGIC.len() + 4 + state.encoded_len());
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&version_of(state).to_le_bytes());
    state
        .encode(&mut bytes)
        .expect("a Vec grows to hold the state");
    bytes
}

pub fn decode(bytes: &[u8]) -> Result<State, Undecodable> {
    let rest = bytes.strip_prefix(MAGIC).ok_or(Undecodable::Foreign)?;
    let (version, body) = rest.split_first_chunk::<4>().ok_or(Undecodable::Foreign)?;
    let version = u32::from_le_bytes(*version);
    if !reads(version) {
        return Err(Undecodable::Version(version));
    }
    State::decode(body).map_err(|error| Undecodable::Damaged(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The state of a vmm of the build before, which knows no owed slots.
    #[derive(Clone, PartialEq, prost::Message)]
    struct Before {
        #[prost(uint32, tag = "2")]
        cpus: u32,
        #[prost(message, repeated, tag = "7")]
        devices: Vec<crate::proto::saved::Device>,
    }

    /// Owed slots are a field of their own in the same version: a vmm of the
    /// build before reads such a state and only does not know them, as it
    /// never did.
    #[test]
    fn a_state_with_owed_slots_is_read_by_a_build_that_knows_none() {
        let state = State {
            cpus: 2,
            owed: vec![3, 7],
            ..State::default()
        };
        let bytes = encode(&state);
        let body = &bytes[MAGIC.len() + 4..];
        assert_eq!(Before::decode(body).unwrap().cpus, 2);
        let before = Before {
            cpus: 2,
            devices: Vec::new(),
        };
        let mut old = MAGIC.to_vec();
        old.extend_from_slice(&WITHOUT_NESTED.to_le_bytes());
        old.extend_from_slice(&before.encode_to_vec());
        assert!(decode(&old).unwrap().owed.is_empty());
    }

    /// The legacy devices as a vmm of the build before saves them: no clock
    /// setting, no timer.
    #[derive(Clone, PartialEq, prost::Message)]
    struct LegacyBefore {
        #[prost(uint32, tag = "2")]
        clock_index: u32,
        #[prost(uint32, tag = "3")]
        pci_address: u32,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    struct StateBefore {
        #[prost(uint32, tag = "2")]
        cpus: u32,
        #[prost(message, optional, tag = "6")]
        legacy: Option<LegacyBefore>,
    }

    /// The clock's setting and the timer's count are fields of their own in
    /// the same version: a state of a build before is read with neither (the
    /// setting 0, the timer counting from nothing, as that build did), and a
    /// build before reads a state of this one, only not knowing them.
    #[test]
    fn the_clock_s_setting_and_the_timer_s_count_are_read_by_builds_either_side() {
        let before = StateBefore {
            cpus: 2,
            legacy: Some(LegacyBefore {
                clock_index: 5,
                pci_address: 9,
            }),
        };
        let mut old = MAGIC.to_vec();
        old.extend_from_slice(&WITHOUT_NESTED.to_le_bytes());
        old.extend_from_slice(&before.encode_to_vec());
        let legacy = decode(&old).unwrap().legacy.unwrap();
        assert_eq!(
            (legacy.clock_index, legacy.clock_setting, legacy.timer),
            (5, 0, 0)
        );
        let state = State {
            cpus: 2,
            legacy: Some(crate::proto::saved::Legacy {
                clock_index: 5,
                pci_address: 9,
                clock_setting: -3_600,
                timer: 12_345,
                ..Default::default()
            }),
            ..State::default()
        };
        let bytes = encode(&state);
        let read_before = StateBefore::decode(&bytes[MAGIC.len() + 4..]).unwrap();
        assert_eq!(
            read_before, before,
            "a build before carries it on, as a state of its own"
        );
        assert_eq!(decode(&bytes).unwrap(), state);
    }

    #[test]
    fn a_state_reads_back_as_it_was_saved() {
        let state = State {
            cpus: 2,
            memory: 1 << 30,
            ..State::default()
        };
        assert_eq!(decode(&encode(&state)), Ok(state));
    }

    /// What a vmm of the build before does with a state's head: it reads
    /// version 1 only, and refuses any other in its own words.
    fn read_by_a_build_before(bytes: &[u8]) -> Result<State, String> {
        let version = u32::from_le_bytes(bytes[MAGIC.len()..MAGIC.len() + 4].try_into().unwrap());
        if version != 1 {
            return Err(format!(
                "it was saved in version {version} of the state, and this vmm reads only version 1"
            ));
        }
        State::decode(&bytes[MAGIC.len() + 4..]).map_err(|error| error.to_string())
    }

    /// A state none of whose processors holds anything of a hypervisor the
    /// machine runs itself is written in version 1, which a vmm of the build
    /// before reads as it always did: nothing to carry.
    #[test]
    fn a_state_with_no_hypervisor_of_its_own_is_read_by_a_build_before() {
        let state = State {
            cpus: 2,
            processors: vec![crate::proto::saved::Processor::default(); 2],
            ..State::default()
        };
        let bytes = encode(&state);
        assert_eq!(bytes[MAGIC.len()..MAGIC.len() + 4], 1u32.to_le_bytes());
        assert_eq!(read_by_a_build_before(&bytes), Ok(state.clone()));
        assert_eq!(decode(&bytes), Ok(state));
    }

    /// A machine seen to hold a hypervisor it runs itself keeps that in its
    /// state, wherever the state goes (a move, a hibernation, a point), and
    /// the vmm it is restored by is told it again; a state that says only
    /// that, its processors holding none now, stays of version 1, which a
    /// vmm of the build before reads (it knows no such field, and leaves it).
    #[test]
    fn a_machine_seen_with_a_hypervisor_keeps_it_in_its_state() {
        let seen = State {
            cpus: 1,
            processors: vec![crate::proto::saved::Processor::default()],
            hypervisor_seen: true,
            ..State::default()
        };
        let bytes = encode(&seen);
        assert_eq!(bytes[MAGIC.len()..MAGIC.len() + 4], 1u32.to_le_bytes());
        let read = decode(&bytes).expect("read");
        assert!(hypervisor_seen(&read), "kept through its state");
        let holding = State {
            processors: vec![crate::proto::saved::Processor {
                nested: vec![1],
                ..Default::default()
            }],
            ..State::default()
        };
        assert!(hypervisor_seen(&holding), "a processor saved with one");
        assert!(!hypervisor_seen(&State::default()), "one never seen");
    }

    /// The state of a vmm of 0.1.29, which knows a machine seen with a
    /// hypervisor of its own but not one taken without it.
    #[derive(Clone, PartialEq, prost::Message)]
    struct Of0129 {
        #[prost(uint32, tag = "2")]
        cpus: u32,
        #[prost(bool, tag = "14")]
        hypervisor_seen: bool,
    }

    /// A state taken without the hypervisor the machine runs itself keeps
    /// none of its nested state: it is of version 1, and a vmm of 0.1.29
    /// reads it, skipping the field it does not know, as a state with none;
    /// this build reads it with the field.
    #[test]
    fn a_state_taken_without_its_hypervisor_is_of_version_1_and_read_by_0_1_29() {
        let state = State {
            cpus: 2,
            processors: vec![crate::proto::saved::Processor::default(); 2],
            hypervisor_seen: true,
            taken_without_hypervisor: true,
            ..State::default()
        };
        let bytes = encode(&state);
        assert_eq!(bytes[MAGIC.len()..MAGIC.len() + 4], 1u32.to_le_bytes());
        let read = Of0129::decode(&bytes[MAGIC.len() + 4..]).expect("read by 0.1.29");
        assert_eq!(
            read,
            Of0129 {
                cpus: 2,
                hypervisor_seen: true
            }
        );
        assert!(decode(&bytes).expect("read").taken_without_hypervisor);
    }

    /// A state one of whose processors holds a hypervisor's state of its
    /// own is written in version 2: a vmm of the build before refuses it in
    /// words, and never restores the machine without it; this build reads it.
    #[test]
    fn a_state_with_a_hypervisor_of_its_own_is_refused_by_a_build_before() {
        let state = State {
            cpus: 2,
            processors: vec![
                crate::proto::saved::Processor::default(),
                crate::proto::saved::Processor {
                    nested: vec![1, 2, 3],
                    ..Default::default()
                },
            ],
            ..State::default()
        };
        let bytes = encode(&state);
        assert_eq!(bytes[MAGIC.len()..MAGIC.len() + 4], 2u32.to_le_bytes());
        assert_eq!(
            read_by_a_build_before(&bytes),
            Err(String::from(
                "it was saved in version 2 of the state, and this vmm reads only version 1"
            ))
        );
        assert_eq!(decode(&bytes), Ok(state));
    }

    /// The pointer of a shadow stack, a register of KVM's own on x86-64,
    /// makes a state of version 3: a vmm of a build before reads no such
    /// register, and refuses the state in words rather than set the pointer
    /// back at 0. A pointer of 0 needs nothing of it, so such a state keeps
    /// the version it would have had. An arm64 state holds every register,
    /// and every arm64 build reads them all.
    #[test]
    fn a_state_holding_a_shadow_stack_pointer_is_refused_by_a_build_before() {
        let pointer = |value: u64| crate::proto::saved::Processor {
            registers: vec![crate::proto::saved::Register {
                id: 0x2030_0003_0000_0000,
                value: value.to_le_bytes().to_vec(),
            }],
            ..Default::default()
        };
        let version = |state: &State| {
            u32::from_le_bytes(
                encode(state)[MAGIC.len()..MAGIC.len() + 4]
                    .try_into()
                    .unwrap(),
            )
        };
        let holding = State {
            cpus: 2,
            processors: vec![pointer(0), pointer(0x7fff_f000)],
            ..State::default()
        };
        assert_eq!(version(&holding), 3);
        assert_eq!(
            read_by_a_build_before(&encode(&holding)),
            Err(String::from(
                "it was saved in version 3 of the state, and this vmm reads only version 1"
            ))
        );
        assert_eq!(decode(&encode(&holding)), Ok(holding));
        let at_zero = State {
            cpus: 1,
            processors: vec![pointer(0)],
            ..State::default()
        };
        assert_eq!(
            version(&at_zero),
            1,
            "a pointer of 0 needs no newer version"
        );
        let nested_at_zero = State {
            processors: vec![crate::proto::saved::Processor {
                nested: vec![1],
                ..pointer(0)
            }],
            ..State::default()
        };
        assert_eq!(version(&nested_at_zero), 2);
        let arm64 = State {
            architecture: crate::proto::saved::Architecture::Arm64.into(),
            processors: vec![pointer(0x7fff_f000)],
            ..State::default()
        };
        assert_eq!(
            version(&arm64),
            1,
            "an arm64 state's registers are read by every build"
        );
        assert!(reads(3) && reads(2) && reads(1) && !reads(4));
    }

    #[test]
    fn another_version_is_refused_before_it_is_read() {
        let mut bytes = encode(&State::default());
        bytes[MAGIC.len()..MAGIC.len() + 4].copy_from_slice(&(VERSION + 1).to_le_bytes());
        assert_eq!(decode(&bytes), Err(Undecodable::Version(VERSION + 1)));
        assert_eq!(decode(b"something else"), Err(Undecodable::Foreign));
    }
}
