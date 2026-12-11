//! Sizes in bytes, written the way people write them.

use std::fmt;

/// A size in bytes: of a disk, of a machine's memory.
///
/// ```
/// use virtax::Bytes;
///
/// assert_eq!(Bytes::gib(4), Bytes::mib(4096));
/// assert_eq!(Bytes::gib(4).to_string(), "4 GiB");
/// assert_eq!(Bytes::new(1500).to_string(), "1500 B");
/// ```
///
/// A size worked out from a count, such as [`Bytes::tib`] of a count past 16 Mi, is kept whole even past what a
/// field of the control API holds (2⁶⁴ − 1 bytes); a request given such a size is refused before anything is sent,
/// [`Invalid::NotAsGiven`](crate::Invalid::NotAsGiven) with [`Given::Total`](crate::Given::Total).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Bytes(u128);

const KIB: u128 = 1 << 10;
const MIB: u128 = 1 << 20;
const GIB: u128 = 1 << 30;
const TIB: u128 = 1 << 40;

impl Bytes {
    /// This many bytes.
    #[must_use]
    pub const fn new(bytes: u64) -> Self {
        Self(bytes as u128)
    }

    /// This many KiB (1024 bytes each).
    #[must_use]
    pub const fn kib(count: u64) -> Self {
        Self(count as u128 * KIB)
    }

    /// This many MiB (2²⁰ bytes each).
    #[must_use]
    pub const fn mib(count: u64) -> Self {
        Self(count as u128 * MIB)
    }

    /// This many GiB (2³⁰ bytes each).
    #[must_use]
    pub const fn gib(count: u64) -> Self {
        Self(count as u128 * GIB)
    }

    /// This many TiB (2⁴⁰ bytes each).
    #[must_use]
    pub const fn tib(count: u64) -> Self {
        Self(count as u128 * TIB)
    }

    /// The size in bytes; past what a `u64` holds it answers `u64::MAX`, and [`whole`](Self::whole) answers the size
    /// itself.
    #[must_use]
    pub const fn get(self) -> u64 {
        if self.0 > u64::MAX as u128 {
            u64::MAX
        } else {
            self.0 as u64
        }
    }

    /// The size in bytes, whole.
    #[must_use]
    pub const fn whole(self) -> u128 {
        self.0
    }

    /// The two sizes together, or the largest size there is when that would not fit.
    #[must_use]
    pub const fn saturating_add(self, other: Self) -> Self {
        Self(self.0.saturating_add(other.0))
    }

    pub(crate) fn sent(self, field: &str) -> Result<u64, crate::Error> {
        crate::wire::as_given(field, crate::wire::Carried::Total(self.0))
    }
}

impl From<u64> for Bytes {
    fn from(bytes: u64) -> Self {
        Self::new(bytes)
    }
}

/// The size in bytes; past what a `u64` holds it answers `u64::MAX`, and [`Bytes::whole`] answers the size itself.
impl From<Bytes> for u64 {
    fn from(bytes: Bytes) -> Self {
        bytes.get()
    }
}

impl fmt::Display for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (unit, name) in [(TIB, "TiB"), (GIB, "GiB"), (MIB, "MiB"), (KIB, "KiB")] {
            if self.0 >= unit && self.0.is_multiple_of(unit) {
                return write!(f, "{} {name}", self.0 / unit);
            }
        }
        write!(f, "{} B", self.0)
    }
}
