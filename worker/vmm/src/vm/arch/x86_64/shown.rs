//! What a machine's processors show it of themselves, and whether a host can
//! show it as much: the features it may use, leaf by leaf, as one line of
//! text that a worker can carry and compare without opening KVM itself.

use std::collections::BTreeMap;
use std::fmt;

use kvm_bindings::{CpuId, KVM_MAX_CPUID_ENTRIES, kvm_cpuid_entry2};
use kvm_ioctls::Kvm;

use super::cpu::{self, Register};

type Place = (u32, u32, Register);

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
        Self(shown)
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
            .is_some_and(|bits| bits & (1 << 7) != 0)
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

    /// All this host can show a machine, as its KVM says.
    pub fn here() -> anyhow::Result<Self> {
        let kvm = Kvm::new()?;
        Ok(Self::of_host(
            &kvm.get_supported_cpuid(KVM_MAX_CPUID_ENTRIES)?,
        ))
    }

    /// Each thing this shows that `host` cannot, named so that a person can
    /// look it up; empty when `host` can show all of it.
    pub fn lacks(&self, host: &Self) -> Vec<String> {
        self.0
            .iter()
            .filter_map(|(&(function, index, register), bits)| {
                let offered = host.0.get(&(function, index, register)).copied();
                let lacking = bits & !offered.unwrap_or(0);
                (lacking != 0).then(|| {
                    let named: Vec<String> = (0..32)
                        .filter(|bit| lacking & (1 << bit) != 0)
                        .map(|bit| bit.to_string())
                        .collect();
                    let which = match named.len() {
                        1 => "bit",
                        _ => "bits",
                    };
                    format!(
                        "leaf {function:#x}.{index} {register:?} {lacking:#x} ({which} {})",
                        named.join(", ")
                    )
                })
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
            write!(f, "leaf {function:#x}.{index} {register:?} {bits:#x}")?;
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
                let (Some("leaf"), Some(leaf), Some(named), Some(bits), None) = (
                    words.next(),
                    words.next(),
                    words.next(),
                    words.next(),
                    words.next(),
                ) else {
                    return None;
                };
                let (function, index) = leaf.split_once('.')?;
                Some((
                    (number(function)?, index.parse().ok()?, register(named)?),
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
                "leaf 0x7.0 Ecx 0x80 (bit 7)",
                "leaf 0x80000008.0 Ebx 0x100000 (bit 20)"
            ]
        );
    }
}
