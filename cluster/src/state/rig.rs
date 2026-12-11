//! The keeper as the power-cut rig (cluster/examples/powercut) drives it,
//! behind the feature `keeper-rig`, which nothing but that example turns
//! on: no program reaches the keeper through it.

use std::io;
use std::path::Path;

use super::keeper;
pub use super::keeper::KeptAt;
use super::{State, Touched};

/// A store the state is kept in row by row.
pub struct Keeper(keeper::Keeper);

impl Keeper {
    /// Opens the store at `at`, made whole beside its place first when there
    /// is none.
    pub fn open(at: &Path) -> io::Result<Self> {
        keeper::Keeper::open(at).map(Self)
    }

    /// Keeps `state` at `at`, writing the rows `touched` names, synced
    /// before it returns.
    pub fn keep(&mut self, at: &KeptAt, touched: &Touched, state: &State) -> io::Result<()> {
        self.0.keep(at, touched, state).map(drop)
    }

    /// Makes the next keeps return before their write is synced: the seeded
    /// fault the rig's run must find.
    pub fn unsynced(&mut self) {
        self.0.unsynced();
    }

    /// The state the store holds and its position, read as a node reads it:
    /// refused below rules 5.
    pub fn read(&self) -> Result<Option<(KeptAt, State)>, String> {
        self.0.read().map_err(|unreadable| unreadable.to_string())
    }

    /// The state the store holds at any rules, each kind's rows in the order
    /// of their keys: equal to the state kept when each kind's rows are
    /// compared as a set.
    pub fn read_in_key_order(&self) -> Result<Option<(KeptAt, State)>, String> {
        self.0
            .read_in_key_order()
            .map_err(|unreadable| unreadable.to_string())
    }
}
