//! The raise to the fifth rules, which many parts join: each part's
//! behaviour stands behind [`super::fifth`], what it does at the raise is a
//! line of [`AT_THE_RAISE`], and an order that decides an outcome stays a
//! line of [`WAITING`] until the rows carry it. No build offers the fifth
//! rules ([`crate::APPLIES`]) while [`WAITING`] has a line, so no cluster
//! reaches them before every part is in.

use crate::state::State;

/// The number of the fifth rules.
pub const RULES: u32 = 5;

/// A part's work at the change that raises the cluster to the fifth rules,
/// done on every node at that change, before the rules are raised.
pub struct Step {
    pub name: &'static str,
    pub owner: &'static str,
    pub run: fn(&mut State),
}

/// Every part's work at the raise, in the order it is done. A step reads
/// the rows in the order they stand at the raise ([`crate::state::Table::in_order`],
/// by rank, never a table's numbers) and writes through [`State::put`] and
/// [`State::delete`], so the raise is the same on every node.
pub const AT_THE_RAISE: &[Step] = &[];

/// An order that decides an outcome below the fifth rules, by where a row
/// stands, and that no carrier holds yet: the kind, what will carry it,
/// and the group that owns the kind.
pub struct Waiting {
    pub kind: &'static str,
    pub carrier: &'static str,
    pub owner: &'static str,
}

/// The orders still without a carrier. A line goes with the pull request
/// that gives its rows their carrier; the fifth rules are offered only once
/// none is left, and only once no list of the agreed state stands in the
/// rest (`proto::LISTS_IN_THE_REST`): a build whose `APPLIES` says 5 before
/// both are empty does not compile.
pub const WAITING: &[Waiting] = &[
    Waiting {
        kind: "members",
        carrier: "a kind beside it: the number of its joining, counted in the cluster and never given twice; breaks a tie in placement and orders the nodes list",
        owner: "stage 3, the raise's frame",
    },
    Waiting {
        kind: "machines",
        carrier: "a kind beside it: the number of its making, counted the same way; of the machines waiting for a place the one made first is placed first, and the machines list",
        owner: "machines",
    },
    Waiting {
        kind: "disks",
        carrier: "a kind beside it: the number it was taken in under, for the disks list",
        owner: "disks",
    },
    Waiting {
        kind: "networks",
        carrier: "a kind beside it: the number it was taken in under, for the networks list",
        owner: "networks, gateways, listeners, ports, ranges",
    },
    Waiting {
        kind: "points",
        carrier: "a kind beside it: the number it was taken in under, for the points list",
        owner: "points and taken",
    },
    Waiting {
        kind: "ports",
        carrier: "a kind beside it: the number it was taken in under, for the ports list",
        owner: "networks, gateways, listeners, ports, ranges",
    },
    Waiting {
        kind: "gateways",
        carrier: "a kind beside it: the number it was taken in under, for the gateways list",
        owner: "networks, gateways, listeners, ports, ranges",
    },
    Waiting {
        kind: "hosts",
        carrier: "a kind beside it: the number it was taken in under, for the hosts list",
        owner: "hosts, zones, certificates, stores, keys, credentials, regions",
    },
    Waiting {
        kind: "zones",
        carrier: "a kind beside it: the number it was taken in under, for the zones list",
        owner: "hosts, zones, certificates, stores, keys, credentials, regions",
    },
    Waiting {
        kind: "certificates",
        carrier: "a kind beside it: the number it was taken in under, for the certificates list",
        owner: "hosts, zones, certificates, stores, keys, credentials, regions",
    },
    Waiting {
        kind: "stores",
        carrier: "a kind beside it: the number it was taken in under, for the stores list",
        owner: "hosts, zones, certificates, stores, keys, credentials, regions",
    },
    Waiting {
        kind: "keys",
        carrier: "a kind beside it: the number it was taken in under, for the keys list; and one key a hash, refused at the change, for which key signs a caller in",
        owner: "hosts, zones, certificates, stores, keys, credentials, regions; only one, at the change",
    },
    Waiting {
        kind: "credentials",
        carrier: "a kind beside it: the number it was taken in under, for the registry credentials list",
        owner: "hosts, zones, certificates, stores, keys, credentials, regions",
    },
    Waiting {
        kind: "images",
        carrier: "the key, the digest: which image a fresh layer name goes to",
        owner: "images and making",
    },
    Waiting {
        kind: "sessions",
        carrier: "a person's name and email kept for the person, written at each sign-in, not read off the newest session",
        owner: "sessions",
    },
    Waiting {
        kind: "segments",
        carrier: "the pool's places as runs: which place listed twice counts",
        owner: "the pool's places",
    },
    Waiting {
        kind: "regions",
        carrier: "the key, the machine and the region's place in its report, written as a group",
        owner: "regions, with reports as what changed",
    },
    Waiting {
        kind: "ranges",
        carrier: "one holder of an address, refused at the change: which holder a gateway names",
        owner: "only one, at the change",
    },
];

const _: () = assert!(
    crate::APPLIES.to < RULES || WAITING.is_empty(),
    "a build offers the fifth rules while an order still has no carrier"
);

const _: () = assert!(
    crate::APPLIES.to < RULES || crate::proto::LISTS_IN_THE_REST.is_empty(),
    "a build offers the fifth rules while a list of the agreed state is not held as a table"
);

/// Whether the kind held under `field` still waits for its order's
/// carrier: it keeps the order its rows were put in across the raise until
/// its line of [`WAITING`] goes.
pub(crate) fn waits(field: &str) -> bool {
    WAITING.iter().any(|waiting| waiting.kind == field)
}

/// The raise of `state`'s rules to `to`, as its change does once it is
/// taken: when it crosses into the fifth rules, every step of
/// [`AT_THE_RAISE`] in order, then every table in the order of its keys,
/// then the rules.
pub(crate) fn raised_to(state: &mut State, to: u32) {
    if !super::fifth(state) && to >= RULES {
        for step in AT_THE_RAISE {
            (step.run)(state);
        }
        state.stand_by_key();
    }
    state.rules = to;
}

/// `state` raised to the fifth rules as the raise's change does, without
/// the change's check that every node can apply them: for the tests that
/// run at the fifth rules before any build offers them. Only the crate's
/// `rules-five` feature has it, which dev-dependencies alone turn on.
#[cfg(any(test, feature = "rules-five"))]
pub fn raised(state: &mut State) {
    raised_to(state, RULES.max(crate::rules_of(state)));
}

#[cfg(test)]
mod tests;
