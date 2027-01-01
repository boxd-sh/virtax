//! What a host writes of a machine's restarts of itself: each of the first
//! [`EACH`] after a minute with none, and beyond them only how many there
//! were since, at most once a [`SINCE`]. However often a machine restarts
//! itself, what is written of it stays bounded.

use std::time::{Duration, Instant};

/// How many restarts in a row are each said.
pub const EACH: u32 = 10;
/// How long at least between two sayings of how many restarts there were,
/// and how long with none before each is said again.
pub const SINCE: Duration = Duration::from_secs(60);

/// What is said of restarts just seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Said {
    /// They are said, as each is: `untold` restarts before them were counted
    /// and not yet said.
    Each { untold: u64 },
    /// Only how many there were since the last saying, `over` ago.
    Since { restarts: u64, over: Duration },
    /// Nothing: they are counted, for the next saying.
    Nothing,
}

impl Said {
    /// Whether what came with the restarts is said with them, or only counted.
    pub fn each(self) -> bool {
        matches!(self, Self::Each { .. })
    }
}

/// The restarts of one machine seen so far, as they are said.
#[derive(Debug, Default)]
pub struct Restarts {
    each: u32,
    untold: u64,
    last: Option<Instant>,
    told: Option<Instant>,
}

impl Restarts {
    /// `count` restarts seen at `now` (more than one where several came
    /// between two looks): what is said of them.
    pub fn seen(&mut self, now: Instant, count: u64) -> Said {
        if count == 0 {
            return Said::Nothing;
        }
        let quiet = self
            .last
            .is_none_or(|last| now.saturating_duration_since(last) >= SINCE);
        self.last = Some(now);
        if quiet {
            self.each = 0;
        }
        if self.each < EACH {
            self.each += 1;
            self.told = Some(now);
            return Said::Each {
                untold: std::mem::take(&mut self.untold),
            };
        }
        self.untold += count;
        let since = self.told.unwrap_or(now);
        let over = now.saturating_duration_since(since);
        if over < SINCE {
            return Said::Nothing;
        }
        self.told = Some(now);
        Said::Since {
            restarts: std::mem::take(&mut self.untold),
            over,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said_of(gaps: impl IntoIterator<Item = Duration>) -> (Vec<Said>, u64) {
        let mut restarts = Restarts::default();
        let mut now = Instant::now();
        let mut said = Vec::new();
        let mut count = 0;
        for gap in gaps {
            now += gap;
            count += 1;
            let this = restarts.seen(now, 1);
            if this != Said::Nothing {
                said.push(this);
            }
        }
        (said, count)
    }

    #[test]
    fn a_machine_restarting_every_30_ms_is_said_ten_times_then_once_a_minute() {
        let (said, count) = said_of(std::iter::repeat_n(Duration::from_millis(30), 600));
        assert_eq!(count, 600, "600 restarts over 18 s");
        assert_eq!(
            said.len(),
            10,
            "the first ten, and no minute has passed since: {said:?}"
        );
        let (said, _) = said_of(std::iter::repeat_n(Duration::from_millis(30), 20_000));
        let each = said.iter().filter(|said| said.each()).count();
        let since: Vec<u64> = said
            .iter()
            .filter_map(|said| match said {
                Said::Since { restarts, over } => {
                    assert!(*over >= SINCE, "{over:?}");
                    Some(*restarts)
                }
                _ => None,
            })
            .collect();
        assert_eq!(each, 10);
        assert_eq!(
            since.len(),
            9,
            "600 s of restarts: one saying a minute after the first ten"
        );
        assert_eq!(
            10 + since.iter().sum::<u64>(),
            10 + 2000 * 9,
            "every restart said is counted once"
        );
    }

    #[test]
    fn restarts_a_minute_apart_or_more_are_each_said() {
        let (said, count) = said_of(std::iter::repeat_n(SINCE, 50));
        assert_eq!(said.len(), count as usize);
        assert!(said.iter().all(|said| *said == Said::Each { untold: 0 }));
    }

    #[test]
    fn restarts_counted_and_untold_are_said_with_the_next_after_a_quiet_minute() {
        let mut gaps: Vec<Duration> = std::iter::repeat_n(Duration::from_millis(30), 15).collect();
        gaps.push(SINCE * 2);
        let (said, _) = said_of(gaps);
        assert_eq!(said.len(), 11);
        assert_eq!(said.last(), Some(&Said::Each { untold: 5 }));
    }

    #[test]
    fn several_restarts_seen_at_once_are_said_once() {
        let mut restarts = Restarts::default();
        let now = Instant::now();
        assert_eq!(restarts.seen(now, 300), Said::Each { untold: 0 });
        assert_eq!(restarts.seen(now, 0), Said::Nothing);
    }
}
