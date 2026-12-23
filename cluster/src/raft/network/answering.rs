use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long a node may go without answering a call that was given up before
/// it is noticed: a call made slow by one busy moment is not.
pub(crate) const NOTICED: Duration = Duration::from_secs(1);

/// Why a node is shown as not following.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Silence {
    /// A call was given up after the time the leader allows it.
    Unanswered,
    /// The connection was given up: its pings went unanswered, or it could
    /// not be made.
    Unreachable,
}

impl std::fmt::Display for Silence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unanswered => "no answer within the time the leader allows a call",
            Self::Unreachable => "its connection was given up",
        })
    }
}

/// A node the leader cannot bring up to date: since when, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotFollowing {
    pub id: u64,
    pub at: String,
    pub since: Instant,
    pub why: Silence,
}

const FOLLOWING: u8 = 0;
const FAILING: u8 = 1;
const SILENT: u8 = 2;

enum Failing {
    Not,
    /// Calls fail, one after another, from `from` to `last`, and `answers`
    /// were heard by `from`.
    Since {
        answers: u64,
        from: Instant,
        last: Instant,
    },
    Silent(NotFollowing),
}

/// What the leader last heard from one node it sends changes to.
pub(crate) struct Node {
    id: u64,
    at: String,
    answers: AtomicU64,
    state: AtomicU8,
    failing: Mutex<Failing>,
}

impl Node {
    /// A call was answered: one count and one read when the node follows.
    pub(crate) fn answered(&self) {
        self.answers.fetch_add(1, Ordering::Relaxed);
        if self.state.load(Ordering::Relaxed) != FOLLOWING {
            self.follows();
        }
    }

    #[cold]
    fn follows(&self) {
        let mut failing = self.failing.lock().unwrap_or_else(PoisonError::into_inner);
        if let Failing::Silent(not) = &*failing {
            tracing::warn!(
                node = %self.at,
                behind_for = ?not.since.elapsed(),
                "a node the leader could not bring up to date answers again: it follows"
            );
        }
        *failing = Failing::Not;
        self.state.store(FOLLOWING, Ordering::Relaxed);
    }

    /// A call to the node was given up, as `why` says, after `waited`: the
    /// node is noticed once a call waited [`NOTICED`] or longer for nothing,
    /// or once calls have failed one after another for that long with no
    /// answer between them.
    #[cold]
    pub(crate) fn failed(&self, why: Silence, waited: Duration) {
        let answers = self.answers.load(Ordering::Relaxed);
        let mut failing = self.failing.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        let began = now.checked_sub(waited).unwrap_or(now);
        let from = match &mut *failing {
            Failing::Silent(_) => return,
            Failing::Since {
                answers: heard,
                from,
                last,
            } if *heard == answers && now.duration_since(*last) < NOTICED => {
                *last = now;
                (*from).min(began)
            }
            Failing::Not | Failing::Since { .. } => began,
        };
        if now.duration_since(from) < NOTICED {
            *failing = Failing::Since {
                answers,
                from,
                last: now,
            };
            self.state.store(FAILING, Ordering::Relaxed);
            return;
        }
        tracing::warn!(
            node = %self.at,
            since = ?now.duration_since(from),
            %why,
            "the leader cannot bring a node up to date: it is shown as not following, and the leader keeps trying"
        );
        *failing = Failing::Silent(NotFollowing {
            id: self.id,
            at: self.at.clone(),
            since: from,
            why,
        });
        self.state.store(SILENT, Ordering::Relaxed);
    }

    fn not_following(&self) -> Option<NotFollowing> {
        if self.state.load(Ordering::Relaxed) != SILENT {
            return None;
        }
        match &*self.failing.lock().unwrap_or_else(PoisonError::into_inner) {
            Failing::Silent(not) => Some(not.clone()),
            Failing::Not | Failing::Since { .. } => None,
        }
    }
}

/// Every node this node has sent changes to, by its id in the cluster.
#[derive(Default)]
pub(crate) struct Answering {
    nodes: Mutex<HashMap<u64, Arc<Node>>>,
}

impl Answering {
    /// The node `id` at `at`, the same one for every client made for it.
    pub(crate) fn node(&self, id: u64, at: &str) -> Arc<Node> {
        let mut nodes = self.nodes.lock().unwrap_or_else(PoisonError::into_inner);
        let node = nodes.entry(id).or_insert_with(|| {
            Arc::new(Node {
                id,
                at: at.to_owned(),
                answers: AtomicU64::new(0),
                state: AtomicU8::new(FOLLOWING),
                failing: Mutex::new(Failing::Not),
            })
        });
        if node.at != at {
            *node = Arc::new(Node {
                id,
                at: at.to_owned(),
                answers: AtomicU64::new(0),
                state: AtomicU8::new(FOLLOWING),
                failing: Mutex::new(Failing::Not),
            });
        }
        Arc::clone(node)
    }

    /// Forgets every node but those of `members`, by their ids: one taken
    /// out of the cluster is never said to follow or not again.
    pub(crate) fn keep_only(&self, members: &std::collections::BTreeSet<u64>) {
        self.nodes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|id, _| members.contains(id));
    }

    /// The nodes shown as not following now.
    pub(crate) fn not_following(&self) -> Vec<NotFollowing> {
        let nodes: Vec<Arc<Node>> = self
            .nodes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        nodes
            .iter()
            .filter_map(|node| node.not_following())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_is_shown_as_not_following_once_its_calls_fail_with_no_answer_for_a_second() {
        let answering = Answering::default();
        let node = answering.node(7, "10.0.0.7");
        node.answered();
        node.failed(Silence::Unanswered, Duration::ZERO);
        assert!(
            answering.not_following().is_empty(),
            "one failure is not yet noticed"
        );
        if let Failing::Since { from, .. } =
            &mut *node.failing.lock().unwrap_or_else(PoisonError::into_inner)
        {
            *from -= NOTICED;
        }
        node.failed(Silence::Unreachable, Duration::ZERO);
        let shown = answering.not_following();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].at, "10.0.0.7");
        assert_eq!(shown[0].why, Silence::Unreachable);
        node.answered();
        assert!(answering.not_following().is_empty(), "an answer ends it");
    }

    #[test]
    fn an_answer_between_failures_starts_the_count_again() {
        let answering = Answering::default();
        let node = answering.node(7, "10.0.0.7");
        node.failed(Silence::Unanswered, Duration::ZERO);
        if let Failing::Since { from, .. } =
            &mut *node.failing.lock().unwrap_or_else(PoisonError::into_inner)
        {
            *from -= NOTICED;
        }
        node.answered();
        node.failed(Silence::Unanswered, Duration::ZERO);
        node.failed(Silence::Unanswered, Duration::ZERO);
        assert!(answering.not_following().is_empty());
    }

    #[test]
    fn calls_that_failed_long_apart_are_no_silence() {
        let answering = Answering::default();
        let node = answering.node(7, "10.0.0.7");
        node.failed(Silence::Unreachable, Duration::ZERO);
        if let Failing::Since { from, last, .. } =
            &mut *node.failing.lock().unwrap_or_else(PoisonError::into_inner)
        {
            *from -= NOTICED * 10;
            *last -= NOTICED * 10;
        }
        node.failed(Silence::Unreachable, Duration::ZERO);
        assert!(
            answering.not_following().is_empty(),
            "a failure long after the one before starts the count again"
        );
    }

    #[test]
    fn one_call_that_waited_a_second_for_nothing_is_noticed_at_once() {
        let answering = Answering::default();
        let node = answering.node(7, "10.0.0.7");
        node.answered();
        node.failed(Silence::Unreachable, NOTICED * 7);
        let shown = answering.not_following();
        assert_eq!(shown.len(), 1);
        assert!(shown[0].since.elapsed() >= NOTICED * 7);
        node.answered();
        assert!(answering.not_following().is_empty());
    }

    #[test]
    fn a_node_taken_out_of_the_cluster_is_forgotten() {
        let answering = Answering::default();
        let gone = answering.node(7, "10.0.0.7");
        gone.failed(Silence::Unreachable, NOTICED * 2);
        answering.node(8, "10.0.0.8");
        assert_eq!(answering.not_following().len(), 1);
        answering.keep_only(&std::collections::BTreeSet::from([8]));
        assert!(answering.not_following().is_empty());
        assert_eq!(
            answering
                .nodes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .len(),
            1
        );
    }
}
