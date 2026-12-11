//! What the writes to a state's tables touched since it was last asked, kind
//! by kind: what a store that keeps each row at its place has to write to
//! follow a change, and nothing more.

use std::collections::BTreeMap;

use super::hosts_secrets_regions::{
    Certificates, Credentials, Hosts, Keys, Regions, Stores, Zones,
};
use super::kinds::{Accounts, Held};
use super::table::Kind;

/// A row with the number of its place in blob order. Rows are written in
/// the order of these numbers, so a row put again keeps its number and a row
/// taken out and put back gets a new, last one.
#[derive(Debug, Clone, PartialEq)]
pub struct Placed<R> {
    pub at: u64,
    pub row: R,
}

/// One key's row, at its place, before the first write since the last take
/// and after the last one: `None` where there was none.
#[derive(Debug, Clone, PartialEq)]
pub struct Wrote<R> {
    pub before: Option<Placed<R>>,
    pub after: Option<Placed<R>>,
}

/// Each key written whose row or place is not what it was.
pub type Written<K> = BTreeMap<<K as Kind>::Key, Wrote<<K as Kind>::Row>>;

/// What a kind's rows came to since the last take.
pub enum Rows<K: Kind> {
    /// The kind was taken in whole (a state loaded, a snapshot installed):
    /// every row counts as touched.
    Whole,
    /// Each key written whose row or place is not what it was.
    Changed(Written<K>),
}

impl<K: Kind> Clone for Rows<K> {
    fn clone(&self) -> Self {
        match self {
            Self::Whole => Self::Whole,
            Self::Changed(changed) => Self::Changed(changed.clone()),
        }
    }
}

impl<K: Kind> PartialEq for Rows<K> {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Whole, Self::Whole) => true,
            (Self::Changed(one), Self::Changed(other)) => one == other,
            _ => false,
        }
    }
}

impl<K: Kind> std::fmt::Debug for Rows<K> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Whole => f.write_str("Whole"),
            Self::Changed(changed) => f.debug_map().entries(changed.iter()).finish(),
        }
    }
}

/// What every kind's rows came to since the last take: for a store that
/// keeps each row at its place, so that it writes a change's rows and no
/// other. A copy of the rows before, with each key's `before` taken out and
/// its `after` put in at its place, is the rows after, row for row and place
/// for place. [`crate::apply::apply_noting`] takes it as every change ends,
/// so it holds one change; it never holds more keys than there were rows
/// before and after, as a key whose row and place came back to what they
/// were is dropped.
#[derive(Default)]
pub struct Touched {
    hosts: Option<Rows<Hosts>>,
    zones: Option<Rows<Zones>>,
    certificates: Option<Rows<Certificates>>,
    stores: Option<Rows<Stores>>,
    keys: Option<Rows<Keys>>,
    accounts: Option<Rows<Accounts>>,
    regions: Option<Rows<Regions>>,
    credentials: Option<Rows<Credentials>>,
}

impl Touched {
    /// What `K`'s rows came to; `None` when none was touched.
    pub fn of<K: Held>(&self) -> Option<&Rows<K>> {
        K::touched(self).as_ref()
    }

    /// The kinds touched, by field, in order.
    pub fn kinds(&self) -> impl Iterator<Item = &'static str> + '_ {
        [
            self.hosts.is_some().then_some(Hosts::FIELD),
            self.zones.is_some().then_some(Zones::FIELD),
            self.certificates.is_some().then_some(Certificates::FIELD),
            self.stores.is_some().then_some(Stores::FIELD),
            self.keys.is_some().then_some(Keys::FIELD),
            self.accounts.is_some().then_some(Accounts::FIELD),
            self.regions.is_some().then_some(Regions::FIELD),
            self.credentials.is_some().then_some(Credentials::FIELD),
        ]
        .into_iter()
        .flatten()
    }

    pub fn is_empty(&self) -> bool {
        self.kinds().next().is_none()
    }

    pub(super) fn whole<K: Held>(&mut self) {
        *K::touched_mut(self) = Some(Rows::Whole);
    }

    pub(super) fn wrote<K: Held>(
        &mut self,
        key: K::Key,
        before: Option<Placed<K::Row>>,
        after: Option<Placed<K::Row>>,
    ) {
        let rows = K::touched_mut(self);
        let Rows::Changed(changed) = rows.get_or_insert_with(|| Rows::Changed(BTreeMap::new()))
        else {
            return;
        };
        let wrote = changed
            .entry(key.clone())
            .and_modify(|wrote| wrote.after = after.clone())
            .or_insert(Wrote { before, after });
        if wrote.before == wrote.after {
            changed.remove(&key);
        }
        if changed.is_empty() {
            *rows = None;
        }
    }

    pub(super) fn accounts(&self) -> &Option<Rows<Accounts>> {
        &self.accounts
    }

    pub(super) fn accounts_mut(&mut self) -> &mut Option<Rows<Accounts>> {
        &mut self.accounts
    }

    pub(super) fn hosts(&self) -> &Option<Rows<Hosts>> {
        &self.hosts
    }

    pub(super) fn hosts_mut(&mut self) -> &mut Option<Rows<Hosts>> {
        &mut self.hosts
    }

    pub(super) fn zones(&self) -> &Option<Rows<Zones>> {
        &self.zones
    }

    pub(super) fn zones_mut(&mut self) -> &mut Option<Rows<Zones>> {
        &mut self.zones
    }

    pub(super) fn certificates(&self) -> &Option<Rows<Certificates>> {
        &self.certificates
    }

    pub(super) fn certificates_mut(&mut self) -> &mut Option<Rows<Certificates>> {
        &mut self.certificates
    }

    pub(super) fn stores(&self) -> &Option<Rows<Stores>> {
        &self.stores
    }

    pub(super) fn stores_mut(&mut self) -> &mut Option<Rows<Stores>> {
        &mut self.stores
    }

    pub(super) fn keys(&self) -> &Option<Rows<Keys>> {
        &self.keys
    }

    pub(super) fn keys_mut(&mut self) -> &mut Option<Rows<Keys>> {
        &mut self.keys
    }

    pub(super) fn regions(&self) -> &Option<Rows<Regions>> {
        &self.regions
    }

    pub(super) fn regions_mut(&mut self) -> &mut Option<Rows<Regions>> {
        &mut self.regions
    }

    pub(super) fn credentials(&self) -> &Option<Rows<Credentials>> {
        &self.credentials
    }

    pub(super) fn credentials_mut(&mut self) -> &mut Option<Rows<Credentials>> {
        &mut self.credentials
    }
}

impl std::fmt::Debug for Touched {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.kinds()).finish()
    }
}
