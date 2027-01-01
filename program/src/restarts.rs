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
    /// None seen yet.
    pub const fn new() -> Self {
        Self {
            each: 0,
            untold: 0,
            last: None,
            told: None,
        }
    }

    /// The restarts counted and not yet said, taken: said with the line of
    /// the machine's end, so that none goes unsaid.
    pub fn untold(&mut self) -> u64 {
        std::mem::take(&mut self.untold)
    }

    /// Whether none was seen for a [`SINCE`] before `now`: the next is said
    /// as the first, so what is kept of these may go once `untold` is said.
    pub fn quiet(&self, now: Instant) -> bool {
        self.last
            .is_none_or(|last| now.saturating_duration_since(last) >= SINCE)
    }

    /// `count` restarts seen at `now` (more than one where several came
    /// between two looks): what is said of them.
    pub fn seen(&mut self, now: Instant, count: u64) -> Said {
        if count == 0 {
            return Said::Nothing;
        }
        let quiet = self.quiet(now);
        self.last = Some(now);
        if quiet {
            self.each = 0;
        }
        if self.each < EACH {
            self.each += 1;
            self.told = Some(now);
            // Several seen at once are said as one; the rest are counted.
            let untold = std::mem::take(&mut self.untold);
            self.untold = count - 1;
            return Said::Each { untold };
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

/// Says a line a machine can cause at will as the rule for restarts says it:
/// each of the first [`EACH`] after a minute without it, and beyond them only
/// how many more there were (`repeated`, over `over_s` seconds), at most once
/// a [`SINCE`]. The count is kept per place it is written from: in a vmm,
/// which holds one machine, per machine and per line. The same arguments as
/// `tracing`'s, its level first: `sparingly!(warn, device = %name, "…")`.
#[macro_export]
macro_rules! sparingly {
    ($level:ident, $($arg:tt)+) => {{
        static SAID: ::std::sync::Mutex<$crate::restarts::Restarts> =
            ::std::sync::Mutex::new($crate::restarts::Restarts::new());
        let said = SAID
            .lock()
            .unwrap_or_else(::std::sync::PoisonError::into_inner)
            .seen(::std::time::Instant::now(), 1);
        match said {
            $crate::restarts::Said::Each { untold: 0 } => ::tracing::$level!($($arg)+),
            $crate::restarts::Said::Each { untold } => ::tracing::$level!(untold, $($arg)+),
            $crate::restarts::Said::Since { restarts, over } => {
                ::tracing::$level!(repeated = restarts, over_s = over.as_secs(), $($arg)+)
            }
            $crate::restarts::Said::Nothing => {}
        }
    }};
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
    fn several_restarts_seen_at_once_are_said_once_and_the_rest_counted() {
        let mut restarts = Restarts::default();
        let now = Instant::now();
        assert_eq!(restarts.seen(now, 300), Said::Each { untold: 0 });
        assert_eq!(restarts.seen(now, 0), Said::Nothing);
        assert_eq!(
            restarts.untold(),
            299,
            "the rest are counted, for the end's line"
        );
        assert_eq!(restarts.untold(), 0, "and taken");
    }

    /// 500 restarts and then the machine's end: the 490 not said one by one
    /// are there for the end's line, whether a minute passed or not.
    #[test]
    fn restarts_not_said_one_by_one_are_left_for_the_end() {
        let mut restarts = Restarts::default();
        let mut now = Instant::now();
        for _ in 0..500 {
            now += Duration::from_millis(30);
            restarts.seen(now, 1);
        }
        assert_eq!(restarts.untold(), 490);
    }
}
