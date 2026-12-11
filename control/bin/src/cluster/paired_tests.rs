use std::collections::BTreeMap;

use super::*;
use virtax_cluster::proto::{
    CalledOff, Certificate, Gateway, Host, KeptCertificate, KeptGateway, Member, Placed,
    PublicPort, Zone,
};
use virtax_cluster::state::{Members, State};

/// The members of `state` in blob order, as the list was.
fn members_of(state: &State) -> Vec<Member> {
    state.table::<Members>().in_order().cloned().collect()
}

/// `state` with its members replaced by `members`, in their order.
fn set_members(state: &mut State, members: Vec<Member>) {
    for member in members_of(state) {
        state.delete::<Members>(&String::from(member_name(&member)));
    }
    for member in members {
        let Ok(_) = state.put::<Members>(member);
    }
}

// The pairing as it was at d6666079, by ordered maps of every thing: the
// reference the side-by-side walk is compared against.

fn by_id_at_d6666079<T>(things: &[T], id: impl Fn(&T) -> &str) -> BTreeMap<&str, &T> {
    things.iter().map(|thing| (id(thing), thing)).collect()
}

fn changes_at_d6666079<T: PartialEq>(
    events: &mut Vec<event::What>,
    of: virtax_control_api::cluster::changed::Of,
    before: &[T],
    after: &[T],
    id: impl Fn(&T) -> &str,
) {
    use virtax_control_api::cluster::Changed;
    let (old, new) = (
        by_id_at_d6666079(before, &id),
        by_id_at_d6666079(after, &id),
    );
    for (id, thing) in &new {
        if old.get(id).is_none_or(|was| was != thing) {
            events.push(event::What::Changed(Changed {
                of: of as i32,
                id: id.to_string(),
                gone: false,
            }));
        }
    }
    for id in old.keys().filter(|id| !new.contains_key(*id)) {
        events.push(event::What::Changed(Changed {
            of: of as i32,
            id: id.to_string(),
            gone: true,
        }));
    }
}

fn differences_at_d6666079(before: &State, after: &State) -> Vec<event::What> {
    use event::What;
    use virtax_control_api::cluster::{
        Changed, DiskCreated, DiskReady, DiskRemoved, MachineCalledOff, MachineCreated,
        MachineMoved, MachinePhase, MachineRemoved, NetworkCreated, NetworkRemoved, NodeHealth,
        NodeJoined, NodeLeft, NodeMembership, NodePlacement, PointCaptured, PointFailed,
        PointReady, PointRemoved, changed, machine_called_off, node_health, node_membership,
        node_placement,
    };
    let mut events = Vec::new();

    let (old, new) = (
        by_id_at_d6666079(&before.machines, |m| &m.id),
        by_id_at_d6666079(&after.machines, |m| &m.id),
    );
    for (id, machine) in &new {
        match old.get(id) {
            None => events.push(What::MachineCreated(MachineCreated {
                machine: id.to_string(),
            })),
            Some(was) => {
                if was.phase != machine.phase {
                    events.push(What::MachinePhase(MachinePhase {
                        machine: id.to_string(),
                        from: was.phase,
                        to: machine.phase,
                    }));
                }
                if let (Some(from), Some(to)) = (&was.on, &machine.on)
                    && from != to
                {
                    events.push(What::MachineMoved(MachineMoved {
                        machine: id.to_string(),
                        from: from.clone(),
                        to: to.clone(),
                    }));
                }
                if was.phase == machine.phase && was != machine {
                    events.push(What::Changed(Changed {
                        of: changed::Of::Machine as i32,
                        id: id.to_string(),
                        gone: false,
                    }));
                }
            }
        }
    }
    for id in old.keys().filter(|id| !new.contains_key(*id)) {
        events.push(What::MachineRemoved(MachineRemoved {
            machine: id.to_string(),
        }));
    }
    for (machine, off) in &after.called_off {
        let told = before
            .called_off
            .get(machine)
            .is_some_and(|was| was.times == off.times);
        if !told {
            let doing = match off.doing() {
                virtax_cluster::proto::Doing::Move => machine_called_off::Doing::Move,
                virtax_cluster::proto::Doing::Hibernation => machine_called_off::Doing::Hibernation,
                virtax_cluster::proto::Doing::Start => machine_called_off::Doing::Start,
            };
            events.push(What::MachineCalledOff(MachineCalledOff {
                machine: machine.clone(),
                doing: doing.into(),
                why: off.why.clone(),
            }));
        }
    }

    let (old, new) = (
        by_id_at_d6666079(&before.disks, |d| &d.id),
        by_id_at_d6666079(&after.disks, |d| &d.id),
    );
    for (id, disk) in &new {
        match old.get(id) {
            None => events.push(What::DiskCreated(DiskCreated {
                disk: id.to_string(),
            })),
            Some(was) if !was.ready && disk.ready => events.push(What::DiskReady(DiskReady {
                disk: id.to_string(),
            })),
            Some(was) if was != disk => events.push(What::Changed(Changed {
                of: changed::Of::Disk as i32,
                id: id.to_string(),
                gone: false,
            })),
            Some(_) => {}
        }
    }
    for id in old.keys().filter(|id| !new.contains_key(*id)) {
        events.push(What::DiskRemoved(DiskRemoved {
            disk: id.to_string(),
        }));
    }

    let (old, new) = (
        by_id_at_d6666079(&before.points, |p| &p.id),
        by_id_at_d6666079(&after.points, |p| &p.id),
    );
    for (id, point) in &new {
        match old.get(id) {
            None => events.push(What::PointCaptured(PointCaptured {
                point: id.to_string(),
                of: point.of.clone(),
            })),
            Some(was) if !was.ready && point.ready => events.push(What::PointReady(PointReady {
                point: id.to_string(),
                of: point.of.clone(),
            })),
            Some(was) if was.failed.is_none() && point.failed.is_some() => {
                events.push(What::PointFailed(PointFailed {
                    point: id.to_string(),
                    of: point.of.clone(),
                    why: point.failed.clone().unwrap_or_default(),
                }));
            }
            Some(was) if was != point => events.push(What::Changed(Changed {
                of: changed::Of::Point as i32,
                id: id.to_string(),
                gone: false,
            })),
            Some(_) => {}
        }
    }
    for (id, point) in old.iter().filter(|(id, _)| !new.contains_key(*id)) {
        events.push(What::PointRemoved(PointRemoved {
            point: id.to_string(),
            of: point.of.clone(),
        }));
    }

    let (old, new) = (
        by_id_at_d6666079(&before.networks, |n| &n.id),
        by_id_at_d6666079(&after.networks, |n| &n.id),
    );
    for (id, network) in &new {
        match old.get(id) {
            None => events.push(What::NetworkCreated(NetworkCreated {
                network: id.to_string(),
            })),
            Some(was) if was != network => events.push(What::Changed(Changed {
                of: changed::Of::Network as i32,
                id: id.to_string(),
                gone: false,
            })),
            Some(_) => {}
        }
    }
    for id in old.keys().filter(|id| !new.contains_key(*id)) {
        events.push(What::NetworkRemoved(NetworkRemoved {
            network: id.to_string(),
        }));
    }

    let (before_members, after_members) = (members_of(before), members_of(after));
    let (old, new) = (
        by_id_at_d6666079(&before_members, member_name),
        by_id_at_d6666079(&after_members, member_name),
    );
    for (name, member) in &new {
        match old.get(name) {
            None => events.push(What::NodeJoined(NodeJoined {
                node: name.to_string(),
            })),
            Some(was) => {
                if was.membership != member.membership {
                    events.push(What::NodeMembership(NodeMembership {
                        node: name.to_string(),
                        to: match member.membership() {
                            virtax_cluster::proto::Membership::Serving => {
                                node_membership::To::Serving
                            }
                            virtax_cluster::proto::Membership::Draining => {
                                node_membership::To::Draining
                            }
                            virtax_cluster::proto::Membership::Drained => {
                                node_membership::To::Drained
                            }
                        } as i32,
                    }));
                }
                if was.health != member.health {
                    events.push(What::NodeHealth(NodeHealth {
                        node: name.to_string(),
                        to: match member.health() {
                            virtax_cluster::proto::Health::Alive => node_health::To::Alive,
                            virtax_cluster::proto::Health::Dead => node_health::To::Dead,
                        } as i32,
                    }));
                }
                let told = was.membership != member.membership
                    || was.health != member.health
                    || was.placement != member.placement;
                if !told && was != member {
                    events.push(What::Changed(Changed {
                        of: changed::Of::Node as i32,
                        id: name.to_string(),
                        gone: false,
                    }));
                }
                if was.placement != member.placement {
                    events.push(What::NodePlacement(NodePlacement {
                        node: name.to_string(),
                        to: match member.placement() {
                            virtax_cluster::proto::Placement::Included => {
                                node_placement::To::Included
                            }
                            virtax_cluster::proto::Placement::Excluded => {
                                node_placement::To::Excluded
                            }
                        } as i32,
                    }));
                }
            }
        }
    }
    for name in old.keys().filter(|name| !new.contains_key(*name)) {
        events.push(What::NodeLeft(NodeLeft {
            node: name.to_string(),
        }));
    }

    for (name, build) in &after.control_builds {
        if before.control_builds.get(name) != Some(build) {
            events.push(What::Changed(Changed {
                of: changed::Of::Node as i32,
                id: name.clone(),
                gone: false,
            }));
        }
    }
    changes_at_d6666079(
        &mut events,
        changed::Of::Store,
        &before.stores,
        &after.stores,
        |kept| kept.store.as_ref().map_or("", |store| store.id.as_str()),
    );
    changes_at_d6666079(
        &mut events,
        changed::Of::Credential,
        &before.credentials,
        &after.credentials,
        |kept| {
            kept.credential
                .as_ref()
                .map_or("", |credential| credential.id.as_str())
        },
    );
    changes_at_d6666079(
        &mut events,
        changed::Of::Port,
        &before.ports,
        &after.ports,
        |port| &port.id,
    );
    changes_at_d6666079(
        &mut events,
        changed::Of::Gateway,
        &before.gateways,
        &after.gateways,
        |kept| {
            kept.gateway
                .as_ref()
                .map_or("", |gateway| gateway.id.as_str())
        },
    );
    changes_at_d6666079(
        &mut events,
        changed::Of::Host,
        &before.hosts,
        &after.hosts,
        |host| &host.id,
    );
    changes_at_d6666079(
        &mut events,
        changed::Of::Zone,
        &before.zones,
        &after.zones,
        |zone| &zone.id,
    );
    changes_at_d6666079(
        &mut events,
        changed::Of::Certificate,
        &before.certificates,
        &after.certificates,
        |kept| {
            kept.certificate
                .as_ref()
                .map_or("", |certificate| certificate.id.as_str())
        },
    );
    events
}

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % sides.max(1)
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.roll(100) < percent
    }

    fn id(&mut self, prefix: &str) -> String {
        format!("{prefix}_{}", self.roll(12))
    }
}

fn member(dice: &mut Dice, name: String) -> Member {
    let mut member = Member {
        node: Some(virtax_cluster::proto::Learner {
            kind: Some(virtax_cluster::proto::learner::Kind::Worker(
                virtax_cluster::proto::Worker {
                    name,
                    ..Default::default()
                },
            )),
        }),
        cpus: dice
            .chance(30)
            .then(|| u32::try_from(dice.roll(4)).expect("small")),
        ..Default::default()
    };
    member.membership = i32::try_from(dice.roll(3)).expect("small");
    member.health = i32::try_from(dice.roll(2)).expect("small");
    member.placement = Some(i32::try_from(dice.roll(2)).expect("small"));
    member
}

/// One of every kind of thing the events tell of, each list with its own
/// ids, cast by `dice`.
fn state(dice: &mut Dice) -> State {
    let mut state = State::default();
    let count = |dice: &mut Dice| dice.roll(8);
    let mut seen = std::collections::HashSet::new();
    let mut fresh = |dice: &mut Dice, prefix: &str| loop {
        let id = dice.id(prefix);
        if seen.insert(id.clone()) {
            break id;
        }
        if seen
            .iter()
            .filter(|known| known.starts_with(prefix))
            .count()
            >= 12
        {
            break format!("{prefix}_x{}", dice.roll(1_000_000));
        }
    };
    for _ in 0..count(dice) {
        let id = fresh(dice, "mch");
        state.machines.push(Placed {
            id,
            on: dice.chance(70).then(|| format!("w{}", dice.roll(3))),
            phase: i32::try_from(dice.roll(4)).expect("small"),
            wanted: i32::try_from(dice.roll(4)).expect("small"),
            ..Default::default()
        });
    }
    for _ in 0..count(dice) {
        let id = fresh(dice, "dsk");
        state.disks.push(virtax_machine::proto::Disk {
            id,
            ready: dice.chance(50),
            size: dice.roll(3),
            ..Default::default()
        });
    }
    for _ in 0..count(dice) {
        let id = fresh(dice, "pnt");
        state.points.push(virtax_machine::proto::Point {
            id,
            of: format!("mch_{}", dice.roll(4)),
            ready: dice.chance(50),
            failed: dice.chance(20).then(|| String::from("why")),
            ..Default::default()
        });
    }
    for _ in 0..count(dice) {
        let id = fresh(dice, "net");
        state.networks.push(virtax_machine::proto::Network {
            id,
            range: dice.chance(50).then(|| String::from("r")),
            ..Default::default()
        });
    }
    for _ in 0..count(dice) {
        let name = fresh(dice, "w");
        let Ok(_) = state.put::<Members>(member(dice, name));
    }
    for _ in 0..count(dice) {
        let id = fresh(dice, "prt");
        state.ports.push(PublicPort {
            id,
            port: u32::try_from(dice.roll(3)).expect("small"),
            ..Default::default()
        });
    }
    for _ in 0..count(dice) {
        let id = fresh(dice, "gtw");
        state.gateways.push(KeptGateway {
            gateway: Some(Gateway {
                id,
                port: u32::try_from(dice.roll(3)).expect("small"),
                ..Default::default()
            }),
            ..Default::default()
        });
    }
    for _ in 0..count(dice) {
        let id = fresh(dice, "hst");
        state.hosts.push(Host {
            id,
            hostname: format!("h{}", dice.roll(3)),
            ..Default::default()
        });
    }
    for _ in 0..count(dice) {
        let id = fresh(dice, "zon");
        state.zones.push(Zone {
            id,
            delegated: dice.chance(50),
            ..Default::default()
        });
    }
    for _ in 0..count(dice) {
        let id = fresh(dice, "crt");
        state.certificates.push(KeptCertificate {
            certificate: Some(Certificate {
                id,
                state: i32::try_from(dice.roll(3)).expect("small"),
                ..Default::default()
            }),
            ..Default::default()
        });
    }
    for _ in 0..dice.roll(3) {
        state.called_off.insert(
            format!("mch_{}", dice.roll(4)),
            CalledOff {
                times: dice.roll(3),
                why: String::from("why"),
                ..Default::default()
            },
        );
    }
    state
}

/// `before` changed by `dice` as changes and their passes change a state:
/// things changed in place, made at the end or in the middle, removed, and
/// now and then a list in another order.
fn changed(dice: &mut Dice, before: &State) -> State {
    fn shake<T: Clone>(
        dice: &mut Dice,
        list: &mut Vec<T>,
        made: impl Fn(&mut Dice) -> T,
        edit: impl Fn(&mut Dice, &mut T),
    ) {
        for thing in list.iter_mut() {
            if dice.chance(15) {
                edit(dice, thing);
            }
        }
        if !list.is_empty() && dice.chance(25) {
            let at = usize::try_from(dice.roll(list.len() as u64)).expect("small");
            list.remove(at);
        }
        if dice.chance(25) {
            let at = usize::try_from(dice.roll(list.len() as u64 + 1)).expect("small");
            list.insert(at, made(dice));
        }
        if list.len() > 1 && dice.chance(10) {
            let (a, b) = (
                usize::try_from(dice.roll(list.len() as u64)).expect("small"),
                usize::try_from(dice.roll(list.len() as u64)).expect("small"),
            );
            list.swap(a, b);
        }
    }
    let mut after = before.clone();
    let fresh = |prefix: &'static str| {
        move |dice: &mut Dice| format!("{prefix}_new{}", dice.roll(1_000_000_000))
    };
    shake(
        dice,
        &mut after.machines,
        |dice| Placed {
            id: fresh("mch")(dice),
            ..Default::default()
        },
        |dice, machine| match dice.roll(3) {
            0 => machine.phase = i32::try_from(dice.roll(4)).expect("small"),
            1 => machine.on = dice.chance(70).then(|| format!("w{}", dice.roll(3))),
            _ => machine.wanted = (machine.wanted + 1) % 4,
        },
    );
    shake(
        dice,
        &mut after.disks,
        |dice| virtax_machine::proto::Disk {
            id: fresh("dsk")(dice),
            ..Default::default()
        },
        |dice, disk| match dice.roll(2) {
            0 => disk.ready = !disk.ready,
            _ => disk.size += 1,
        },
    );
    shake(
        dice,
        &mut after.points,
        |dice| virtax_machine::proto::Point {
            id: fresh("pnt")(dice),
            of: String::from("mch_1"),
            ..Default::default()
        },
        |dice, point| match dice.roll(3) {
            0 => point.ready = !point.ready,
            1 => point.failed = Some(String::from("failed now")),
            _ => point.of.push('x'),
        },
    );
    shake(
        dice,
        &mut after.networks,
        |dice| virtax_machine::proto::Network {
            id: fresh("net")(dice),
            ..Default::default()
        },
        |_, network| {
            network.range = Some(String::from("other"));
        },
    );
    let mut members = members_of(&after);
    shake(
        dice,
        &mut members,
        |dice| {
            let name = fresh("w")(dice);
            member(dice, name)
        },
        |dice, member| match dice.roll(4) {
            0 => member.membership = i32::try_from(dice.roll(3)).expect("small"),
            1 => member.health = i32::try_from(dice.roll(2)).expect("small"),
            2 => member.placement = Some(i32::try_from(dice.roll(2)).expect("small")),
            _ => member.cpus = Some(7),
        },
    );
    set_members(&mut after, members);
    shake(
        dice,
        &mut after.ports,
        |dice| PublicPort {
            id: fresh("prt")(dice),
            ..Default::default()
        },
        |_, port| port.port += 1,
    );
    shake(
        dice,
        &mut after.gateways,
        |dice| KeptGateway {
            gateway: Some(Gateway {
                id: fresh("gtw")(dice),
                ..Default::default()
            }),
            ..Default::default()
        },
        |_, kept| {
            if let Some(gateway) = kept.gateway.as_mut() {
                gateway.port += 1;
            }
        },
    );
    shake(
        dice,
        &mut after.hosts,
        |dice| Host {
            id: fresh("hst")(dice),
            ..Default::default()
        },
        |_, host| host.hostname.push('x'),
    );
    shake(
        dice,
        &mut after.zones,
        |dice| Zone {
            id: fresh("zon")(dice),
            ..Default::default()
        },
        |_, zone| zone.delegated = !zone.delegated,
    );
    shake(
        dice,
        &mut after.certificates,
        |dice| KeptCertificate {
            certificate: Some(Certificate {
                id: fresh("crt")(dice),
                ..Default::default()
            }),
            ..Default::default()
        },
        |_, kept| {
            if let Some(certificate) = kept.certificate.as_mut() {
                certificate.state += 1;
            }
        },
    );
    if dice.chance(30) {
        after.called_off.insert(
            format!("mch_{}", dice.roll(4)),
            CalledOff {
                times: dice.roll(3),
                why: String::from("again"),
                ..Default::default()
            },
        );
    }
    if dice.chance(20) {
        after.control_builds.insert(
            format!("ctl-{}", dice.roll(2)),
            format!("b{}", dice.roll(3)),
        );
    }
    after
}

/// For random pairs of states, of every kind of thing the events tell of,
/// the events are the very ones the ordered maps gave, in the same order.
#[test]
fn every_pair_of_states_gives_the_events_it_gave_before() {
    let mut dice = Dice(5);
    let (mut told, mut reordered) = (0, 0);
    for _ in 0..20_000 {
        let before = state(&mut dice);
        let after = changed(&mut dice, &before);
        let then = differences_at_d6666079(&before, &after);
        let now = differences(&before, &after);
        assert_eq!(now, then, "before {before:?}\nafter {after:?}");
        told += usize::from(!now.is_empty());
        let order = |state: &State| {
            state
                .machines
                .iter()
                .map(|m| m.id.clone())
                .collect::<Vec<_>>()
        };
        let mut sorted_before = order(&before);
        sorted_before.retain(|id| order(&after).contains(id));
        let mut kept_after = order(&after);
        kept_after.retain(|id| order(&before).contains(id));
        reordered += usize::from(sorted_before != kept_after);
    }
    assert!(told > 15_000, "only {told} pairs told anything");
    assert!(
        reordered > 500,
        "only {reordered} pairs had machines in another order"
    );
}

type Thing = (String, u64);

fn id(thing: &Thing) -> &str {
    &thing.0
}

/// The pairing on its own, for lists of every length up to a few: what is
/// new, changed and gone, in the order of ids, as ordered maps found it.
#[test]
fn pairing_finds_what_ordered_maps_found() {
    let mut dice = Dice(9);
    for _ in 0..50_000 {
        let before: Vec<(String, u64)> = {
            let mut ids: Vec<String> = (0..dice.roll(6)).map(|_| dice.id("t")).collect();
            ids.sort();
            ids.dedup();
            let mut list: Vec<(String, u64)> =
                ids.into_iter().map(|id| (id, dice.roll(3))).collect();
            for at in 0..list.len() {
                let other = usize::try_from(dice.roll(list.len() as u64)).expect("small");
                if dice.chance(30) {
                    list.swap(at, other);
                }
            }
            list
        };
        let mut after = before.clone();
        for thing in &mut after {
            if dice.chance(30) {
                thing.1 += 1;
            }
        }
        if !after.is_empty() && dice.chance(40) {
            let at = usize::try_from(dice.roll(after.len() as u64)).expect("small");
            after.remove(at);
        }
        if dice.chance(40) {
            let id = dice.id("t");
            if !after.iter().any(|(known, _)| *known == id) {
                let at = usize::try_from(dice.roll(after.len() as u64 + 1)).expect("small");
                after.insert(at, (id, 0));
            }
        }
        let (old, new) = (
            by_id_at_d6666079(&before, id),
            by_id_at_d6666079(&after, id),
        );
        let changed: Vec<(&str, Option<&Thing>, &Thing)> = new
            .iter()
            .filter(|(name, now)| old.get(*name) != Some(*now))
            .map(|(name, now)| (*name, old.get(name).copied(), *now))
            .collect();
        let gone: Vec<(&str, &Thing)> = old
            .iter()
            .filter(|(name, _)| !new.contains_key(*name))
            .map(|(name, was)| (*name, *was))
            .collect();
        let paired = paired(&before, &after, id);
        assert_eq!(paired.changed, changed, "{before:?} -> {after:?}");
        assert_eq!(paired.gone, gone, "{before:?} -> {after:?}");
    }
}

/// A run of changes as a cluster applies them, compared after every change
/// with the state before it: workers join and drain, networks and disks are
/// made and removed, machines are made, run, stop and are removed.
#[test]
fn a_run_of_applied_changes_gives_the_events_it_gave_before() {
    use virtax_cluster::proto::{change::Change as Kind, reported::Reported};
    let apply = |state: &mut virtax_cluster::state::State, change: Kind| {
        virtax_cluster::apply::apply_to(
            state,
            virtax_cluster::proto::Change {
                change: Some(change),
            },
        )
    };
    let reported = |what: Reported| {
        Kind::Reported(virtax_cluster::proto::Reported {
            reported: Some(what),
            ..Default::default()
        })
    };
    let mut dice = Dice(3);
    let mut state = virtax_cluster::state::State::default();
    let mut told = 0;
    for step in 0..3_000u64 {
        let machines = state.machines.len() as u64;
        let some_machine = |dice: &mut Dice, state: &virtax_cluster::state::State| {
            state
                .machines
                .get(usize::try_from(dice.roll(machines)).expect("small"))
                .map(|machine| machine.id.clone())
        };
        let changes: Vec<Kind> = match dice.roll(10) {
            0 => vec![
                Kind::Join(virtax_cluster::proto::JoinNode {
                    name: format!("w{}", dice.roll(4)),
                    at: format!("10.0.0.{}", dice.roll(200)),
                    kind: virtax_cluster::proto::NodeKind::Worker as i32,
                    applies: None,
                }),
                Kind::Capacity(virtax_cluster::proto::Capacity {
                    node: format!("w{}", dice.roll(4)),
                    cpus: 100_000,
                    memory_total: 1 << 50,
                    ..Default::default()
                }),
            ],
            1 => vec![Kind::Drain(virtax_cluster::proto::DrainNode {
                node: format!("w{}", dice.roll(4)),
            })],
            2 => vec![Kind::CreateNetwork(virtax_cluster::proto::CreateNetwork {
                id: format!("net_{step}"),
                made: None,
                described: None,
                range: None,
            })],
            3 => vec![Kind::RemoveNetwork(virtax_cluster::proto::RemoveNetwork {
                network: format!("net_{}", dice.roll(step + 1)),
            })],
            4 | 5 => {
                let disk = format!("dsk_{step}");
                vec![
                    Kind::CreateDisk(virtax_cluster::proto::CreateDisk {
                        id: disk.clone(),
                        made: None,
                        size: 1 << 30,
                        described: None,
                        live: format!("{disk}-live"),
                        base: format!("{disk}-base"),
                    }),
                    reported(Reported::Ready(virtax_cluster::proto::ReadyDisk {
                        disk: disk.clone(),
                        size: 0,
                        says: None,
                    })),
                    Kind::CreateMachine(virtax_cluster::proto::CreateMachine {
                        id: format!("mch_{step}"),
                        made: None,
                        start: Some(virtax_machine::proto::Start {
                            from: Some(virtax_machine::proto::start::From::Efi(
                                virtax_machine::proto::FromEfi {
                                    disk,
                                    size: Some(virtax_machine::proto::Size {
                                        cpus: 1,
                                        memory: 1 << 20,
                                        most: None,
                                    }),
                                },
                            )),
                        }),
                        described: None,
                        devices: Vec::new(),
                        on: String::new(),
                    }),
                ]
            }
            6 | 7 => match some_machine(&mut dice, &state) {
                Some(machine) => vec![reported(Reported::Transition(
                    virtax_cluster::proto::Transition {
                        machine,
                        to: i32::try_from(dice.roll(4)).expect("small"),
                        on: format!("w{}", dice.roll(4)),
                    },
                ))],
                None => Vec::new(),
            },
            8 => match some_machine(&mut dice, &state) {
                Some(machine) => vec![Kind::StopMachine(virtax_cluster::proto::StopMachine {
                    machine,
                    force: true,
                    grace: 0,
                })],
                None => Vec::new(),
            },
            _ => match some_machine(&mut dice, &state) {
                Some(machine) => vec![
                    Kind::RemoveMachine(virtax_cluster::proto::RemoveMachine {
                        machine: machine.clone(),
                    }),
                    Kind::RemoveDisk(virtax_cluster::proto::RemoveDisk {
                        disk: machine.replacen("mch", "dsk", 1),
                    }),
                ],
                None => Vec::new(),
            },
        };
        for change in changes {
            let before = state.clone();
            let _ = apply(&mut state, change);
            let now = differences(&before, &state);
            assert_eq!(now, differences_at_d6666079(&before, &state), "step {step}");
            told += usize::from(!now.is_empty());
        }
    }
    assert!(told > 1_000, "only {told} changes told anything");
}
