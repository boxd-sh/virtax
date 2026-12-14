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
pub const AT_THE_RAISE: &[Step] = &[
    Step {
        name: "the pool's places listed anew in the order of their keys, each place once as its first listing has it and a free place left out, as the store keeps them by runs",
        owner: "the pool's places",
        run: crate::state::State::list_places_by_key,
    },
    Step {
        name: "every zone's records in the order of their keys, which from then on decides the order of one name's records in an answer",
        owner: "hosts, zones, certificates, stores, keys, credentials, regions",
        run: crate::apply::public::zones_in_key_order,
    },
    Step {
        name: "every host settled, so that from the raise a change settles only the hosts it moved",
        owner: "hosts, zones, certificates, stores, keys, credentials, regions",
        run: crate::apply::public::settle_all_hosts,
    },
    Step {
        name: "the members numbered in the order they joined in",
        owner: "stage 3, the raise's frame",
        run: crate::state::taken::numbered::<crate::state::Members>,
    },
    Step {
        name: "every address held by one node only, the first that held it, which from then on is refused to any other",
        owner: "networks, gateways, listeners, ports, ranges",
        run: crate::apply::addresses_held_once,
    },
    Step {
        name: "the machines numbered in the order they were made in",
        owner: "machines",
        run: crate::state::taken::numbered::<crate::state::Machines>,
    },
    Step {
        name: "the networks numbered in the order they stand in",
        owner: "networks, gateways, listeners, ports, ranges",
        run: crate::state::taken::numbered::<crate::state::Networks>,
    },
    Step {
        name: "the public ports numbered in the order they stand in",
        owner: "networks, gateways, listeners, ports, ranges",
        run: crate::state::taken::numbered::<crate::state::Ports>,
    },
    Step {
        name: "the gateways numbered in the order they stand in",
        owner: "networks, gateways, listeners, ports, ranges",
        run: crate::state::taken::numbered::<crate::state::Gateways>,
    },
    Step {
        name: "the hosts numbered in the order they stand in",
        owner: "hosts, zones, certificates, stores, keys, credentials, regions",
        run: crate::state::taken::numbered::<crate::state::Hosts>,
    },
    Step {
        name: "the zones numbered in the order they stand in",
        owner: "hosts, zones, certificates, stores, keys, credentials, regions",
        run: crate::state::taken::numbered::<crate::state::Zones>,
    },
    Step {
        name: "the certificates numbered in the order they stand in",
        owner: "hosts, zones, certificates, stores, keys, credentials, regions",
        run: crate::state::taken::numbered::<crate::state::Certificates>,
    },
    Step {
        name: "the stores numbered in the order they stand in",
        owner: "hosts, zones, certificates, stores, keys, credentials, regions",
        run: crate::state::taken::numbered::<crate::state::Stores>,
    },
    Step {
        name: "the keys numbered in the order they stand in",
        owner: "hosts, zones, certificates, stores, keys, credentials, regions",
        run: crate::state::taken::numbered::<crate::state::Keys>,
    },
    Step {
        name: "the credentials numbered in the order they stand in",
        owner: "hosts, zones, certificates, stores, keys, credentials, regions",
        run: crate::state::taken::numbered::<crate::state::Credentials>,
    },
    Step {
        name: "the points numbered in the order they were captured in",
        owner: "points and taken",
        run: crate::state::taken::numbered::<crate::state::Points>,
    },
    Step {
        name: "each person kept as their newest session names them",
        owner: "sessions",
        run: crate::state::people_of_sessions,
    },
    Step {
        name: "the disks numbered in the order they were made in",
        owner: "disks",
        run: crate::state::taken::numbered::<crate::state::Disks>,
    },
];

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
pub const WAITING: &[Waiting] = &[];

const _: () = assert!(
    WAITING.is_empty(),
    "a build offers the fifth rules while an order still has no carrier"
);

const _: () = assert!(
    crate::proto::LISTS_IN_THE_REST.is_empty(),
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
    state.set_rules(to);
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
