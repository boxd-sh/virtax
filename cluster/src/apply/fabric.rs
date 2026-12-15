//! The seventh rules: networks connected to a fabric, a worker's endpoint,
//! and addresses that are one net's within a scope.

use super::{Applied, Refusal, malformed, model, noted, proto};
use crate::state::State;

/// Where an address is one net's: the cluster's own addresses, or those of
/// one routed network of a fabric, told by its number there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    Cluster,
    Evpn(u32),
}

impl Scope {
    /// The scope as a net carries it: none for the cluster's own.
    pub fn carried(self) -> Option<u32> {
        match self {
            Self::Cluster => None,
            Self::Evpn(vni) => Some(vni),
        }
    }

    pub fn of_carried(carried: Option<u32>) -> Self {
        carried.map_or(Self::Cluster, Self::Evpn)
    }
}

/// The routed network `network` is connected to, by its number; none for a
/// network of the cluster's own, which every network is below the seventh
/// rules.
pub fn evpn_of(state: &State, network: &proto::KeptNetwork) -> Option<u32> {
    if !crate::rules::seventh(state) {
        return None;
    }
    match network.extern_.as_ref()?.kind.as_ref()? {
        model::extern_::Kind::Evpn(evpn) => Some(evpn.vni),
    }
}

/// The scope the nets of `network` have their addresses in.
pub fn scope_of(state: &State, network: &proto::KeptNetwork) -> Scope {
    Scope::of_carried(evpn_of(state, network))
}

/// The scope `network`'s own row puts it in, whatever the rules: the
/// network's extern is set only from the seventh rules.
pub fn scope_of_row(network: &proto::KeptNetwork) -> Scope {
    match network
        .extern_
        .as_ref()
        .and_then(|extern_| extern_.kind.as_ref())
    {
        Some(model::extern_::Kind::Evpn(evpn)) => Scope::Evpn(evpn.vni),
        None => Scope::Cluster,
    }
}

const LARGEST_VNI: u32 = 16_777_215;

/// A route target as written, two whole numbers with a colon between:
/// either one up to 65535 and then one up to 4294967295, or the other way
/// round.
pub fn is_target(target: &str) -> bool {
    let whole = |part: &str| -> Option<u64> {
        (!part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
            .then(|| part.parse().ok())
            .flatten()
    };
    let Some((before, after)) = target.split_once(':') else {
        return false;
    };
    let (Some(before), Some(after)) = (whole(before), whole(after)) else {
        return false;
    };
    let short = u64::from(u16::MAX);
    let long = u64::from(u32::MAX);
    (before <= short && after <= long) || (before <= long && after <= short)
}

pub fn targets(given: &[String], missing: model::no_targets::Missing) -> Result<(), Refusal> {
    if given.is_empty() {
        return Err(model::NoTargets {
            missing: missing as i32,
        }
        .into());
    }
    if given.len() > TARGETS {
        return Err(model::OverLimit {
            what: model::over_limit::What::Targets as i32,
        }
        .into());
    }
    match given.iter().find(|target| !is_target(target)) {
        Some(target) => Err(model::NotATarget {
            target: target.clone(),
        }
        .into()),
        None => Ok(()),
    }
}

const TARGETS: usize = 16;

/// What a caller says of a routed network, judged for its form alone.
pub fn evpn_form(evpn: &model::Evpn) -> Result<(), Refusal> {
    if !(1..=LARGEST_VNI).contains(&evpn.vni) {
        return Err(model::NotAVni {
            vni: u64::from(evpn.vni),
        }
        .into());
    }
    targets(&evpn.import, model::no_targets::Missing::Import)?;
    targets(&evpn.export, model::no_targets::Missing::Export)
}

/// The routed network a network is to be connected to, from the change
/// that makes it, judged for its form: none when the change connects it to
/// nothing.
pub fn connecting(extern_: Option<&model::Extern>) -> Result<Option<&model::Evpn>, Refusal> {
    let Some(extern_) = extern_ else {
        return Ok(None);
    };
    match extern_.kind.as_ref() {
        Some(model::extern_::Kind::Evpn(evpn)) => {
            evpn_form(evpn)?;
            Ok(Some(evpn))
        }
        None => Err(malformed("what the network is connected to")),
    }
}

/// The targets a connected network takes from now on, `change` laid over
/// what it has: each list given replaces the one it had.
pub fn reconnected(
    network: &proto::KeptNetwork,
    change: &model::ExternChange,
) -> Result<model::Extern, Refusal> {
    let Some(model::extern_::Kind::Evpn(had)) = network
        .extern_
        .as_ref()
        .and_then(|extern_| extern_.kind.as_ref())
    else {
        return Err(model::NotConnected {
            network: network.id.clone(),
        }
        .into());
    };
    let Some(model::extern_change::Kind::Evpn(change)) = change.kind.as_ref() else {
        return Err(malformed("what the network's targets change to"));
    };
    let mut evpn = had.clone();
    if let Some(import) = &change.import {
        targets(&import.targets, model::no_targets::Missing::Import)?;
        evpn.import.clone_from(&import.targets);
    }
    if let Some(export) = &change.export {
        targets(&export.targets, model::no_targets::Missing::Export)?;
        evpn.export.clone_from(&export.targets);
    }
    Ok(model::Extern {
        kind: Some(model::extern_::Kind::Evpn(evpn)),
    })
}

/// Whether a member's endpoint in a fabric has a session up, as the state
/// has it.
pub fn session_up(member: &proto::Member) -> bool {
    member
        .endpoint
        .as_ref()
        .is_some_and(|endpoint| endpoint.links.iter().any(|link| link.up))
}

/// The endpoint a worker said it has, or that it has none: from the seventh
/// rules. A node that is not a worker of the cluster is refused.
pub fn endpoint_said(state: &mut State, said: proto::EndpointSaid) -> Applied {
    let member = super::worker_at(state, &said.node)?;
    if member.endpoint != said.endpoint {
        super::in_place(state, &said.node, |member| member.endpoint = said.endpoint);
    }
    noted()
}
