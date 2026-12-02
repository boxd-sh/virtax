use std::cell::Cell;
use std::collections::VecDeque;

/// How soon a pool command is needed. What a machine waits on, such as a save
/// of its memory, a point's state or a bring, is `Waited`; work nobody waits
/// on, such as pushing a disk's log or cleaning it, is `Background`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Waited,
    Background,
}

thread_local! {
    static CLASS: Cell<Class> = const { Cell::new(Class::Waited) };
}

/// The class of the commands this thread gives the pool now.
pub fn class() -> Class {
    CLASS.with(Cell::get)
}

struct Restore(Class);

impl Drop for Restore {
    fn drop(&mut self) {
        CLASS.with(|class| class.set(self.0));
    }
}

/// Runs `work` with every command it gives the pool counted as background.
pub fn in_background<T>(work: impl FnOnce() -> T) -> T {
    let _restore = Restore(CLASS.with(|class| class.replace(Class::Background)));
    work()
}

/// While commands of both classes wait, every this many taken is a
/// background one, so that background work goes on at an eighth of the pace
/// at least, however much a machine waits on.
pub const BACKGROUND_EVERY: u32 = 8;

/// Commands waiting for the pool: waited ones first, each class in the order
/// it was given.
pub struct Queues<T> {
    waited: VecDeque<T>,
    background: VecDeque<T>,
    streak: u32,
}

impl<T> Default for Queues<T> {
    fn default() -> Self {
        Self {
            waited: VecDeque::new(),
            background: VecDeque::new(),
            streak: 0,
        }
    }
}

impl<T> Queues<T> {
    fn of(&mut self, class: Class) -> &mut VecDeque<T> {
        match class {
            Class::Waited => &mut self.waited,
            Class::Background => &mut self.background,
        }
    }

    pub fn push_back(&mut self, class: Class, item: T) {
        self.of(class).push_back(item);
    }

    /// Puts back what was taken and could not be given yet, where it was.
    pub fn push_front(&mut self, class: Class, item: T) {
        if class == Class::Background {
            self.streak = BACKGROUND_EVERY;
        }
        self.of(class).push_front(item);
    }

    pub fn pop(&mut self) -> Option<(Class, T)> {
        let background_due = self.streak >= BACKGROUND_EVERY;
        if !self.background.is_empty() && (self.waited.is_empty() || background_due) {
            self.streak = 0;
            return self
                .background
                .pop_front()
                .map(|item| (Class::Background, item));
        }
        let item = self.waited.pop_front()?;
        if !self.background.is_empty() {
            self.streak += 1;
        }
        Some((Class::Waited, item))
    }

    pub fn waits(&self, class: Class) -> bool {
        match class {
            Class::Waited => !self.waited.is_empty(),
            Class::Background => !self.background.is_empty(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.waited.is_empty() && self.background.is_empty()
    }

    pub fn len(&self) -> usize {
        self.waited.len() + self.background.len()
    }

    pub fn take_all(&mut self) -> Vec<T> {
        self.waited
            .drain(..)
            .chain(self.background.drain(..))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waited_commands_go_first_and_background_ones_get_every_eighth_turn() {
        let mut queues = Queues::default();
        for index in 0..20 {
            queues.push_back(Class::Background, ("background", index));
        }
        for index in 0..20 {
            queues.push_back(Class::Waited, ("waited", index));
        }
        let taken: Vec<(Class, (&str, i32))> = std::iter::from_fn(|| queues.pop()).collect();
        let first: Vec<&str> = taken.iter().take(9).map(|(_, (what, _))| *what).collect();
        assert_eq!(
            first,
            [
                "waited",
                "waited",
                "waited",
                "waited",
                "waited",
                "waited",
                "waited",
                "waited",
                "background"
            ]
        );
        let waited: Vec<i32> = taken
            .iter()
            .filter(|(class, _)| *class == Class::Waited)
            .map(|(_, (_, index))| *index)
            .collect();
        assert_eq!(
            waited,
            (0..20).collect::<Vec<_>>(),
            "each class keeps its order"
        );
        assert_eq!(taken.len(), 40);
    }

    #[test]
    fn a_thread_counts_as_background_only_inside_its_work() {
        assert_eq!(class(), Class::Waited);
        in_background(|| {
            assert_eq!(class(), Class::Background);
        });
        assert_eq!(class(), Class::Waited);
    }

    #[test]
    fn a_background_command_put_back_is_taken_next() {
        let mut queues = Queues::default();
        queues.push_back(Class::Waited, 1);
        queues.push_front(Class::Background, 2);
        assert_eq!(queues.pop(), Some((Class::Background, 2)));
        assert_eq!(queues.pop(), Some((Class::Waited, 1)));
        assert!(queues.is_empty());
    }
}
