//! What the object store client is measured against on one machine: a proxy in
//! front of a local store that adds a first-byte latency with a tail, caps
//! bandwidth per connection and in all, and answers SlowDown or resets a
//! connection on purpose, behind plain TCP or TLS.

mod goaway;
mod google_metadata;
mod metadata;
pub mod nightly;
mod proxy;
pub mod real;
mod shape;
mod tls;
pub mod zonal_trials;

use std::time::Duration;

pub use goaway::GoAwayFront;
pub use google_metadata::{GoogleMetadata, WRITING, google_token};
pub use metadata::{Metadata, ROLE, key_of};
pub use proxy::{Counts, Faults, Front, Proxy, Upstream};
pub use shape::Rate;
pub use tls::{Certified, NotCertified, certified, trusting};

/// A share of requests, in thousandths.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Share(u16);

impl Share {
    pub const NONE: Self = Self(0);
    pub const ALL: Self = Self(1000);

    #[must_use]
    pub const fn per_mille(thousandths: u16) -> Option<Self> {
        match thousandths {
            0..=1000 => Some(Self(thousandths)),
            _ => None,
        }
    }

    #[must_use]
    pub const fn thousandths(self) -> u16 {
        self.0
    }
}

/// How long the head of an answer waits once the request is in.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Latency {
    #[default]
    None,
    Fixed(Duration),
    /// Log-normal around `median`, with one answer in a hundred past `p99`;
    /// never more than four times `p99`.
    Tailed {
        median: Duration,
        p99: Duration,
    },
}

/// The 99th percentile of the standard normal distribution.
const Z99: f64 = 2.326_347_874_040_841;

impl Latency {
    fn draw(self, random: &mut Random) -> Duration {
        match self {
            Self::None => Duration::ZERO,
            Self::Fixed(wait) => wait,
            Self::Tailed { median, p99 } => {
                let spread = (p99.as_secs_f64() / median.as_secs_f64().max(f64::MIN_POSITIVE))
                    .ln()
                    .max(0.0)
                    / Z99;
                let wait = median.as_secs_f64() * (spread * random.normal()).exp();
                Duration::from_secs_f64(wait).min(p99.saturating_mul(4))
            }
        }
    }
}

/// splitmix64: the same seed gives the same faults, run after run.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    #[expect(clippy::cast_precision_loss, reason = "53 bits are exact")]
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1_u64 << 53) as f64
    }

    fn thousandth(&mut self) -> u16 {
        u16::try_from(self.next() % 1000).unwrap_or(0)
    }

    fn normal(&mut self) -> f64 {
        let near = 1.0 - self.unit();
        let turn = self.unit();
        (-2.0 * near.ln()).sqrt() * (std::f64::consts::TAU * turn).cos()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tailed_latency_has_its_median_and_its_tail() {
        let latency = Latency::Tailed {
            median: Duration::from_millis(20),
            p99: Duration::from_millis(100),
        };
        let mut random = Random(7);
        let mut drawn: Vec<Duration> = (0..20_000).map(|_| latency.draw(&mut random)).collect();
        drawn.sort();
        let median = drawn[drawn.len() / 2].as_secs_f64();
        let p99 = drawn[drawn.len() * 99 / 100].as_secs_f64();
        assert!((0.018..0.022).contains(&median), "median {median}");
        assert!((0.085..0.115).contains(&p99), "p99 {p99}");
        assert!(
            drawn
                .last()
                .is_some_and(|most| *most <= Duration::from_millis(400))
        );
    }

    #[test]
    fn a_share_is_at_most_all() {
        assert_eq!(Share::per_mille(1000), Some(Share::ALL));
        assert_eq!(Share::per_mille(1001), None);
    }
}
