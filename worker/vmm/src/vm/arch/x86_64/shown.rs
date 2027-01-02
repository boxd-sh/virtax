//! What a machine's processors show it of themselves, and whether a host can
//! show it as much: the features it may use, leaf by leaf, as one line of
//! text that a worker can carry and compare without opening KVM itself.

use std::collections::BTreeMap;
use std::fmt;

use kvm_bindings::{CpuId, KVM_MAX_CPUID_ENTRIES, kvm_cpuid_entry2};
use kvm_ioctls::Kvm;

use super::cpu::{self, Register};

/// Leaf 7's shadow stacks (ECX bit 7).
const SHADOW_STACKS: u32 = 1 << 7;

type Place = (u32, u32, Register);

/// The places of Hyper-V's leaves a machine started by firmware is compared
/// by: its interface (Hv#1), the MSRs and features it may use, and what it
/// is asked to do. They are said apart from the processor's (`hyper-v`, not
/// `leaf`), so that a worker of a build before, which cannot read them,
/// compares nothing and leaves such a machine to its restore.
const HYPER_V: [Place; 4] = [
    (0x4000_0001, 0, Register::Eax),
    (0x4000_0003, 0, Register::Eax),
    (0x4000_0003, 0, Register::Edx),
    (0x4000_0004, 0, Register::Eax),
];

/// Whether `function` is a leaf of a hypervisor's, not of the processor's.
fn of_a_hypervisor(function: u32) -> bool {
    (0x4000_0000..0x4000_0100).contains(&function)
}

/// The bits of `entries`, Hyper-V's leaves as a machine is shown them or as
/// a host serves them, at the places a machine is compared by.
fn hyper_v_of(entries: &[kvm_cpuid_entry2], into: &mut BTreeMap<Place, u32>) {
    for entry in entries {
        for (function, index, register) in HYPER_V {
            if (entry.function, entry.index) == (function, index) {
                let bits = register.of(entry);
                if bits != 0 {
                    *into.entry((function, index, register)).or_default() |= bits;
                }
            }
        }
    }
}

/// Each leaf's register's bits: for a machine, those of [`cpu::FEATURES`] it
/// was given; for a host, all it can give.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shown(BTreeMap<Place, u32>);

const REGISTERS: [Register; 4] = [Register::Eax, Register::Ebx, Register::Ecx, Register::Edx];

impl Shown {
    /// What a machine given `entries` uses of them.
    pub fn of_machine(entries: &[kvm_cpuid_entry2]) -> Self {
        let mut shown = BTreeMap::new();
        for entry in entries {
            for (register, mask) in cpu::FEATURES
                .iter()
                .filter(|feature| {
                    feature.function == entry.function && feature.index == entry.index
                })
                .flat_map(|feature| feature.registers.iter())
            {
                let bits = register.of(entry) & mask;
                if bits != 0 {
                    *shown
                        .entry((entry.function, entry.index, *register))
                        .or_default() |= bits;
                }
            }
        }
        if super::hyper_v::shown(entries) {
            hyper_v_of(entries, &mut shown);
        }
        Self(shown)
    }

    /// This, with what a host that serves `hyper_v` (its Hyper-V as a machine
    /// started by firmware is shown it) can show of Hyper-V; as it is, where
    /// it serves none.
    pub fn with_hyper_v(mut self, hyper_v: Option<&[kvm_cpuid_entry2]>) -> Self {
        if let Some(hyper_v) = hyper_v {
            hyper_v_of(hyper_v, &mut self.0);
        }
        self
    }

    /// Whether the machine is shown VMX (CPUID leaf 1, ECX bit 5): a
    /// hypervisor it runs itself may hold VMX operation on its processors.
    pub fn shows_vmx(&self) -> bool {
        self.0
            .get(&(1, 0, Register::Ecx))
            .is_some_and(|bits| bits & (1 << 5) != 0)
    }

    /// Whether the machine is shown shadow stacks (CPUID leaf 7, ECX bit 7):
    /// its state then holds their pointer, a register of KVM's own.
    pub fn shows_shadow_stacks(&self) -> bool {
        self.0
            .get(&(7, 0, Register::Ecx))
            .is_some_and(|bits| bits & SHADOW_STACKS != 0)
    }

    /// All a host whose KVM supports `supported` can show a machine.
    pub fn of_host(supported: &CpuId) -> Self {
        let mut shown = BTreeMap::new();
        for entry in supported.as_slice() {
            for register in REGISTERS {
                let bits = register.of(entry);
                if bits != 0 {
                    *shown
                        .entry((entry.function, entry.index, register))
                        .or_default() |= bits;
                }
            }
        }
        Self(shown)
    }

    /// All this host can show a machine: what its KVM supports, less a
    /// feature whose state it does not carry, as a machine started here is
    /// shown it ([`super::cpu::cpuid`]).
    pub fn here() -> anyhow::Result<Self> {
        let kvm = Kvm::new()?;
        Ok(Self::carried_of_host(
            &kvm.get_supported_cpuid(KVM_MAX_CPUID_ENTRIES)?,
            super::state::carried(),
        )?
        .with_hyper_v(super::hyper_v::served(&kvm)))
    }

    /// What this host can show a machine shown `machine`: as [`Self::here`],
    /// but of Hyper-V only where `machine` shows it, so that a kernel's
    /// machine asks this host's KVM nothing of it.
    pub fn here_for(machine: &Self) -> anyhow::Result<Self> {
        let kvm = Kvm::new()?;
        let here = Self::carried_of_host(
            &kvm.get_supported_cpuid(KVM_MAX_CPUID_ENTRIES)?,
            super::state::carried(),
        )?;
        Ok(match machine.shows_hyper_v() {
            true => here.with_hyper_v(super::hyper_v::served(&kvm)),
            false => here,
        })
    }

    /// Whether this shows any of Hyper-V, as a machine started by firmware is
    /// shown it.
    pub fn shows_hyper_v(&self) -> bool {
        self.0
            .keys()
            .any(|(function, ..)| of_a_hypervisor(*function))
    }

    /// What a host whose KVM supports `supported`, and that carries
    /// `carried` of a machine's state, can show a machine.
    pub(super) fn carried_of_host(
        supported: &CpuId,
        carried: super::state::Carried,
    ) -> anyhow::Result<Self> {
        let mut entries = supported.as_slice().to_vec();
        super::cpu::carried_only(&mut entries, carried);
        Ok(Self::of_host(
            &CpuId::from_entries(&entries).map_err(|error| anyhow::anyhow!("{error:?}"))?,
        ))
    }

    /// Each thing this shows that `host` cannot, named so that a person can
    /// look it up; empty when `host` can show all of it.
    pub fn lacks(&self, host: &Self) -> Vec<String> {
        self.0
            .iter()
            .flat_map(|(&(function, index, register), bits)| {
                let offered = host.0.get(&(function, index, register)).copied();
                let mut lacking = bits & !offered.unwrap_or(0);
                let mut said = Vec::new();
                // Shadow stacks, said as a person can act on: a host lacks
                // them when its processor has none, or when its KVM, before
                // Linux 6.18, does not give their pointer.
                if (function, index, register) == (7, 0, Register::Ecx)
                    && lacking & SHADOW_STACKS != 0
                {
                    said.push(String::from(
                        "shadow stacks, which this host's processor or its KVM (Linux 6.18 or later) does not carry",
                    ));
                    lacking &= !SHADOW_STACKS;
                }
                if lacking != 0 && of_a_hypervisor(function) {
                    said.push(format!(
                        "Hyper-V's leaf {function:#x} {register:?} {lacking:#x}, which this host's KVM does not serve or cannot keep to (it needs Hyper-V in its KVM, and Linux 5.14 or later)"
                    ));
                    lacking = 0;
                }
                if lacking != 0 {
                    let named: Vec<String> = (0..32)
                        .filter(|bit| lacking & (1 << bit) != 0)
                        .map(|bit| bit.to_string())
                        .collect();
                    let which = match named.len() {
                        1 => "bit",
                        _ => "bits",
                    };
                    said.push(format!(
                        "leaf {function:#x}.{index} {register:?} {lacking:#x} ({which} {})",
                        named.join(", ")
                    ));
                }
                said
            })
            .collect()
    }
}

impl fmt::Display for Shown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut first = true;
        for ((function, index, register), bits) in &self.0 {
            if !first {
                f.write_str(", ")?;
            }
            first = false;
            let word = if of_a_hypervisor(*function) {
                "hyper-v"
            } else {
                "leaf"
            };
            write!(f, "{word} {function:#x}.{index} {register:?} {bits:#x}")?;
        }
        Ok(())
    }
}

/// What cannot be read as [`Shown`].
#[derive(Debug, thiserror::Error)]
#[error("what the machine's processors show it cannot be read at {at:?}")]
pub struct NotShown {
    at: String,
}

fn number(text: &str) -> Option<u32> {
    u32::from_str_radix(text.strip_prefix("0x")?, 16).ok()
}

fn register(text: &str) -> Option<Register> {
    REGISTERS
        .into_iter()
        .find(|register| format!("{register:?}") == text)
}

impl std::str::FromStr for Shown {
    type Err = NotShown;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut shown = BTreeMap::new();
        for part in text.split(", ").filter(|part| !part.is_empty()) {
            let read = || -> Option<(Place, u32)> {
                let mut words = part.split(' ');
                let (Some(word), Some(leaf), Some(named), Some(bits), None) = (
                    words.next(),
                    words.next(),
                    words.next(),
                    words.next(),
                    words.next(),
                ) else {
                    return None;
                };
                let (function, index) = leaf.split_once('.')?;
                let function = number(function)?;
                // A hypervisor's leaf is said so, a processor's as a leaf.
                let hypervisor = match word {
                    "leaf" => false,
                    "hyper-v" => true,
                    _ => return None,
                };
                if hypervisor != of_a_hypervisor(function) {
                    return None;
                }
                Some((
                    (function, index.parse().ok()?, register(named)?),
                    number(bits)?,
                ))
            };
            let (place, bits) = read().ok_or_else(|| NotShown {
                at: part.to_owned(),
            })?;
            *shown.entry(place).or_default() |= bits;
        }
        Ok(Self(shown))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(function: u32, index: u32, ecx: u32, ebx: u32) -> kvm_cpuid_entry2 {
        kvm_cpuid_entry2 {
            function,
            index,
            ecx,
            ebx,
            ..Default::default()
        }
    }

    /// Hyper-V as a host's KVM 6.18 serves it, masked as a machine started by
    /// firmware is shown it (hyper_v::with), and the processor's leaf 1.
    fn firmware_s() -> Vec<kvm_cpuid_entry2> {
        let leaf = |function: u32, eax: u32, edx: u32| kvm_cpuid_entry2 {
            function,
            eax,
            edx,
            ..Default::default()
        };
        super::super::hyper_v::with(
            &[entry(1, 0, 0x8000_0000, 0)],
            &[
                leaf(0x4000_0000, 0x4000_0082, 0),
                leaf(0x4000_0001, 0x3123_7648, 0),
                leaf(0x4000_0003, 0xaaff, 0x0008_4d12),
                leaf(0x4000_0004, 0x0004_0e2c, 0),
            ],
        )
    }

    /// A machine started by firmware carries what it is shown of Hyper-V in
    /// what it is shown, said apart from the processor's (`hyper-v`), and read
    /// back whole; a host that serves no Hyper-V, or cannot keep to it, is
    /// found lacking it before the machine is held, in words; one that serves
    /// it as much is not. A kernel's machine carries none.
    #[test]
    fn a_firmware_s_machine_is_compared_by_its_hyper_v_before_it_is_held() {
        let entries = firmware_s();
        let machine = Shown::of_machine(&entries);
        let said = machine.to_string();
        assert!(
            said.contains("hyper-v 0x40000001.0 Eax 0x31237648"),
            "{said}"
        );
        assert!(!said.contains("leaf 0x4000"), "{said}");
        assert_eq!(said.parse::<Shown>().expect("read back"), machine);
        let host = CpuId::from_entries(&[entry(1, 0, 0x8000_0000, 0)]).expect("fits");
        let lacking = machine.lacks(&Shown::of_host(&host).with_hyper_v(None));
        assert_eq!(lacking.len(), 4, "{lacking:?}");
        assert!(
            lacking
                .iter()
                .all(|said| said.starts_with("Hyper-V's leaf 0x4000000")
                    && said.contains("Linux 5.14 or later")),
            "{lacking:?}"
        );
        let serving = Shown::of_host(&host).with_hyper_v(Some(&entries));
        assert!(machine.lacks(&serving).is_empty());
        assert_eq!(
            Shown::of_machine(&[entry(1, 0, 0x8000_0000, 0)]).to_string(),
            "",
            "a kernel's machine shows no Hyper-V to compare"
        );
    }

    /// A hypervisor's leaf is read only as Hyper-V's and a processor's only
    /// as a leaf: so a worker of a build before, which reads leaves alone,
    /// cannot read a firmware machine's Hyper-V, and leaves it to its
    /// restore, as it does for anything it cannot read.
    #[test]
    fn a_hypervisor_s_leaf_is_read_only_as_hyper_v_s() {
        assert!("leaf 0x40000001.0 Eax 0x31237648".parse::<Shown>().is_err());
        assert!("hyper-v 0x7.0 Ebx 0x1".parse::<Shown>().is_err());
        assert!("hyper-v 0x40000003.0 Edx 0x4110".parse::<Shown>().is_ok());
        assert!("leaf 0x7.0 Ebx 0x1".parse::<Shown>().is_ok());
    }

    /// What a host can show a machine leaves out a feature whose state it
    /// does not carry, as what a machine started there is shown does: a
    /// machine shown shadow stacks elsewhere is found lacking them before it
    /// is built, not at its restore.
    #[test]
    fn a_host_that_does_not_carry_shadow_stacks_cannot_show_them() {
        let supported = CpuId::from_entries(&[entry(7, 0, 0x80 | 0x1, 0)]).expect("fits");
        let carried = |shadow_stacks| super::super::state::Carried {
            shadow_stacks,
            indirect_branches: true,
        };
        let machine = Shown::of_machine(&[entry(7, 0, 0x80, 0)]);
        let carrying = Shown::carried_of_host(&supported, carried(true)).expect("shown");
        assert!(machine.lacks(&carrying).is_empty());
        let not = Shown::carried_of_host(&supported, carried(false)).expect("shown");
        assert!(!machine.lacks(&not).is_empty(), "lacks shadow stacks");
        assert!(!not.shows_shadow_stacks());
    }

    /// A host lacking shadow stacks is said so in words a person can act
    /// on; any other bit lacking beside them is named as before.
    #[test]
    fn shadow_stacks_lacking_are_said_in_words() {
        let machine = Shown::of_machine(&[entry(7, 0, 0x80 | 0x2, 0)]);
        let host = Shown::of_machine(&[entry(7, 0, 0, 0)]);
        assert_eq!(
            machine.lacks(&host),
            vec![
                String::from(
                    "shadow stacks, which this host's processor or its KVM (Linux 6.18 or later) does not carry"
                ),
                String::from("leaf 0x7.0 Ecx 0x2 (bit 1)"),
            ]
        );
    }

    #[test]
    fn what_a_machine_is_shown_reads_back_as_written() {
        let shown = Shown::of_machine(&[
            entry(7, 0, 0x80, 0x1),
            entry(0x8000_0008, 0, 0, 0x10_0000),
            entry(4, 0, u32::MAX, u32::MAX),
        ]);
        let written = shown.to_string();
        assert_eq!(
            written,
            "leaf 0x7.0 Ebx 0x1, leaf 0x7.0 Ecx 0x80, leaf 0x80000008.0 Ebx 0x100000"
        );
        assert_eq!(written.parse::<Shown>().expect("it reads"), shown);
        assert_eq!(
            "".parse::<Shown>().expect("nothing reads"),
            Shown::default()
        );
        for wrong in ["leaf 7.0 Ecx 0x80", "leaf 0x7.0 Esi 0x80", "0x7.0 Ecx 0x80"] {
            assert!(wrong.parse::<Shown>().is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_host_lacks_only_what_it_cannot_give_of_what_the_machine_was_shown() {
        let machine =
            Shown::of_machine(&[entry(7, 0, 0x80, 0x1), entry(0x8000_0008, 0, 0, 0x10_0000)]);
        let same =
            CpuId::from_entries(&[entry(7, 0, 0x80, 0x1), entry(0x8000_0008, 0, 0, 0x10_0000)])
                .expect("a CPUID fits");
        let more =
            CpuId::from_entries(&[entry(7, 0, 0xff, 0xff), entry(0x8000_0008, 0, 0, 0x30_0000)])
                .expect("a CPUID fits");
        let less = CpuId::from_entries(&[entry(7, 0, 0, 0x1)]).expect("a CPUID fits");
        assert!(machine.lacks(&Shown::of_host(&same)).is_empty());
        assert!(machine.lacks(&Shown::of_host(&more)).is_empty());
        assert_eq!(
            machine.lacks(&Shown::of_host(&less)),
            [
                "shadow stacks, which this host's processor or its KVM (Linux 6.18 or later) does not carry",
                "leaf 0x80000008.0 Ebx 0x100000 (bit 20)"
            ]
        );
    }
}
