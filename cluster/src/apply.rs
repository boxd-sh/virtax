use std::collections::{HashMap, HashSet};

use prost::Message;
use serde::{Deserialize, Serialize};
use virtax_machine::proto as model;

use crate::proto;
use model::{Kind, Phase};
use proto::chain_layer::Is;
use proto::change::Change;
use proto::reported::Reported;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    Done(Answer),
    Refused(Refusal),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub type_name: String,
    pub bytes: Vec<u8>,
}

impl Answer {
    fn of<M: Named>(message: &M) -> Self {
        Self {
            type_name: String::from(M::NAME),
            bytes: message.encode_to_vec(),
        }
    }

    pub fn decode<M: Message + Default>(&self) -> Result<M, prost::DecodeError> {
        M::decode(self.bytes.as_slice())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    pub code: i32,
    pub reason: String,
    pub detail_type: String,
    pub detail: Vec<u8>,
}

impl Refusal {
    pub fn code(&self) -> tonic::Code {
        tonic::Code::from_i32(self.code)
    }

    pub fn decode<M: Message + Default>(&self) -> Result<M, prost::DecodeError> {
        M::decode(self.detail.as_slice())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Invalid,
    Missing,
    Conflict,
    Exhausted,
    Forbidden,
    Unavailable,
}

impl Class {
    pub fn code(self) -> tonic::Code {
        match self {
            Self::Invalid => tonic::Code::InvalidArgument,
            Self::Missing => tonic::Code::NotFound,
            Self::Conflict => tonic::Code::FailedPrecondition,
            Self::Exhausted => tonic::Code::ResourceExhausted,
            Self::Forbidden => tonic::Code::PermissionDenied,
            Self::Unavailable => tonic::Code::Unavailable,
        }
    }
}

pub trait Named: Message {
    const NAME: &'static str;
}

pub trait Failure: Named {
    const CLASS: Class;
    const REASON: &'static str;
}

impl<F: Failure> From<F> for Refusal {
    fn from(failure: F) -> Self {
        Self {
            code: F::CLASS.code() as i32,
            reason: String::from(F::REASON),
            detail_type: String::from(F::NAME),
            detail: failure.encode_to_vec(),
        }
    }
}

macro_rules! named {
    ($($kind:ty => $name:literal),* $(,)?) => {
        $(impl Named for $kind {
            const NAME: &'static str = $name;
        })*
    };
}

macro_rules! failures {
    ($($kind:ty => $name:literal, $class:ident, $reason:literal);* $(;)?) => {
        $(
            impl Named for $kind {
                const NAME: &'static str = $name;
            }
            impl Failure for $kind {
                const CLASS: Class = Class::$class;
                const REASON: &'static str = $reason;
            }
        )*
    };
}

named! {
    model::Network => "virtax.machine.Network",
    model::Disk => "virtax.machine.Disk",
    model::Point => "virtax.machine.Point",
    model::SecretStore => "virtax.machine.SecretStore",
    proto::Placed => "virtax.cluster.Placed",
    proto::Wanted => "virtax.cluster.Wanted",
    proto::Member => "virtax.cluster.Member",
    proto::ApiKey => "virtax.cluster.ApiKey",
    proto::Removed => "virtax.cluster.Removed",
    proto::Left => "virtax.cluster.Left",
    proto::Revoked => "virtax.cluster.Revoked",
    proto::SignedOut => "virtax.cluster.SignedOut",
    proto::Started => "virtax.cluster.Started",
    proto::Noted => "virtax.cluster.Noted",
    proto::PublicPort => "virtax.cluster.PublicPort",
    proto::Gateway => "virtax.cluster.Gateway",
    proto::SshKey => "virtax.cluster.SshKey",
    proto::Host => "virtax.cluster.Host",
    proto::Zone => "virtax.cluster.Zone",
    proto::Certificate => "virtax.cluster.Certificate",
}

failures! {
    proto::SegmentTaken => "virtax.cluster.SegmentTaken", Conflict, "the segment is not free";
    model::NoSuchNetwork => "virtax.machine.NoSuchNetwork", Missing, "no such network";
    model::NoSuchDisk => "virtax.machine.NoSuchDisk", Missing, "no such disk";
    model::NoSuchPoint => "virtax.machine.NoSuchPoint", Missing, "no such point";
    model::NetworkInUse => "virtax.machine.NetworkInUse", Conflict, "machines still have nets on the network";
    model::DiskInUse => "virtax.machine.DiskInUse", Conflict, "a machine has the disk as a block";
    model::DiskFrozen => "virtax.machine.DiskFrozen", Conflict, "a frozen disk can be copied, and no machine can have it as a block";
    model::DiskHeld => "virtax.machine.DiskHeld", Conflict, "a point still has the disk";
    model::NotReady => "virtax.machine.NotReady", Conflict, "it is still being made";
    model::NeverReady => "virtax.machine.NeverReady", Conflict, "the disk could not be made, and never becomes ready";
    model::NameTwice => "virtax.machine.NameTwice", Invalid, "two devices of a machine have the same name";
    model::NothingToRun => "virtax.machine.NothingToRun", Invalid, "no command was given, and the boot disk was not made from an image that says what to run";
    model::NotSmaller => "virtax.machine.NotSmaller", Invalid, "a disk can be made larger, never smaller";
    model::Mismatch => "virtax.machine.Mismatch", Conflict, "the devices do not line up with the point the machine is to start from";
    model::AddressTaken => "virtax.machine.AddressTaken", Conflict, "another net in the cluster has the address";
    model::NoInit => "virtax.machine.NoInit", Conflict, "nothing of virtax runs inside an efi machine";
    model::NoSuchStore => "virtax.machine.NoSuchStore", Missing, "no such secret store";
    model::NoSuchSecret => "virtax.machine.NoSuchSecret", Missing, "no such secret";
    model::SecretInUse => "virtax.machine.SecretInUse", Conflict, "something still refers to the secret";
    model::StoreInUse => "virtax.machine.StoreInUse", Conflict, "something still refers to a secret in the store";
    model::OverLimit => "virtax.machine.OverLimit", Invalid, "a name, a label or a tag is longer than it may be, or there are too many";
    model::NoSuchMachine => "virtax.machine.NoSuchMachine", Missing, "no such machine";
    model::WrongPhase => "virtax.machine.WrongPhase", Conflict, "the machine cannot do this in the phase it is in";
    model::NameInUse => "virtax.machine.NameInUse", Conflict, "the machine has a block or a net of this name already";
    model::NoSuchDevice => "virtax.machine.NoSuchDevice", Missing, "the machine has no block or net of this name";
    model::OverMost => "virtax.machine.OverMost", Invalid, "more than the machine can be grown to";
    model::BootBlockStays => "virtax.machine.BootBlockStays", Conflict, "a machine cannot lose the block it starts from";
    proto::NoSuchNode => "virtax.cluster.NoSuchNode", Missing, "no such node";
    proto::NotDrained => "virtax.cluster.NotDrained", Conflict, "the worker still has machines on it";
    proto::NotWorker => "virtax.cluster.NotWorker", Invalid, "the node is not a worker";
    proto::NoSuchKey => "virtax.cluster.NoSuchKey", Missing, "no such API key";
    proto::Malformed => "virtax.cluster.Malformed", Invalid, "the change does not carry what applying it needs";
    proto::NoSuchRange => "virtax.cluster.NoSuchRange", Missing, "no such range";
    proto::NoSuchPort => "virtax.cluster.NoSuchPort", Missing, "no such public port";
    proto::NotInRange => "virtax.cluster.NotInRange", Invalid, "the address is not one of the range's";
    proto::NotForPorts => "virtax.cluster.NotForPorts", Invalid, "the range's addresses are for hosts, and none of their ports is given out";
    proto::PortTaken => "virtax.cluster.PortTaken", Conflict, "the port is taken";
    proto::NoFreePort => "virtax.cluster.NoFreePort", Exhausted, "no port is free";
    proto::NoSuchGateway => "virtax.cluster.NoSuchGateway", Missing, "no such gateway";
    proto::NoSuchSshKey => "virtax.cluster.NoSuchSshKey", Missing, "the gateway has no such key";
    proto::NotAKey => "virtax.cluster.NotAKey", Invalid, "this is not a public key in OpenSSH's form";
    proto::KeyTwice => "virtax.cluster.KeyTwice", Conflict, "the gateway has this key already";
    proto::NoSuchHost => "virtax.cluster.NoSuchHost", Missing, "no such host";
    proto::HostNameTaken => "virtax.cluster.HostNameTaken", Conflict, "another host has this name in DNS";
    proto::Unneeded => "virtax.cluster.Unneeded", Invalid, "a host that passes TLS through has no certificate";
    proto::NoSuchZone => "virtax.cluster.NoSuchZone", Missing, "no such zone";
    proto::NoSuchRecord => "virtax.cluster.NoSuchRecord", Missing, "the zone has no such record";
    proto::ZoneTaken => "virtax.cluster.ZoneTaken", Conflict, "another zone already covers this name, or a name under it";
    proto::NotInZone => "virtax.cluster.NotInZone", Invalid, "the name is not in the zone";
    proto::MadeByCluster => "virtax.cluster.MadeByCluster", Conflict, "the cluster made this record, and only the cluster changes it";
    proto::ZoneInUse => "virtax.cluster.ZoneInUse", Conflict, "hosts or certificates still use names in the zone";
    proto::NoSuchIssuer => "virtax.cluster.NoSuchIssuer", Missing, "the configuration has no such issuer";
    proto::NoSuchCertificate => "virtax.cluster.NoSuchCertificate", Missing, "no such certificate";
    proto::NoIssuer => "virtax.cluster.NoIssuer", Invalid, "no certificate and no issuer were given, and the configuration names no default issuer";
    proto::OutsideZones => "virtax.cluster.OutsideZones", Invalid, "an issuer that proves over DNS can only get names in the cluster's zones";
    proto::NotCovered => "virtax.cluster.NotCovered", Invalid, "the certificate does not cover the host's name in DNS";
    proto::CannotProveWildcard => "virtax.cluster.CannotProveWildcard", Invalid, "an ACME issuer proving over HTTP cannot get a certificate for a wildcard";
    proto::NotACertificate => "virtax.cluster.NotACertificate", Invalid, "the secrets do not hold a certificate and the key that goes with it";
    proto::NotIssued => "virtax.cluster.NotIssued", Invalid, "only a certificate from an issuer can be got anew";
    proto::CertificateInUse => "virtax.cluster.CertificateInUse", Conflict, "hosts still show the certificate";
    proto::NoSuchHostService => "virtax.cluster.NoSuchHostService", Missing, "the configuration has no such host service";
    proto::NoSuchGuestService => "virtax.cluster.NoSuchGuestService", Missing, "the configuration has no such guest service";
}

pub struct Limits {
    pub name: usize,
    pub labels: usize,
    pub key: usize,
    pub value: usize,
    pub tags: usize,
    pub tag: usize,
}

pub const LIMITS: Limits = Limits {
    name: 128,
    labels: 64,
    key: 63,
    value: 255,
    tags: 64,
    tag: 63,
};

pub const BOOT_BLOCK: &str = "boot";

pub trait Described {
    fn parts(&self) -> (&str, &HashMap<String, String>, &[String]);
    fn parts_mut(&mut self) -> (&mut String, &mut HashMap<String, String>, &mut Vec<String>);
}

macro_rules! described_things {
    ($($kind:ty),*) => {
        $(impl Described for $kind {
            fn parts(&self) -> (&str, &HashMap<String, String>, &[String]) {
                (&self.name, &self.labels, &self.tags)
            }
            fn parts_mut(&mut self) -> (&mut String, &mut HashMap<String, String>, &mut Vec<String>) {
                (&mut self.name, &mut self.labels, &mut self.tags)
            }
        })*
    };
}

described_things!(
    model::Network,
    model::Disk,
    model::Point,
    model::SecretStore,
    proto::Placed,
    proto::ApiKey,
    proto::PublicPort,
    proto::Gateway,
    proto::SshKey,
    proto::Host,
    proto::Zone,
    proto::Certificate
);

pub fn within_limits(described: &model::Described) -> Result<(), model::OverLimit> {
    use model::over_limit::What;
    let over = |what: What| Err(model::OverLimit { what: what as i32 });
    let long = |text: &str, most: usize| text.chars().count() > most;
    if described
        .name
        .as_deref()
        .is_some_and(|name| long(name, LIMITS.name))
    {
        return over(What::Name);
    }
    if let Some(labels) = &described.labels {
        if labels.labels.len() > LIMITS.labels {
            return over(What::Labels);
        }
        if labels.labels.keys().any(|key| long(key, LIMITS.key)) {
            return over(What::Key);
        }
        if labels
            .labels
            .values()
            .any(|value| long(value, LIMITS.value))
        {
            return over(What::Value);
        }
    }
    if let Some(tags) = &described.tags {
        if once(tags.tags.clone()).len() > LIMITS.tags {
            return over(What::Tags);
        }
        if tags.tags.iter().any(|tag| long(tag, LIMITS.tag)) {
            return over(What::Tag);
        }
    }
    Ok(())
}

pub fn described<T: Described>(thing: &mut T, by: model::Described) {
    let (name, labels, tags) = thing.parts_mut();
    if let Some(given) = by.name {
        *name = given;
    }
    if let Some(given) = by.labels {
        *labels = given.labels;
    }
    if let Some(given) = by.tags {
        *tags = once(given.tags);
    }
}

pub fn matching<'a, T: Described>(
    things: &'a [T],
    by: &'a model::Matching,
) -> impl Iterator<Item = &'a T> {
    things.iter().filter(move |thing| {
        let (name, labels, tags) = thing.parts();
        by.name.as_deref().is_none_or(|wanted| wanted == name)
            && by
                .labels
                .iter()
                .all(|(key, value)| labels.get(key) == Some(value))
            && by.tags.iter().all(|tag| tags.contains(tag))
    })
}

fn once(tags: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    tags.into_iter()
        .filter(|tag| seen.insert(tag.clone()))
        .collect()
}

fn inherited(
    mut given: model::Described,
    labels: &HashMap<String, String>,
    tags: &[String],
) -> model::Described {
    given.labels.get_or_insert_with(|| model::Labels {
        labels: labels.clone(),
    });
    given.tags.get_or_insert_with(|| model::Tags {
        tags: tags.to_vec(),
    });
    given
}

type Applied = Result<Answer, Refusal>;

pub fn apply(state: &mut proto::State, change: proto::Change) -> Outcome {
    let applied = match change.change {
        Some(change) => applied(state, change),
        None => Err(malformed("the change is empty")),
    };
    match applied {
        Ok(answer) => Outcome::Done(answer),
        Err(refusal) => Outcome::Refused(refusal),
    }
}

fn applied(state: &mut proto::State, change: Change) -> Applied {
    match change {
        Change::HoldAddresses(hold) => hold_addresses(state, hold),
        Change::CertificateIssued(issued) => public::certificate_issued(state, issued),
        Change::CertificateFailed(failed) => public::certificate_failed(state, failed),
        Change::AcmeAccount(account) => public::acme_account(state, account),
        Change::Prove(prove) => public::prove(state, prove),
        Change::Proved(proved) => public::proved(state, &proved.certificate),
        Change::Reported(reported) => self::reported(state, reported),
        Change::Join(change) => join(state, change),
        Change::Drain(change) => membership(state, &change.node, proto::Membership::Draining),
        Change::Undrain(change) => membership(state, &change.node, proto::Membership::Serving),
        Change::Exclude(change) => placement(state, &change.node, proto::Placement::Excluded),
        Change::Include(change) => placement(state, &change.node, proto::Placement::Included),
        Change::Leave(change) => leave(state, change),
        Change::Health(change) => health(state, change),
        Change::LeaderElected(_) => Ok(Answer::of(&proto::Noted {})),
        Change::CreateNetwork(change) => create_network(state, change),
        Change::UpdateNetwork(change) => {
            let at = network_at(state, &change.network)?;
            update(&mut state.networks[at], change.described)
        }
        Change::RemoveNetwork(change) => remove_network(state, change),
        Change::CreateDisk(change) => create_disk(state, change),
        Change::DiskFromImage(change) => disk_from_image(state, change),
        Change::DiskFromUrl(change) => disk_from_url(state, change),
        Change::CopyDisk(change) => copy_disk(state, change),
        Change::GrowDisk(change) => grow_disk(state, change),
        Change::UpdateDisk(change) => {
            let at = disk_at(state, &change.disk)?;
            update(&mut state.disks[at], change.described)
        }
        Change::RemoveDisk(change) => remove_disk(state, change),
        Change::CreateMachine(change) => create_machine(state, change),
        Change::UpdateMachine(change) => {
            let at = machine_at(state, &change.machine)?;
            update(&mut state.machines[at], change.described)
        }
        Change::RemoveMachine(change) => remove_machine(state, change),
        Change::StartMachine(change) => {
            want(state, &change.machine, &[Phase::Stopped], Phase::Running)
        }
        Change::StopMachine(change) => want(
            state,
            &change.machine,
            &[Phase::Running, Phase::Paused, Phase::Hibernated],
            Phase::Stopped,
        ),
        Change::PauseMachine(change) => {
            want(state, &change.machine, &[Phase::Running], Phase::Paused)
        }
        Change::ResumeMachine(change) => {
            want(state, &change.machine, &[Phase::Paused], Phase::Running)
        }
        Change::HibernateMachine(change) => want(
            state,
            &change.machine,
            &[Phase::Running, Phase::Paused],
            Phase::Hibernated,
        ),
        Change::WakeMachine(change) => wake(state, change),
        Change::IdleMachine(change) => {
            let at = machine_at(state, &change.machine)?;
            let machine = &mut state.machines[at];
            machine.idle = change.idle;
            Ok(Answer::of(machine))
        }
        Change::CaptureMachine(change) => capture(state, change),
        Change::MoveMachine(change) => move_machine(state, change),
        Change::ResizeMachine(change) => resize(state, change),
        Change::PlugDevice(change) => plug(state, change),
        Change::UnplugDevice(change) => unplug(state, change),
        Change::SetEgress(change) => egress(state, change),
        Change::SetEnvironment(change) => environment(state, change),
        Change::SetServices(change) => services(state, change),
        Change::UpdatePoint(change) => {
            let at = point_at(state, &change.point)?;
            update(&mut state.points[at], change.described)
        }
        Change::RemovePoint(change) => remove_point(state, change),
        Change::CreateStore(change) => create_store(state, change),
        Change::UpdateStore(change) => {
            let at = store_at(state, &change.store)?;
            update(store_mut(&mut state.stores[at]), change.described)
        }
        Change::SetSecret(change) => set_secret(state, change),
        Change::SetAllSecrets(change) => set_all_secrets(state, change),
        Change::RemoveSecret(change) => remove_secret(state, change),
        Change::RemoveStore(change) => remove_store(state, change),
        Change::CreateKey(change) => create_key(state, change),
        Change::UpdateKey(change) => {
            let at = key_at(state, &change.key, &change.of)?;
            update(key_mut(&mut state.keys[at]), change.described)
        }
        Change::RevokeKey(change) => {
            let at = key_at(state, &change.key, &change.of)?;
            state.keys.remove(at);
            Ok(Answer::of(&proto::Revoked {
                revoked: change.key,
            }))
        }
        Change::StartSession(change) => start_session(state, change),
        Change::SignOut(change) => {
            state.sessions.retain(|session| session.hash != change.hash);
            Ok(Answer::of(&proto::SignedOut {
                signed_out: change.person,
            }))
        }
        Change::AllocatePort(change) => public::allocate_port(state, change),
        Change::UpdatePort(change) => public::update_port(state, change),
        Change::PointPort(change) => public::point_port(state, change),
        Change::AllowPort(change) => public::allow_port(state, change),
        Change::ReleasePort(change) => public::release_port(state, change),
        Change::CreateGateway(change) => public::create_gateway(state, change),
        Change::UpdateGateway(change) => public::update_gateway(state, change),
        Change::PointGateway(change) => public::point_gateway(state, change),
        Change::AllowGateway(change) => public::allow_gateway(state, change),
        Change::AuthorizeSshKey(change) => public::authorize(state, change),
        Change::RevokeSshKey(change) => public::revoke(state, change),
        Change::RemoveGateway(change) => public::remove_gateway(state, change),
        Change::CreateHost(change) => public::create_host(state, change),
        Change::UpdateHost(change) => public::update_host(state, change),
        Change::PointHost(change) => public::point_host(state, change),
        Change::CertifyHost(change) => public::certify_host(state, change),
        Change::AllowHost(change) => public::allow_host(state, change),
        Change::ProxyHost(change) => public::proxy_host(state, change),
        Change::RemoveHost(change) => public::remove_host(state, change),
        Change::CreateZone(change) => public::create_zone(state, change),
        Change::UpdateZone(change) => public::update_zone(state, change),
        Change::SetRecord(change) => public::set_record(state, change),
        Change::UnsetRecord(change) => public::unset_record(state, change),
        Change::RemoveZone(change) => public::remove_zone(state, change),
        Change::ZoneDelegated(change) => public::zone_delegated(state, change),
        Change::SetOwnNames(change) => public::set_own_names(state, change),
        Change::GivenCertificate(change) => public::given_certificate(state, change),
        Change::IssueCertificate(change) => public::issue_certificate(state, change),
        Change::UpdateCertificate(change) => public::update_certificate(state, change),
        Change::RenewCertificate(change) => public::renew_certificate(state, change),
        Change::RemoveCertificate(change) => public::remove_certificate(state, change),
    }
}

fn malformed(what: &str) -> Refusal {
    proto::Malformed {
        what: String::from(what),
    }
    .into()
}

fn given(text: &str, what: &str) -> Result<(), Refusal> {
    if text.is_empty() {
        return Err(malformed(what));
    }
    Ok(())
}

fn update<T: Described + Named + Clone>(thing: &mut T, by: Option<model::Described>) -> Applied {
    let by = by.unwrap_or_default();
    within_limits(&by)?;
    described(thing, by);
    Ok(Answer::of(thing))
}

fn removed(id: String) -> Answer {
    Answer::of(&proto::Removed { removed: id })
}

fn network_at(state: &proto::State, id: &str) -> Result<usize, Refusal> {
    state
        .networks
        .iter()
        .position(|network| network.id == id)
        .ok_or_else(|| {
            model::NoSuchNetwork {
                network: String::from(id),
            }
            .into()
        })
}

fn disk_at(state: &proto::State, id: &str) -> Result<usize, Refusal> {
    state
        .disks
        .iter()
        .position(|disk| disk.id == id)
        .ok_or_else(|| {
            model::NoSuchDisk {
                disk: String::from(id),
            }
            .into()
        })
}

fn machine_at(state: &proto::State, id: &str) -> Result<usize, Refusal> {
    state
        .machines
        .iter()
        .position(|machine| machine.id == id)
        .ok_or_else(|| {
            model::NoSuchMachine {
                machine: String::from(id),
            }
            .into()
        })
}

fn point_at(state: &proto::State, id: &str) -> Result<usize, Refusal> {
    state
        .points
        .iter()
        .position(|point| point.id == id)
        .ok_or_else(|| {
            model::NoSuchPoint {
                point: String::from(id),
            }
            .into()
        })
}

fn store_at(state: &proto::State, id: &str) -> Result<usize, Refusal> {
    state
        .stores
        .iter()
        .position(|kept| kept.store.as_ref().is_some_and(|store| store.id == id))
        .ok_or_else(|| {
            model::NoSuchStore {
                store: String::from(id),
            }
            .into()
        })
}

fn key_at(state: &proto::State, id: &str, of: &str) -> Result<usize, Refusal> {
    state
        .keys
        .iter()
        .position(|kept| {
            kept.key
                .as_ref()
                .is_some_and(|key| key.id == id && key.of == of)
        })
        .ok_or_else(|| {
            proto::NoSuchKey {
                key: String::from(id),
            }
            .into()
        })
}

fn member_name(member: &proto::Member) -> Option<&str> {
    match member.node.as_ref()?.kind.as_ref()? {
        proto::learner::Kind::Ingress(ingress) => Some(&ingress.name),
        proto::learner::Kind::Worker(worker) => Some(&worker.name),
    }
}

fn is_worker(member: &proto::Member) -> bool {
    matches!(
        member.node.as_ref().and_then(|node| node.kind.as_ref()),
        Some(proto::learner::Kind::Worker(_))
    )
}

fn member_at(state: &proto::State, node: &str) -> Result<usize, Refusal> {
    state
        .members
        .iter()
        .position(|member| member_name(member) == Some(node))
        .ok_or_else(|| {
            proto::NoSuchNode {
                node: String::from(node),
            }
            .into()
        })
}

fn worker_at(state: &proto::State, node: &str) -> Result<usize, Refusal> {
    let at = member_at(state, node)?;
    if !is_worker(&state.members[at]) {
        return Err(proto::NotWorker {
            node: String::from(node),
        }
        .into());
    }
    Ok(at)
}

fn join(state: &mut proto::State, change: proto::JoinNode) -> Applied {
    given(&change.name, "the node's name")?;
    if let Ok(at) = member_at(state, &change.name) {
        return Ok(Answer::of(&state.members[at]));
    }
    let (kind, placement) = match change.kind() {
        proto::NodeKind::Ingress => (
            proto::learner::Kind::Ingress(proto::Ingress {
                name: change.name,
                at: change.at,
            }),
            None,
        ),
        proto::NodeKind::Worker => (
            proto::learner::Kind::Worker(proto::Worker {
                name: change.name,
                at: change.at,
            }),
            Some(proto::Placement::Included as i32),
        ),
    };
    let member = proto::Member {
        node: Some(proto::Learner { kind: Some(kind) }),
        membership: proto::Membership::Serving as i32,
        placement,
        health: proto::Health::Alive as i32,
    };
    state.members.push(member.clone());
    Ok(Answer::of(&member))
}

fn membership(state: &mut proto::State, node: &str, to: proto::Membership) -> Applied {
    let at = worker_at(state, node)?;
    state.members[at].set_membership(to);
    settle_drains(state);
    Ok(Answer::of(&state.members[at]))
}

fn placement(state: &mut proto::State, node: &str, to: proto::Placement) -> Applied {
    let at = worker_at(state, node)?;
    state.members[at].placement = Some(to as i32);
    Ok(Answer::of(&state.members[at]))
}

fn leave(state: &mut proto::State, change: proto::LeaveNode) -> Applied {
    let at = member_at(state, &change.node)?;
    let member = &state.members[at];
    if is_worker(member) && member.membership() != proto::Membership::Drained {
        return Err(proto::NotDrained { node: change.node }.into());
    }
    state.members.remove(at);
    if state
        .listeners
        .iter()
        .any(|listener| listener.node == change.node)
    {
        let before = state.listeners.clone();
        state
            .listeners
            .retain(|listener| listener.node != change.node);
        public::refresh_name_servers(state, &before);
    }
    Ok(Answer::of(&proto::Left { left: change.node }))
}

fn health(state: &mut proto::State, change: proto::FoundHealth) -> Applied {
    let at = member_at(state, &change.node)?;
    let health = match change.found() {
        proto::Found::Alive => proto::Health::Alive,
        proto::Found::Dead => proto::Health::Dead,
    };
    state.members[at].set_health(health);
    Ok(Answer::of(&state.members[at]))
}

fn settle_drains(state: &mut proto::State) {
    let busy: HashSet<String> = state
        .machines
        .iter()
        .filter_map(|machine| machine.on.clone())
        .collect();
    for member in &mut state.members {
        if member.membership() == proto::Membership::Draining
            && member_name(member).is_some_and(|name| !busy.contains(name))
        {
            member.set_membership(proto::Membership::Drained);
        }
    }
}

fn fresh_id(state: &proto::State, id: &str) -> Result<(), Refusal> {
    given(id, "a new id")?;
    let taken = state.networks.iter().any(|thing| thing.id == id)
        || state.disks.iter().any(|thing| thing.id == id)
        || state.machines.iter().any(|thing| thing.id == id)
        || state.points.iter().any(|thing| thing.id == id)
        || state
            .stores
            .iter()
            .any(|kept| kept.store.as_ref().is_some_and(|thing| thing.id == id))
        || state
            .keys
            .iter()
            .any(|kept| kept.key.as_ref().is_some_and(|thing| thing.id == id));
    if taken {
        return Err(malformed("a new id that nothing has"));
    }
    Ok(())
}

fn create_network(state: &mut proto::State, change: proto::CreateNetwork) -> Applied {
    let by = change.described.unwrap_or_default();
    within_limits(&by)?;
    fresh_id(state, &change.id)?;
    let mut network = model::Network {
        id: change.id,
        made: change.made,
        ..Default::default()
    };
    described(&mut network, by);
    state.networks.push(network.clone());
    Ok(Answer::of(&network))
}

fn devices(shape: Option<&model::Shape>) -> impl Iterator<Item = &model::device::Kind> {
    shape
        .into_iter()
        .flat_map(|shape| shape.devices.iter())
        .filter_map(|device| device.kind.as_ref())
}

fn blocks(shape: Option<&model::Shape>) -> impl Iterator<Item = &model::BlockDevice> {
    devices(shape).filter_map(|kind| match kind {
        model::device::Kind::Block(block) => Some(block),
        model::device::Kind::Net(_) => None,
    })
}

fn nets(shape: Option<&model::Shape>) -> impl Iterator<Item = &model::NetDevice> {
    devices(shape).filter_map(|kind| match kind {
        model::device::Kind::Net(net) => Some(net),
        model::device::Kind::Block(_) => None,
    })
}

fn device_name(kind: &model::device::Kind) -> &str {
    match kind {
        model::device::Kind::Block(block) => &block.name,
        model::device::Kind::Net(net) => &net.name,
    }
}

fn remove_network(state: &mut proto::State, change: proto::RemoveNetwork) -> Applied {
    let at = network_at(state, &change.network)?;
    if state
        .machines
        .iter()
        .any(|machine| nets(machine.shape.as_ref()).any(|net| net.network == change.network))
    {
        return Err(model::NetworkInUse {
            network: change.network,
        }
        .into());
    }
    state.networks.remove(at);
    Ok(removed(change.network))
}

fn disk_layer(name: &str) -> proto::StoredLayerName {
    proto::StoredLayerName {
        name: Some(proto::stored_layer_name::Name::Disk(String::from(name))),
    }
}

fn memory_layer(name: &str) -> proto::StoredLayerName {
    proto::StoredLayerName {
        name: Some(proto::stored_layer_name::Name::Memory(String::from(name))),
    }
}

fn point_state(layer: &proto::StoredLayerName) -> Option<&str> {
    match layer.name.as_ref()? {
        proto::stored_layer_name::Name::State(point) => Some(point),
        proto::stored_layer_name::Name::Disk(_) | proto::stored_layer_name::Name::Memory(_) => None,
    }
}

fn stored(state: &mut proto::State, layer: proto::StoredLayerName) -> &mut proto::StoredLayer {
    let at = match state
        .layers
        .iter()
        .position(|known| known.layer.as_ref() == Some(&layer))
    {
        Some(at) => at,
        None => {
            state.layers.push(proto::StoredLayer {
                layer: Some(layer),
                whole: false,
                here: Vec::new(),
            });
            state.layers.len() - 1
        }
    };
    &mut state.layers[at]
}

fn chain_layer(name: &str, is: Is) -> proto::ChainLayer {
    proto::ChainLayer {
        layer: String::from(name),
        is: is as i32,
    }
}

fn new_disk(
    state: &mut proto::State,
    disk: model::Disk,
    by: model::Described,
    chain: Vec<proto::ChainLayer>,
) -> Answer {
    let mut disk = disk;
    described(&mut disk, by);
    for layer in &chain {
        stored(state, disk_layer(&layer.layer));
    }
    state.volumes.push(proto::Volume {
        name: disk.id.clone(),
        size: disk.size,
        chain,
        open: None,
    });
    let answer = Answer::of(&disk);
    state.disks.push(disk);
    answer
}

fn create_disk(state: &mut proto::State, change: proto::CreateDisk) -> Applied {
    let by = change.described.unwrap_or_default();
    within_limits(&by)?;
    fresh_id(state, &change.id)?;
    given(&change.base, "the disk's base layer")?;
    given(&change.live, "the disk's live layer")?;
    let disk = model::Disk {
        id: change.id,
        size: change.size,
        made: change.made,
        ..Default::default()
    };
    state.making.push(proto::Making {
        disk: disk.id.clone(),
        from: Some(proto::making::From::Empty(change.size)),
        credentials: None,
        digest: String::new(),
    });
    Ok(new_disk(
        state,
        disk,
        by,
        vec![
            chain_layer(&change.base, Is::Frozen),
            chain_layer(&change.live, Is::Live),
        ],
    ))
}

fn disk_from_image(state: &mut proto::State, change: proto::DiskFromImage) -> Applied {
    let by = change.described.unwrap_or_default();
    within_limits(&by)?;
    fresh_id(state, &change.id)?;
    given(&change.live, "the disk's live layer")?;
    if let Some(proto::image_credentials::Password::Secret(secret)) = change
        .credentials
        .as_ref()
        .and_then(|credentials| credentials.password.as_ref())
    {
        secret_exists(state, secret)?;
    }
    state.making.push(proto::Making {
        disk: change.id.clone(),
        from: Some(proto::making::From::Image(change.image)),
        credentials: change.credentials,
        digest: String::new(),
    });
    let disk = model::Disk {
        id: change.id,
        made: change.made,
        ..Default::default()
    };
    Ok(new_disk(
        state,
        disk,
        by,
        vec![chain_layer(&change.live, Is::Live)],
    ))
}

fn disk_from_url(state: &mut proto::State, change: proto::DiskFromUrl) -> Applied {
    let by = change.described.unwrap_or_default();
    within_limits(&by)?;
    fresh_id(state, &change.id)?;
    given(&change.base, "the disk's base layer")?;
    given(&change.live, "the disk's live layer")?;
    state.making.push(proto::Making {
        disk: change.id.clone(),
        from: Some(proto::making::From::Url(change.url)),
        credentials: None,
        digest: String::new(),
    });
    let disk = model::Disk {
        id: change.id,
        made: change.made,
        ..Default::default()
    };
    Ok(new_disk(
        state,
        disk,
        by,
        vec![
            chain_layer(&change.base, Is::Frozen),
            chain_layer(&change.live, Is::Live),
        ],
    ))
}

fn volume_at(state: &proto::State, name: &str) -> Option<usize> {
    state.volumes.iter().position(|volume| volume.name == name)
}

fn freeze(volume: &mut proto::Volume, live: &str) {
    match volume.chain.last_mut() {
        Some(top) if top.is() == Is::Live && top.layer == live => {}
        Some(top) if top.is() == Is::Live => {
            top.set_is(Is::Frozen);
            volume.chain.push(chain_layer(live, Is::Live));
        }
        _ => {}
    }
}

fn frozen_layers(state: &mut proto::State, disk: &str, live: &str) -> Vec<proto::ChainLayer> {
    let Some(at) = volume_at(state, disk) else {
        return Vec::new();
    };
    let volume = &mut state.volumes[at];
    freeze(volume, live);
    let chain: Vec<_> = volume
        .chain
        .iter()
        .filter(|layer| layer.is() == Is::Frozen)
        .cloned()
        .collect();
    stored(state, disk_layer(live));
    chain
}

fn hold_addresses(state: &mut proto::State, hold: proto::HoldAddresses) -> Applied {
    given(&hold.node, "the node that holds the addresses")?;
    let before = state.listeners.clone();
    state
        .listeners
        .retain(|listener| listener.node != hold.node);
    if let Some(dns) = hold.dns {
        state.listeners.push(proto::Listener {
            node: hold.node.clone(),
            dns: Some(dns),
        });
    }
    public::refresh_name_servers(state, &before);
    for range in &mut state.ranges {
        range.held.retain(|held| held.by != hold.node);
    }
    for held in hold.held {
        let entry = proto::range::Held {
            address: held.address,
            by: hold.node.clone(),
        };
        match state
            .ranges
            .iter_mut()
            .find(|range| range.name == held.range)
        {
            Some(range) => {
                range.r#use = held.r#use;
                range.blocks = held.blocks;
                range.held.push(entry);
            }
            None => state.ranges.push(proto::Range {
                name: held.range,
                r#use: held.r#use,
                blocks: held.blocks,
                held: vec![entry],
            }),
        }
    }
    public::refresh_hosts(state);
    noted()
}

fn never_ready(disk: &model::Disk) -> Result<(), Refusal> {
    match &disk.failed {
        Some(why) => Err(model::NeverReady {
            disk: disk.id.clone(),
            why: why.clone(),
        }
        .into()),
        None => Ok(()),
    }
}

fn copy_disk(state: &mut proto::State, change: proto::CopyDisk) -> Applied {
    let by = change.described.unwrap_or_default();
    within_limits(&by)?;
    let at = disk_at(state, &change.disk)?;
    let source = state.disks[at].clone();
    never_ready(&source)?;
    if !source.ready {
        return Err(model::NotReady {
            what: Some(model::not_ready::What::Disk(source.id)),
        }
        .into());
    }
    fresh_id(state, &change.id)?;
    given(&change.live, "the copy's live layer")?;
    if !source.frozen {
        given(&change.source_live, "the disk's new live layer")?;
    }
    let mut chain = frozen_layers(state, &source.id, &change.source_live);
    chain.push(chain_layer(&change.live, Is::Live));
    let disk = model::Disk {
        id: change.id,
        size: source.size,
        ready: true,
        says: source.says.clone(),
        made: change.made,
        ..Default::default()
    };
    let by = inherited(by, &source.labels, &source.tags);
    Ok(new_disk(state, disk, by, chain))
}

fn grow_disk(state: &mut proto::State, change: proto::GrowDisk) -> Applied {
    let at = disk_at(state, &change.disk)?;
    let disk = &state.disks[at];
    if change.size < disk.size {
        return Err(model::NotSmaller { size: change.size }.into());
    }
    if disk.frozen {
        return Err(model::DiskFrozen { disk: change.disk }.into());
    }
    state.disks[at].size = change.size;
    if let Some(volume) = volume_at(state, &change.disk) {
        state.volumes[volume].size = change.size;
    }
    Ok(Answer::of(&state.disks[at]))
}

fn using(state: &proto::State, disk: &str) -> Option<String> {
    state
        .machines
        .iter()
        .find(|machine| blocks(machine.shape.as_ref()).any(|block| block.disk == disk))
        .map(|machine| machine.id.clone())
}

fn remove_disk(state: &mut proto::State, change: proto::RemoveDisk) -> Applied {
    let at = disk_at(state, &change.disk)?;
    if let Some(machine) = using(state, &change.disk) {
        return Err(model::DiskInUse {
            disk: change.disk,
            machine,
        }
        .into());
    }
    if let Some(point) = state
        .points
        .iter()
        .find(|point| point.disks.iter().any(|disk| disk.disk == change.disk))
    {
        return Err(model::DiskHeld {
            disk: change.disk,
            point: point.id.clone(),
        }
        .into());
    }
    images::removed_disk(state, &change.disk);
    let release = match state.making.iter().any(|making| making.disk == change.disk) {
        true => pool::Release::Sealed,
        false => pool::Release::HeldToo,
    };
    let layers: Vec<proto::StoredLayerName> = volume_at(state, &change.disk)
        .map(|volume| {
            state.volumes[volume]
                .chain
                .iter()
                .map(|layer| disk_layer(&layer.layer))
                .collect()
        })
        .unwrap_or_default();
    state.disks.remove(at);
    state.volumes.retain(|volume| volume.name != change.disk);
    state.making.retain(|making| making.disk != change.disk);
    pool::release(state, &layers, release);
    Ok(removed(change.disk))
}

fn usable_disk(
    state: &proto::State,
    id: &str,
    machine: &str,
    claimed: &mut HashSet<String>,
) -> Result<(), Refusal> {
    let disk = &state.disks[disk_at(state, id)?];
    never_ready(disk)?;
    if !disk.ready {
        return Err(model::NotReady {
            what: Some(model::not_ready::What::Disk(String::from(id))),
        }
        .into());
    }
    if disk.frozen {
        return Err(model::DiskFrozen {
            disk: String::from(id),
        }
        .into());
    }
    if let Some(user) = using(state, id) {
        return Err(model::DiskInUse {
            disk: String::from(id),
            machine: user,
        }
        .into());
    }
    if !claimed.insert(String::from(id)) {
        return Err(model::DiskInUse {
            disk: String::from(id),
            machine: String::from(machine),
        }
        .into());
    }
    Ok(())
}

fn usable_address(
    state: &proto::State,
    address: &str,
    claimed: &mut HashSet<String>,
) -> Result<(), Refusal> {
    given(address, "the net's address")?;
    let taken = state.machines.iter().any(|machine| {
        nets(machine.shape.as_ref()).any(|net| net.address.as_deref() == Some(address))
    });
    if taken || !claimed.insert(String::from(address)) {
        return Err(model::AddressTaken {
            address: String::from(address),
        }
        .into());
    }
    Ok(())
}

fn placed_device(
    state: &proto::State,
    device: proto::NewDevice,
    machine: &str,
    disks: &mut HashSet<String>,
    addresses: &mut HashSet<String>,
) -> Result<model::device::Kind, Refusal> {
    match device.kind {
        Some(proto::new_device::Kind::Block(block)) => {
            usable_disk(state, &block.disk, machine, disks)?;
            Ok(model::device::Kind::Block(block))
        }
        Some(proto::new_device::Kind::Net(net)) => {
            network_at(state, &net.network)?;
            usable_address(state, &net.address, addresses)?;
            Ok(model::device::Kind::Net(model::NetDevice {
                name: net.name,
                network: net.network,
                address: Some(net.address),
                egress: Some(net.egress.unwrap_or(model::Egress {
                    egress: Some(model::egress::Egress::Everything(true)),
                })),
            }))
        }
        None => Err(malformed("the device's kind")),
    }
}

fn secret_exists(state: &proto::State, secret: &model::SecretRef) -> Result<(), Refusal> {
    let store = &state.stores[store_at(state, &secret.store)?];
    if !store_of(store).secrets.contains(&secret.name) {
        return Err(model::NoSuchSecret {
            secret: Some(secret.clone()),
        }
        .into());
    }
    Ok(())
}

fn environment_refers(
    state: &proto::State,
    environment: &model::Environment,
) -> Result<(), Refusal> {
    let mut keys: Vec<&String> = environment.env.keys().collect();
    keys.sort();
    for value in keys.into_iter().filter_map(|key| environment.env.get(key)) {
        if let Some(model::env_value::EnvValue::Secret(secret)) = &value.env_value {
            secret_exists(state, secret)?;
        }
    }
    for store in &environment.env_from {
        store_at(state, store)?;
    }
    for file in &environment.files {
        if let Some(secret) = &file.secret {
            secret_exists(state, secret)?;
        }
    }
    Ok(())
}

fn with_image(
    environment: model::Environment,
    says: Option<&model::ImageSays>,
) -> model::Environment {
    let mut env: HashMap<String, model::EnvValue> = says
        .map(|says| {
            says.env
                .iter()
                .map(|(key, value)| {
                    (
                        key.clone(),
                        model::EnvValue {
                            env_value: Some(model::env_value::EnvValue::Value(value.clone())),
                        },
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    env.extend(environment.env);
    model::Environment { env, ..environment }
}

fn filled(
    inside: model::Inside,
    says: Option<&model::ImageSays>,
) -> Result<model::Inside, model::NothingToRun> {
    let mut run = inside.run.unwrap_or_default();
    if let Some(says) = says {
        if run.command.is_empty() {
            run.command.clone_from(&says.command);
        }
        if run.args.is_empty() {
            run.args.clone_from(&says.args);
        }
        if run.workdir.is_none() {
            run.workdir.clone_from(&says.workdir);
        }
        if run.user.is_none() {
            run.user.clone_from(&says.user);
        }
    }
    if run.command.is_empty() && run.args.is_empty() {
        return Err(model::NothingToRun::default());
    }
    Ok(model::Inside {
        run: Some(run),
        environment: Some(with_image(inside.environment.unwrap_or_default(), says)),
        services: inside.services,
    })
}

struct Started {
    kind: Kind,
    cpus: u32,
    memory: u64,
    most: Option<model::Most>,
    disk: String,
    inside: Option<model::Inside>,
    from: Option<model::Point>,
}

fn started(state: &proto::State, start: Option<model::Start>) -> Result<Started, Refusal> {
    let sized = |size: Option<model::Size>| {
        let size = size.unwrap_or_default();
        let most = size.most.unwrap_or(model::Most {
            cpus: size.cpus,
            memory: size.memory,
        });
        (size.cpus, size.memory, Some(most))
    };
    match start.and_then(|start| start.from) {
        Some(model::start::From::Oci(oci)) => {
            let (cpus, memory, most) = sized(oci.size);
            let says = state.disks[disk_at(state, &oci.disk)?].says.as_ref();
            let inside = oci.inside.unwrap_or_default();
            if let Some(environment) = &inside.environment {
                environment_refers(state, environment)?;
            }
            let inside = filled(inside, says).map_err(|_| model::NothingToRun {
                disk: oci.disk.clone(),
            })?;
            Ok(Started {
                kind: Kind::Oci,
                cpus,
                memory,
                most,
                disk: oci.disk,
                inside: Some(inside),
                from: None,
            })
        }
        Some(model::start::From::Efi(efi)) => {
            let (cpus, memory, most) = sized(efi.size);
            Ok(Started {
                kind: Kind::Efi,
                cpus,
                memory,
                most,
                disk: efi.disk,
                inside: None,
                from: None,
            })
        }
        Some(model::start::From::Point(from)) => {
            let point = state.points[point_at(state, &from.point)?].clone();
            let shape = point.shape.clone().unwrap_or_default();
            let inside = state
                .machines
                .iter()
                .find(|machine| machine.id == point.of)
                .and_then(|machine| machine.inside.clone());
            Ok(Started {
                kind: shape.kind(),
                cpus: shape.cpus,
                memory: shape.memory,
                most: shape.most,
                disk: from.disk,
                inside,
                from: Some(point),
            })
        }
        None => Err(malformed("what the machine starts from")),
    }
}

fn lines_up(point: &model::Point, ours: &[model::device::Kind]) -> Result<(), Refusal> {
    let theirs: Vec<&model::device::Kind> = devices(point.shape.as_ref())
        .filter(|kind| device_name(kind) != BOOT_BLOCK)
        .collect();
    let same_kind = |a: &model::device::Kind, b: &model::device::Kind| {
        matches!(
            (a, b),
            (model::device::Kind::Block(_), model::device::Kind::Block(_))
                | (model::device::Kind::Net(_), model::device::Kind::Net(_))
        )
    };
    let mismatch = |name: &str| -> Refusal {
        model::Mismatch {
            device: String::from(name),
        }
        .into()
    };
    for their in &theirs {
        let name = device_name(their);
        if !ours
            .iter()
            .any(|our| device_name(our) == name && same_kind(our, their))
        {
            return Err(mismatch(name));
        }
    }
    for our in ours {
        let name = device_name(our);
        if !theirs.iter().any(|their| device_name(their) == name) {
            return Err(mismatch(name));
        }
    }
    Ok(())
}

fn create_machine(state: &mut proto::State, change: proto::CreateMachine) -> Applied {
    let by = change.described.unwrap_or_default();
    within_limits(&by)?;
    fresh_id(state, &change.id)?;
    let start = started(state, change.start)?;
    let mut names = HashSet::from([String::from(BOOT_BLOCK)]);
    for device in &change.devices {
        let name = match &device.kind {
            Some(proto::new_device::Kind::Block(block)) => &block.name,
            Some(proto::new_device::Kind::Net(net)) => &net.name,
            None => return Err(malformed("the device's kind")),
        };
        if !names.insert(name.clone()) {
            return Err(model::NameTwice { name: name.clone() }.into());
        }
    }
    let mut disks = HashSet::new();
    let mut addresses = HashSet::new();
    usable_disk(state, &start.disk, &change.id, &mut disks)?;
    let devices = change
        .devices
        .into_iter()
        .map(|device| placed_device(state, device, &change.id, &mut disks, &mut addresses))
        .collect::<Result<Vec<_>, _>>()?;
    if let Some(point) = &start.from {
        lines_up(point, &devices)?;
    }
    worker_at(state, &change.on)?;
    let boot = model::device::Kind::Block(model::BlockDevice {
        name: String::from(BOOT_BLOCK),
        disk: start.disk,
        mount_at: None,
    });
    let shape = model::Shape {
        cpus: start.cpus,
        memory: start.memory,
        most: start.most,
        kind: start.kind as i32,
        devices: std::iter::once(boot)
            .chain(devices)
            .map(|kind| model::Device { kind: Some(kind) })
            .collect(),
    };
    let by = match &start.from {
        Some(point) => inherited(by, &point.labels, &point.tags),
        None => by,
    };
    let mut machine = proto::Placed {
        id: change.id,
        shape: Some(shape),
        inside: start.inside,
        idle: change.idle,
        on: Some(change.on),
        phase: Phase::Stopped as i32,
        wanted: Phase::Running as i32,
        made: change.made,
        from: start.from.as_ref().map(|point| point.id.clone()),
        ..Default::default()
    };
    described(&mut machine, by);
    state.machines.push(machine.clone());
    Ok(Answer::of(&machine))
}

fn wrong_phase(phase: Phase) -> Refusal {
    model::WrongPhase {
        phase: phase as i32,
    }
    .into()
}

fn remove_machine(state: &mut proto::State, change: proto::RemoveMachine) -> Applied {
    let at = machine_at(state, &change.machine)?;
    let machine = &state.machines[at];
    let settled = machine.phase == machine.wanted || worker_gone(state, machine.on.as_deref());
    if !matches!(machine.wanted(), Phase::Stopped | Phase::Hibernated) || !settled {
        return Err(wrong_phase(machine.wanted()));
    }
    state.machines.remove(at);
    state
        .regions
        .retain(|region| region.machine != change.machine);
    public::forget_machine(state, &change.machine);
    settle_drains(state);
    Ok(removed(change.machine))
}

fn worker_gone(state: &proto::State, on: Option<&str>) -> bool {
    let Some(on) = on else { return false };
    !state.members.iter().any(|member| {
        matches!(
            member.node.as_ref().and_then(|node| node.kind.as_ref()),
            Some(proto::learner::Kind::Worker(worker)) if worker.name == on
        ) && member.health() == proto::Health::Alive
    })
}

fn wanted(machine: &proto::Placed) -> Answer {
    Answer::of(&proto::Wanted {
        machine: machine.id.clone(),
        wanted: machine.wanted,
    })
}

fn want(state: &mut proto::State, id: &str, from: &[Phase], to: Phase) -> Applied {
    let at = machine_at(state, id)?;
    let machine = &mut state.machines[at];
    if !from.contains(&machine.wanted()) {
        return Err(wrong_phase(machine.wanted()));
    }
    machine.set_wanted(to);
    Ok(wanted(machine))
}

fn wake(state: &mut proto::State, change: proto::WakeMachine) -> Applied {
    let at = machine_at(state, &change.machine)?;
    if state.machines[at].wanted() != Phase::Hibernated {
        return Err(wrong_phase(state.machines[at].wanted()));
    }
    worker_at(state, &change.on)?;
    let machine = &mut state.machines[at];
    machine.set_wanted(Phase::Running);
    machine.on = Some(change.on);
    Ok(wanted(machine))
}

fn running(machine: &proto::Placed) -> Result<(), Refusal> {
    if machine.wanted() != Phase::Running {
        return Err(wrong_phase(machine.wanted()));
    }
    Ok(())
}

fn move_machine(state: &mut proto::State, change: proto::MoveMachine) -> Applied {
    let at = machine_at(state, &change.machine)?;
    running(&state.machines[at])?;
    worker_at(state, &change.to)?;
    state.machines[at].on = Some(change.to);
    settle_drains(state);
    Ok(Answer::of(&state.machines[at]))
}

fn resize(state: &mut proto::State, change: proto::ResizeMachine) -> Applied {
    let at = machine_at(state, &change.machine)?;
    let machine = &state.machines[at];
    running(machine)?;
    let shape = machine.shape.clone().unwrap_or_default();
    let most = shape.most.unwrap_or(model::Most {
        cpus: shape.cpus,
        memory: shape.memory,
    });
    let cpus = change.cpus.unwrap_or(shape.cpus);
    let memory = change.memory.unwrap_or(shape.memory);
    if cpus > most.cpus || memory > most.memory {
        return Err(model::OverMost { most: Some(most) }.into());
    }
    let machine = &mut state.machines[at];
    let shape = machine.shape.get_or_insert_with(Default::default);
    shape.cpus = cpus;
    shape.memory = memory;
    Ok(Answer::of(machine))
}

fn pluggable(machine: &proto::Placed) -> Result<(), Refusal> {
    if machine.wanted() == Phase::Hibernated || machine.phase() == Phase::Hibernated {
        return Err(wrong_phase(Phase::Hibernated));
    }
    Ok(())
}

fn plug(state: &mut proto::State, change: proto::PlugDevice) -> Applied {
    let at = machine_at(state, &change.machine)?;
    let machine = &state.machines[at];
    pluggable(machine)?;
    let device = change.device.unwrap_or_default();
    let name = match &device.kind {
        Some(proto::new_device::Kind::Block(block)) => block.name.clone(),
        Some(proto::new_device::Kind::Net(net)) => net.name.clone(),
        None => return Err(malformed("the device's kind")),
    };
    if devices(machine.shape.as_ref()).any(|kind| device_name(kind) == name) {
        return Err(model::NameInUse { name }.into());
    }
    let kind = placed_device(
        state,
        device,
        &change.machine,
        &mut HashSet::new(),
        &mut HashSet::new(),
    )?;
    let machine = &mut state.machines[at];
    machine
        .shape
        .get_or_insert_with(Default::default)
        .devices
        .push(model::Device { kind: Some(kind) });
    Ok(Answer::of(machine))
}

fn unplug(state: &mut proto::State, change: proto::UnplugDevice) -> Applied {
    let at = machine_at(state, &change.machine)?;
    let machine = &mut state.machines[at];
    pluggable(machine)?;
    if change.name == BOOT_BLOCK {
        return Err(model::BootBlockStays { block: change.name }.into());
    }
    let shape = machine.shape.get_or_insert_with(Default::default);
    let Some(position) = shape.devices.iter().position(|device| {
        device
            .kind
            .as_ref()
            .is_some_and(|kind| device_name(kind) == change.name)
    }) else {
        return Err(model::NoSuchDevice { name: change.name }.into());
    };
    shape.devices.remove(position);
    Ok(Answer::of(machine))
}

fn egress(state: &mut proto::State, change: proto::SetEgress) -> Applied {
    let at = machine_at(state, &change.machine)?;
    let machine = &mut state.machines[at];
    let net = machine
        .shape
        .iter_mut()
        .flat_map(|shape| shape.devices.iter_mut())
        .find_map(|device| match device.kind.as_mut() {
            Some(model::device::Kind::Net(net)) if net.name == change.net => Some(net),
            _ => None,
        });
    let Some(net) = net else {
        return Err(model::NoSuchDevice { name: change.net }.into());
    };
    net.egress = Some(change.egress.unwrap_or_default());
    Ok(Answer::of(machine))
}

fn inside_of(state: &proto::State, at: usize) -> Result<(), Refusal> {
    let machine = &state.machines[at];
    if machine.shape.as_ref().map(model::Shape::kind) == Some(Kind::Efi) {
        return Err(model::NoInit {
            machine: machine.id.clone(),
        }
        .into());
    }
    Ok(())
}

fn boot_says(state: &proto::State, machine: &proto::Placed) -> Option<model::ImageSays> {
    let boot = blocks(machine.shape.as_ref()).find(|block| block.name == BOOT_BLOCK)?;
    state
        .disks
        .iter()
        .find(|disk| disk.id == boot.disk)?
        .says
        .clone()
}

fn environment(state: &mut proto::State, change: proto::SetEnvironment) -> Applied {
    let at = machine_at(state, &change.machine)?;
    inside_of(state, at)?;
    let environment = change.environment.unwrap_or_default();
    environment_refers(state, &environment)?;
    let says = boot_says(state, &state.machines[at]);
    let machine = &mut state.machines[at];
    machine
        .inside
        .get_or_insert_with(Default::default)
        .environment = Some(with_image(environment, says.as_ref()));
    Ok(Answer::of(machine))
}

fn services(state: &mut proto::State, change: proto::SetServices) -> Applied {
    let at = machine_at(state, &change.machine)?;
    inside_of(state, at)?;
    let machine = &mut state.machines[at];
    machine.inside.get_or_insert_with(Default::default).services = change.services;
    Ok(Answer::of(machine))
}

fn capture(state: &mut proto::State, change: proto::CaptureMachine) -> Applied {
    let by = change.described.unwrap_or_default();
    within_limits(&by)?;
    let at = machine_at(state, &change.machine)?;
    let machine = state.machines[at].clone();
    if !matches!(
        machine.wanted(),
        Phase::Running | Phase::Paused | Phase::Hibernated
    ) {
        return Err(wrong_phase(machine.wanted()));
    }
    fresh_id(state, &change.point)?;
    let blocks: Vec<model::BlockDevice> = blocks(machine.shape.as_ref()).cloned().collect();
    let mut new = HashSet::new();
    for block in &blocks {
        let Some(captured) = change.disks.iter().find(|disk| disk.name == block.name) else {
            return Err(malformed("a disk for every block of the machine"));
        };
        fresh_id(state, &captured.disk)?;
        given(&captured.live, "the disk's new live layer")?;
        if !new.insert(captured.disk.clone()) {
            return Err(malformed("a new id that nothing has"));
        }
    }
    if change.disks.len() != blocks.len() {
        return Err(malformed(
            "a disk for every block of the machine and no more",
        ));
    }
    let mut disks = Vec::with_capacity(blocks.len());
    for block in &blocks {
        let Some(captured) = change.disks.iter().find(|disk| disk.name == block.name) else {
            continue;
        };
        let source = state
            .disks
            .iter()
            .find(|disk| disk.id == block.disk)
            .cloned()
            .unwrap_or_default();
        let chain = frozen_layers(state, &block.disk, &captured.live);
        let disk = model::Disk {
            id: captured.disk.clone(),
            size: source.size,
            ready: true,
            frozen: true,
            says: source.says,
            made: change.made,
            ..Default::default()
        };
        new_disk(state, disk, model::Described::default(), chain);
        disks.push(model::PointDisk {
            name: block.name.clone(),
            disk: captured.disk.clone(),
        });
    }
    let mut point = model::Point {
        id: change.point,
        of: machine.id.clone(),
        shape: machine.shape.clone(),
        disks,
        ready: false,
        made: change.made,
        ..Default::default()
    };
    described(&mut point, inherited(by, &machine.labels, &machine.tags));
    state.points.push(point.clone());
    Ok(Answer::of(&point))
}

fn remove_point(state: &mut proto::State, change: proto::RemovePoint) -> Applied {
    let at = point_at(state, &change.point)?;
    let point = state.points.remove(at);
    let mut layers = vec![proto::StoredLayerName {
        name: Some(proto::stored_layer_name::Name::State(point.id.clone())),
    }];
    for taken in state.taken.iter().filter(|taken| taken.point == point.id) {
        for region in taken.taken.iter().flat_map(|made| &made.memory) {
            layers.extend(region.layers.iter().map(|layer| memory_layer(layer)));
        }
    }
    for disk in &point.disks {
        if let Some(volume) = volume_at(state, &disk.disk) {
            layers.extend(
                state.volumes[volume]
                    .chain
                    .iter()
                    .map(|layer| disk_layer(&layer.layer)),
            );
        }
    }
    let frozen: HashSet<&str> = point.disks.iter().map(|disk| disk.disk.as_str()).collect();
    state
        .disks
        .retain(|disk| !frozen.contains(disk.id.as_str()));
    state
        .volumes
        .retain(|volume| !frozen.contains(volume.name.as_str()));
    state.taken.retain(|taken| taken.point != point.id);
    pool::release(state, &layers, pool::Release::Sealed);
    Ok(removed(point.id))
}

fn refers_to_secret(state: &proto::State, secret: &model::SecretRef) -> bool {
    state.machines.iter().any(|machine| {
        let Some(environment) = machine.inside.as_ref().and_then(|inside| inside.environment.as_ref()) else {
            return false;
        };
        environment.env.values().any(|value| {
            matches!(&value.env_value, Some(model::env_value::EnvValue::Secret(named)) if named == secret)
        }) || environment.files.iter().any(|file| file.secret.as_ref() == Some(secret))
    })
}

fn refers_to_store(state: &proto::State, store: &model::SecretStore) -> bool {
    let named = |name: &String| model::SecretRef {
        store: store.id.clone(),
        name: name.clone(),
    };
    store
        .secrets
        .iter()
        .any(|name| refers_to_secret(state, &named(name)))
        || state.machines.iter().any(|machine| {
            machine
                .inside
                .as_ref()
                .and_then(|inside| inside.environment.as_ref())
                .is_some_and(|environment| environment.env_from.contains(&store.id))
        })
}

fn store_mut(kept: &mut proto::KeptStore) -> &mut model::SecretStore {
    kept.store.get_or_insert_with(Default::default)
}

fn store_of(kept: &proto::KeptStore) -> model::SecretStore {
    kept.store.clone().unwrap_or_default()
}

fn key_mut(kept: &mut proto::KeptKey) -> &mut proto::ApiKey {
    kept.key.get_or_insert_with(Default::default)
}

fn names(sealed: &HashMap<String, Vec<u8>>) -> Vec<String> {
    let mut names: Vec<String> = sealed.keys().cloned().collect();
    names.sort();
    names
}

fn create_store(state: &mut proto::State, change: proto::CreateStore) -> Applied {
    let by = change.described.unwrap_or_default();
    within_limits(&by)?;
    fresh_id(state, &change.id)?;
    let mut store = model::SecretStore {
        id: change.id,
        secrets: names(&change.sealed),
        made: change.made,
        ..Default::default()
    };
    described(&mut store, by);
    let answer = Answer::of(&store);
    state.stores.push(proto::KeptStore {
        store: Some(store),
        sealed: change.sealed,
    });
    Ok(answer)
}

fn set_secret(state: &mut proto::State, change: proto::SetSecret) -> Applied {
    let Some(secret) = change.secret else {
        return Err(malformed("the secret"));
    };
    given(&secret.name, "the secret's name")?;
    let at = store_at(state, &secret.store)?;
    let kept = &mut state.stores[at];
    kept.sealed.insert(secret.name.clone(), change.sealed);
    let store = store_mut(kept);
    if !store.secrets.contains(&secret.name) {
        store.secrets.push(secret.name);
        store.secrets.sort();
    }
    Ok(Answer::of(store))
}

fn set_all_secrets(state: &mut proto::State, change: proto::SetAllSecrets) -> Applied {
    let at = store_at(state, &change.store)?;
    let kept = names(&change.sealed);
    let before = store_of(&state.stores[at]);
    if let Some(name) = before
        .secrets
        .iter()
        .filter(|name| !kept.contains(name))
        .find(|name| {
            refers_to_secret(
                state,
                &model::SecretRef {
                    store: change.store.clone(),
                    name: (*name).clone(),
                },
            )
        })
    {
        return Err(model::SecretInUse {
            secret: Some(model::SecretRef {
                store: change.store,
                name: name.clone(),
            }),
        }
        .into());
    }
    let store = &mut state.stores[at];
    store.sealed = change.sealed;
    let store = store_mut(store);
    store.secrets = kept;
    Ok(Answer::of(store))
}

fn remove_secret(state: &mut proto::State, change: proto::RemoveSecret) -> Applied {
    let Some(secret) = change.secret else {
        return Err(malformed("the secret"));
    };
    secret_exists(state, &secret)?;
    if refers_to_secret(state, &secret) {
        return Err(model::SecretInUse {
            secret: Some(secret),
        }
        .into());
    }
    let at = store_at(state, &secret.store)?;
    let kept = &mut state.stores[at];
    kept.sealed.remove(&secret.name);
    let store = store_mut(kept);
    store.secrets.retain(|name| *name != secret.name);
    Ok(Answer::of(store))
}

fn remove_store(state: &mut proto::State, change: proto::RemoveStore) -> Applied {
    let at = store_at(state, &change.store)?;
    if refers_to_store(state, &store_of(&state.stores[at])) {
        return Err(model::StoreInUse {
            store: change.store,
        }
        .into());
    }
    state.stores.remove(at);
    Ok(removed(change.store))
}

fn create_key(state: &mut proto::State, change: proto::CreateKey) -> Applied {
    let by = change.described.unwrap_or_default();
    within_limits(&by)?;
    fresh_id(state, &change.id)?;
    given(&change.of, "the person the key is of")?;
    let mut key = proto::ApiKey {
        id: change.id,
        of: change.of,
        made: change.made,
        expires: change.expires,
        ..Default::default()
    };
    described(&mut key, by);
    let answer = Answer::of(&key);
    state.keys.push(proto::KeptKey {
        key: Some(key),
        hash: change.hash,
    });
    Ok(answer)
}

fn start_session(state: &mut proto::State, change: proto::StartSession) -> Applied {
    if change.hash.is_empty() {
        return Err(malformed("the session's hash"));
    }
    let Some(person) = change.person else {
        return Err(malformed("the person the session is of"));
    };
    let answer = Answer::of(&proto::Started {
        person: Some(person.clone()),
        until: change.until,
    });
    state.sessions.retain(|session| session.hash != change.hash);
    state.sessions.push(proto::KeptSession {
        person: Some(person),
        hash: change.hash,
        until: change.until,
    });
    Ok(answer)
}

fn noted() -> Applied {
    Ok(Answer::of(&proto::Noted {}))
}

fn reported(state: &mut proto::State, reported: proto::Reported) -> Applied {
    match reported.reported {
        Some(Reported::Transition(transition)) => transitioned(state, transition),
        Some(Reported::Granted(granted)) => {
            let (Some(segment), Some(layer)) = (granted.granted, granted.to) else {
                return Err(malformed("the segment and the layer it is granted to"));
            };
            given(&granted.by, "the worker the segment is granted to")?;
            if let Some(known) = state
                .segments
                .iter()
                .find(|known| known.on == segment.on && known.at == segment.at)
                && !matches!(known.r#use, None | Some(proto::segment::Use::Free(_)))
            {
                return Err(segment_taken(known));
            }
            if let Some(point) = point_state(&layer)
                && !pool::point_known(state, point)
            {
                return Err(model::NoSuchPoint {
                    point: String::from(point),
                }
                .into());
            }
            let held = proto::segment::Use::Held(proto::segment::Held {
                by: granted.by,
                layer: Some(layer.clone()),
            });
            if point_state(&layer).is_none() {
                stored(state, layer);
            }
            match state
                .segments
                .iter_mut()
                .find(|known| known.on == segment.on && known.at == segment.at)
            {
                Some(known) => known.r#use = Some(held),
                None => state.segments.push(proto::Segment {
                    r#use: Some(held),
                    ..segment
                }),
            }
            noted()
        }
        Some(Reported::Whole(layer)) => {
            let segments = pool::has_segments(state, &layer);
            if let Some(point) = point_state(&layer)
                && !pool::point_known(state, point)
            {
                if !segments {
                    return Err(model::NoSuchPoint {
                        point: String::from(point),
                    }
                    .into());
                }
                pool::free(state, &layer, pool::Release::HeldToo);
                return noted();
            }
            if !segments {
                return Err(malformed("a layer that has segments granted to it"));
            }
            if point_state(&layer).is_none() {
                stored(state, layer.clone()).whole = true;
            }
            for segment in &mut state.segments {
                if let Some(proto::segment::Use::Held(held)) = &segment.r#use
                    && held.layer.as_ref() == Some(&layer)
                {
                    segment.r#use = Some(proto::segment::Use::Sealed(proto::segment::Sealed {
                        layer: Some(layer.clone()),
                    }));
                }
            }
            match point_state(&layer) {
                Some(point) => kept(state, String::from(point)),
                None => {
                    settle_points(state);
                    noted()
                }
            }
        }
        Some(Reported::Frozen(frozen)) => {
            given(&frozen.live, "the volume's new live layer")?;
            let Some(at) = volume_at(state, &frozen.frozen) else {
                return Err(model::NoSuchDisk {
                    disk: frozen.frozen,
                }
                .into());
            };
            freeze(&mut state.volumes[at], &frozen.live);
            stored(state, disk_layer(&frozen.live));
            noted()
        }
        Some(Reported::Here(here)) => {
            let layer = stored(state, memory_layer(&here.here));
            if !layer.here.contains(&here.on) {
                layer.here.push(here.on);
            }
            noted()
        }
        Some(Reported::Gone(gone)) => {
            let layer = memory_layer(&gone.gone);
            if let Some(known) = state
                .layers
                .iter_mut()
                .find(|known| known.layer.as_ref() == Some(&layer))
            {
                known.here.retain(|node| *node != gone.on);
            }
            noted()
        }
        Some(Reported::Kept(point)) => kept(state, point),
        Some(Reported::Ready(ready)) => images::disk_ready(state, ready),
        Some(Reported::Failed(failed)) => images::disk_failed(state, failed),
        Some(Reported::Resolved(resolved)) => images::resolved(state, resolved),
        Some(Reported::Unreadable(unreadable)) => images::unreadable(state, unreadable),
        Some(Reported::Taken(taken)) => {
            given(&taken.point, "the point that was taken")?;
            let of = taken
                .of
                .ok_or_else(|| malformed("what the point is made of"))?;
            match state
                .taken
                .iter_mut()
                .find(|known| known.point == taken.point)
            {
                Some(known) => known.taken = Some(of),
                None => state.taken.push(proto::PointTaken {
                    point: taken.point.clone(),
                    taken: Some(of),
                    kept: false,
                }),
            }
            let hidden = !state.points.iter().any(|point| point.id == taken.point);
            if hidden
                && let Some(machine) = state
                    .machines
                    .iter_mut()
                    .find(|machine| machine.wanted() == Phase::Hibernated && machine.from.is_none())
            {
                machine.from = Some(taken.point);
            }
            settle_points(state);
            noted()
        }
        Some(Reported::Regions(regions)) => {
            machine_at(state, &regions.machine)?;
            state
                .regions
                .retain(|region| region.machine != regions.machine);
            state
                .regions
                .extend(regions.are.into_iter().map(|region| proto::MachineRegion {
                    machine: regions.machine.clone(),
                    at: region.at,
                    size: region.size,
                    layers: region.layers,
                }));
            noted()
        }
        Some(Reported::Ended(ended)) => {
            let at = machine_at(state, &ended.machine)?;
            let machine = &mut state.machines[at];
            machine.ended = match ended.how {
                Some(proto::ended::How::Code(code)) => Some(proto::placed::Ended::Code(code)),
                Some(proto::ended::How::Signal(signal)) => {
                    Some(proto::placed::Ended::Signal(signal))
                }
                None => return Err(malformed("how the command ended")),
            };
            machine.set_wanted(Phase::Stopped);
            Ok(Answer::of(&*machine))
        }
        None => Err(malformed("what was reported")),
    }
}

fn segment_taken(segment: &proto::Segment) -> Refusal {
    proto::SegmentTaken {
        on: segment.on.clone(),
        at: segment.at,
    }
    .into()
}

fn kept(state: &mut proto::State, point: String) -> Applied {
    if !pool::point_known(state, &point) {
        return Err(model::NoSuchPoint { point }.into());
    }
    let layer = proto::StoredLayerName {
        name: Some(proto::stored_layer_name::Name::State(point.clone())),
    };
    if !pool::has_segments(state, &layer) {
        return Err(malformed("a point whose state has segments granted to it"));
    }
    if let Some(taken) = state.taken.iter_mut().find(|taken| taken.point == point) {
        taken.kept = true;
    }
    if let Some(known) = state.points.iter_mut().find(|known| known.id == point) {
        known.ready = true;
    }
    settle_points(state);
    noted()
}

fn settle_points(state: &mut proto::State) {
    let whole: HashSet<String> = state
        .layers
        .iter()
        .filter(|layer| layer.whole)
        .filter_map(|layer| match layer.layer.as_ref()?.name.as_ref()? {
            proto::stored_layer_name::Name::Memory(name) => Some(name.clone()),
            proto::stored_layer_name::Name::Disk(_) | proto::stored_layer_name::Name::State(_) => {
                None
            }
        })
        .collect();
    for taken in &state.taken {
        let ready = taken.kept
            && taken.taken.as_ref().is_none_or(|made| {
                made.memory
                    .iter()
                    .flat_map(|region| region.layers.iter())
                    .all(|layer| whole.contains(layer))
            });
        if let Some(point) = state
            .points
            .iter_mut()
            .find(|point| point.id == taken.point)
        {
            point.ready = ready;
        }
    }
}

fn transitioned(state: &mut proto::State, transition: proto::Transition) -> Applied {
    let at = machine_at(state, &transition.machine)?;
    let to = transition.to();
    let machine = &mut state.machines[at];
    if machine.phase == machine.wanted {
        machine.set_wanted(to);
    }
    machine.set_phase(to);
    if to == Phase::Hibernated {
        machine.on = None;
    }
    if to == Phase::Running && machine.wanted() == Phase::Running {
        machine.from = None;
    }
    let open = match to {
        Phase::Running | Phase::Paused => machine.on.clone(),
        Phase::Stopped | Phase::Hibernated => None,
    };
    let disks: HashSet<String> = blocks(machine.shape.as_ref())
        .map(|block| block.disk.clone())
        .collect();
    let answer = Answer::of(&*machine);
    for volume in &mut state.volumes {
        if disks.contains(&volume.name) {
            volume.open.clone_from(&open);
        }
    }
    if matches!(to, Phase::Stopped | Phase::Hibernated) {
        state
            .regions
            .retain(|region| region.machine != transition.machine);
    }
    settle_drains(state);
    Ok(answer)
}

mod images;
mod pool;
mod public;

pub use public::proof_name;

pub use public::{Block, covers, dns_name, under};

#[cfg(test)]
mod tests {
    use super::*;

    fn change(change: Change) -> proto::Change {
        proto::Change {
            change: Some(change),
        }
    }

    fn done<M: Message + Default>(outcome: Outcome) -> M {
        match outcome {
            Outcome::Done(answer) => answer.decode().unwrap(),
            Outcome::Refused(refusal) => panic!("refused: {refusal:?}"),
        }
    }

    fn refused(outcome: Outcome) -> Refusal {
        match outcome {
            Outcome::Done(answer) => panic!("done: {answer:?}"),
            Outcome::Refused(refusal) => refusal,
        }
    }

    fn named(name: &str) -> Option<model::Described> {
        Some(model::Described {
            name: Some(String::from(name)),
            ..Default::default()
        })
    }

    fn cluster() -> proto::State {
        let mut state = proto::State::default();
        done::<proto::Member>(apply(
            &mut state,
            change(Change::Join(proto::JoinNode {
                name: String::from("w1"),
                at: String::from("10.0.0.1"),
                kind: proto::NodeKind::Worker as i32,
            })),
        ));
        done::<model::Network>(apply(
            &mut state,
            change(Change::CreateNetwork(proto::CreateNetwork {
                id: String::from("n1"),
                made: None,
                described: named("lan"),
            })),
        ));
        done::<model::Disk>(apply(
            &mut state,
            change(Change::CreateDisk(proto::CreateDisk {
                id: String::from("d1"),
                made: None,
                size: 1 << 30,
                described: named("root"),
                live: String::from("l1"),
                base: String::from("base"),
            })),
        ));
        done::<model::Disk>(apply(
            &mut state,
            change(Change::Reported(proto::Reported {
                reported: Some(Reported::Ready(proto::ReadyDisk {
                    disk: String::from("d1"),
                    size: 0,
                    says: None,
                })),
            })),
        ));
        state
    }

    fn efi_machine(id: &str, disk: &str, address: &str) -> proto::Change {
        change(Change::CreateMachine(proto::CreateMachine {
            id: String::from(id),
            made: None,
            start: Some(model::Start {
                from: Some(model::start::From::Efi(model::FromEfi {
                    disk: String::from(disk),
                    size: Some(model::Size {
                        cpus: 2,
                        memory: 1 << 30,
                        most: None,
                    }),
                })),
            }),
            described: named("vm"),
            devices: vec![proto::NewDevice {
                kind: Some(proto::new_device::Kind::Net(proto::NewNet {
                    name: String::from("eth0"),
                    network: String::from("n1"),
                    address: String::from(address),
                    egress: None,
                })),
            }],
            on: String::from("w1"),
            idle: None,
        }))
    }

    fn transition(state: &mut proto::State, machine: &str, to: Phase) {
        done::<proto::Placed>(apply(
            state,
            change(Change::Reported(proto::Reported {
                reported: Some(Reported::Transition(proto::Transition {
                    machine: String::from(machine),
                    to: to as i32,
                })),
            })),
        ));
    }

    #[test]
    fn a_created_machine_is_stopped_wanted_running_on_its_worker() {
        let mut state = cluster();
        let placed: proto::Placed = done(apply(&mut state, efi_machine("m1", "d1", "10.1.0.2")));
        assert_eq!(placed.phase(), Phase::Stopped);
        assert_eq!(placed.wanted(), Phase::Running);
        assert_eq!(placed.on.as_deref(), Some("w1"));
        assert_eq!(placed.name, "vm");
        assert_eq!(blocks(placed.shape.as_ref()).count(), 1);
        assert_eq!(state.machines, vec![placed]);
    }

    #[test]
    fn a_refused_change_leaves_the_state_as_it_was() {
        let mut state = cluster();
        done::<proto::Placed>(apply(&mut state, efi_machine("m1", "d1", "10.1.0.2")));
        let before = state.clone();
        let refusal = refused(apply(
            &mut state,
            change(Change::RemoveDisk(proto::RemoveDisk {
                disk: String::from("d1"),
            })),
        ));
        assert_eq!(refusal.code(), tonic::Code::FailedPrecondition);
        assert_eq!(refusal.detail_type, "virtax.machine.DiskInUse");
        let detail: model::DiskInUse = refusal.decode().unwrap();
        assert_eq!(detail.machine, "m1");
        assert_eq!(state, before);
    }

    #[test]
    fn an_address_is_held_by_one_net() {
        let mut state = cluster();
        done::<model::Disk>(apply(
            &mut state,
            change(Change::CreateDisk(proto::CreateDisk {
                id: String::from("d2"),
                made: None,
                size: 1,
                described: None,
                live: String::from("l2"),
                base: String::from("base"),
            })),
        ));
        apply(
            &mut state,
            change(Change::Reported(proto::Reported {
                reported: Some(Reported::Ready(proto::ReadyDisk {
                    disk: String::from("d2"),
                    size: 0,
                    says: None,
                })),
            })),
        );
        done::<proto::Placed>(apply(&mut state, efi_machine("m1", "d1", "10.1.0.2")));
        let before = state.clone();
        let refusal = refused(apply(&mut state, efi_machine("m2", "d2", "10.1.0.2")));
        assert_eq!(refusal.detail_type, "virtax.machine.AddressTaken");
        assert_eq!(state, before);
    }

    #[test]
    fn a_disk_not_ready_cannot_be_a_block() {
        let mut state = cluster();
        apply(
            &mut state,
            change(Change::CreateDisk(proto::CreateDisk {
                id: String::from("d2"),
                made: None,
                size: 1,
                described: None,
                live: String::from("l2"),
                base: String::from("base"),
            })),
        );
        let refusal = refused(apply(&mut state, efi_machine("m1", "d2", "10.1.0.2")));
        assert_eq!(refusal.detail_type, "virtax.machine.NotReady");
    }

    #[test]
    fn wanted_phases_follow_the_operations() {
        let mut state = cluster();
        done::<proto::Placed>(apply(&mut state, efi_machine("m1", "d1", "10.1.0.2")));
        let machine = || String::from("m1");
        let pause = |state: &mut proto::State| {
            apply(
                state,
                change(Change::PauseMachine(proto::PauseMachine {
                    machine: machine(),
                })),
            )
        };
        let wanted: proto::Wanted = done(pause(&mut state));
        assert_eq!(wanted.wanted(), Phase::Paused);
        let refusal = refused(pause(&mut state));
        assert_eq!(refusal.detail_type, "virtax.machine.WrongPhase");
        let wanted: proto::Wanted = done(apply(
            &mut state,
            change(Change::ResumeMachine(proto::ResumeMachine {
                machine: machine(),
            })),
        ));
        assert_eq!(wanted.wanted(), Phase::Running);
        transition(&mut state, "m1", Phase::Running);
        let wanted: proto::Wanted = done(apply(
            &mut state,
            change(Change::HibernateMachine(proto::HibernateMachine {
                machine: machine(),
            })),
        ));
        assert_eq!(wanted.wanted(), Phase::Hibernated);
        transition(&mut state, "m1", Phase::Hibernated);
        assert_eq!(state.machines[0].on, None);
        let wanted: proto::Wanted = done(apply(
            &mut state,
            change(Change::WakeMachine(proto::WakeMachine {
                machine: machine(),
                on: String::from("w1"),
            })),
        ));
        assert_eq!(wanted.wanted(), Phase::Running);
        assert_eq!(state.machines[0].on.as_deref(), Some("w1"));
    }

    #[test]
    fn a_machine_that_stops_by_itself_is_wanted_stopped() {
        let mut state = cluster();
        done::<proto::Placed>(apply(&mut state, efi_machine("m1", "d1", "10.1.0.2")));
        transition(&mut state, "m1", Phase::Running);
        assert_eq!(state.volumes[0].open.as_deref(), Some("w1"));
        transition(&mut state, "m1", Phase::Stopped);
        assert_eq!(state.machines[0].wanted(), Phase::Stopped);
        assert_eq!(state.volumes[0].open, None);
    }

    #[test]
    fn a_machine_is_removed_once_stopped_and_its_disk_stays() {
        let mut state = cluster();
        done::<proto::Placed>(apply(&mut state, efi_machine("m1", "d1", "10.1.0.2")));
        let remove = |state: &mut proto::State| {
            apply(
                state,
                change(Change::RemoveMachine(proto::RemoveMachine {
                    machine: String::from("m1"),
                })),
            )
        };
        assert_eq!(
            refused(remove(&mut state)).detail_type,
            "virtax.machine.WrongPhase"
        );
        transition(&mut state, "m1", Phase::Running);
        apply(
            &mut state,
            change(Change::StopMachine(proto::StopMachine {
                machine: String::from("m1"),
                force: false,
                grace: 10,
            })),
        );
        transition(&mut state, "m1", Phase::Stopped);
        let gone: proto::Removed = done(remove(&mut state));
        assert_eq!(gone.removed, "m1");
        assert!(state.machines.is_empty());
        assert_eq!(state.disks.len(), 1);
        let gone: proto::Removed = done(apply(
            &mut state,
            change(Change::RemoveNetwork(proto::RemoveNetwork {
                network: String::from("n1"),
            })),
        ));
        assert_eq!(gone.removed, "n1");
    }

    #[test]
    fn a_network_with_nets_on_it_stays() {
        let mut state = cluster();
        done::<proto::Placed>(apply(&mut state, efi_machine("m1", "d1", "10.1.0.2")));
        let refusal = refused(apply(
            &mut state,
            change(Change::RemoveNetwork(proto::RemoveNetwork {
                network: String::from("n1"),
            })),
        ));
        assert_eq!(refusal.detail_type, "virtax.machine.NetworkInUse");
    }

    #[test]
    fn a_copy_shares_the_frozen_layers_and_takes_the_labels() {
        let mut state = cluster();
        apply(
            &mut state,
            change(Change::UpdateDisk(proto::UpdateDisk {
                disk: String::from("d1"),
                described: Some(model::Described {
                    labels: Some(model::Labels {
                        labels: HashMap::from([(String::from("env"), String::from("prod"))]),
                    }),
                    ..Default::default()
                }),
            })),
        );
        let copy: model::Disk = done(apply(
            &mut state,
            change(Change::CopyDisk(proto::CopyDisk {
                id: String::from("d2"),
                made: None,
                disk: String::from("d1"),
                described: None,
                live: String::from("l3"),
                source_live: String::from("l2"),
            })),
        ));
        assert_eq!(copy.name, "");
        assert_eq!(copy.labels.get("env").map(String::as_str), Some("prod"));
        let chains: Vec<Vec<&str>> = state
            .volumes
            .iter()
            .map(|volume| {
                volume
                    .chain
                    .iter()
                    .map(|layer| layer.layer.as_str())
                    .collect()
            })
            .collect();
        assert_eq!(
            chains,
            vec![vec!["base", "l1", "l2"], vec!["base", "l1", "l3"]]
        );
        let by = model::Matching {
            labels: HashMap::from([(String::from("env"), String::from("prod"))]),
            ..Default::default()
        };
        let found: Vec<&str> = matching(&state.disks, &by)
            .map(|disk| disk.id.as_str())
            .collect();
        assert_eq!(found, vec!["d1", "d2"]);
    }

    #[test]
    fn a_capture_freezes_the_disks_and_the_point_holds_them() {
        let mut state = cluster();
        done::<proto::Placed>(apply(&mut state, efi_machine("m1", "d1", "10.1.0.2")));
        transition(&mut state, "m1", Phase::Running);
        let point: model::Point = done(apply(
            &mut state,
            change(Change::CaptureMachine(proto::CaptureMachine {
                machine: String::from("m1"),
                point: String::from("p1"),
                made: None,
                described: None,
                disks: vec![proto::CapturedDisk {
                    name: String::from(BOOT_BLOCK),
                    disk: String::from("d9"),
                    live: String::from("l2"),
                }],
            })),
        ));
        assert!(!point.ready);
        assert_eq!(point.disks[0].disk, "d9");
        let frozen = &state.disks[disk_at(&state, "d9").unwrap()];
        assert!(frozen.frozen);
        let refusal = refused(apply(
            &mut state,
            change(Change::RemoveDisk(proto::RemoveDisk {
                disk: String::from("d9"),
            })),
        ));
        assert_eq!(refusal.detail_type, "virtax.machine.DiskHeld");
        let p1 = proto::StoredLayerName {
            name: Some(proto::stored_layer_name::Name::State(String::from("p1"))),
        };
        for unbacked in [
            Reported::Kept(String::from("p1")),
            Reported::Whole(p1.clone()),
        ] {
            let refusal = refused(apply(
                &mut state,
                change(Change::Reported(proto::Reported {
                    reported: Some(unbacked),
                })),
            ));
            assert_eq!(refusal.detail_type, "virtax.cluster.Malformed");
            assert!(!state.points[0].ready);
        }
        done::<proto::Noted>(apply(
            &mut state,
            change(Change::Reported(proto::Reported {
                reported: Some(Reported::Granted(proto::reported::Granted {
                    granted: Some(proto::Segment {
                        on: String::from("pool-a"),
                        at: 0,
                        r#use: None,
                    }),
                    to: Some(p1.clone()),
                    by: String::from("worker-0"),
                })),
            })),
        ));
        done::<proto::Noted>(apply(
            &mut state,
            change(Change::Reported(proto::Reported {
                reported: Some(Reported::Whole(p1.clone())),
            })),
        ));
        assert!(state.points[0].ready);
        assert_eq!(
            state.segments[0].r#use,
            Some(proto::segment::Use::Sealed(proto::segment::Sealed {
                layer: Some(p1.clone()),
            }))
        );
        assert!(
            state
                .layers
                .iter()
                .all(|layer| layer.layer.as_ref() != Some(&p1))
        );
        done::<proto::Removed>(apply(
            &mut state,
            change(Change::RemovePoint(proto::RemovePoint {
                point: String::from("p1"),
            })),
        ));
        assert!(disk_at(&state, "d9").is_err());
        assert_eq!(
            state.segments[0].r#use,
            Some(proto::segment::Use::Free(proto::segment::Free {}))
        );
        let refusal = refused(apply(
            &mut state,
            change(Change::Reported(proto::Reported {
                reported: Some(Reported::Granted(proto::reported::Granted {
                    granted: Some(proto::Segment {
                        on: String::from("pool-a"),
                        at: 1,
                        r#use: None,
                    }),
                    to: Some(p1.clone()),
                    by: String::from("worker-0"),
                })),
            })),
        ));
        assert_eq!(refusal.detail_type, "virtax.machine.NoSuchPoint");
    }

    fn segment(at: u64) -> proto::Segment {
        proto::Segment {
            on: String::from("pool-a"),
            at,
            r#use: None,
        }
    }

    fn grant(state: &mut proto::State, at: u64, to: &proto::StoredLayerName) {
        done::<proto::Noted>(report(
            state,
            Reported::Granted(proto::reported::Granted {
                granted: Some(segment(at)),
                to: Some(to.clone()),
                by: String::from("worker-0"),
            }),
        ));
    }

    fn use_of(state: &proto::State, at: u64) -> Option<proto::segment::Use> {
        state
            .segments
            .iter()
            .find(|known| known.at == at)
            .and_then(|known| known.r#use.clone())
    }

    fn is_free(state: &proto::State, at: u64) -> bool {
        matches!(use_of(state, at), Some(proto::segment::Use::Free(_)))
    }

    #[test]
    fn a_layer_with_no_segment_is_never_whole() {
        let mut state = cluster();
        let refusal = refused(report(&mut state, Reported::Whole(disk_layer("base"))));
        assert_eq!(refusal.detail_type, "virtax.cluster.Malformed");
        assert!(
            state
                .layers
                .iter()
                .any(|layer| layer.layer == Some(disk_layer("base")) && !layer.whole)
        );
        grant(&mut state, 0, &disk_layer("base"));
        done::<proto::Noted>(report(&mut state, Reported::Whole(disk_layer("base"))));
        assert!(matches!(
            use_of(&state, 0),
            Some(proto::segment::Use::Sealed(_))
        ));
    }

    #[test]
    fn removing_a_disk_frees_the_segments_of_the_layers_only_it_had() {
        let mut state = cluster();
        grant(&mut state, 0, &disk_layer("base"));
        done::<proto::Noted>(report(&mut state, Reported::Whole(disk_layer("base"))));
        grant(&mut state, 1, &disk_layer("l1"));
        done::<model::Disk>(apply(
            &mut state,
            change(Change::CopyDisk(proto::CopyDisk {
                id: String::from("d2"),
                made: None,
                disk: String::from("d1"),
                described: None,
                live: String::from("l3"),
                source_live: String::from("l2"),
            })),
        ));
        grant(&mut state, 2, &disk_layer("l2"));
        for disk in ["d1", "d2"] {
            done::<proto::Removed>(apply(
                &mut state,
                change(Change::RemoveDisk(proto::RemoveDisk {
                    disk: String::from(disk),
                })),
            ));
            let left = disk == "d1";
            assert_eq!(!is_free(&state, 0), left, "base after {disk}");
            assert_eq!(!is_free(&state, 1), left, "l1 after {disk}");
        }
        assert!(is_free(&state, 2));
        assert!(
            state
                .layers
                .iter()
                .all(|layer| layer.layer != Some(disk_layer("base")))
        );
        grant(&mut state, 0, &disk_layer("again"));
    }

    #[test]
    fn a_point_removed_while_its_state_is_kept_frees_it_once_it_is_whole() {
        let mut state = cluster();
        done::<proto::Placed>(apply(&mut state, efi_machine("m1", "d1", "10.1.0.2")));
        transition(&mut state, "m1", Phase::Running);
        done::<model::Point>(apply(
            &mut state,
            change(Change::CaptureMachine(proto::CaptureMachine {
                machine: String::from("m1"),
                point: String::from("p1"),
                made: None,
                described: None,
                disks: vec![proto::CapturedDisk {
                    name: String::from(BOOT_BLOCK),
                    disk: String::from("d9"),
                    live: String::from("l2"),
                }],
            })),
        ));
        let p1 = proto::StoredLayerName {
            name: Some(proto::stored_layer_name::Name::State(String::from("p1"))),
        };
        grant(&mut state, 5, &p1);
        done::<proto::Removed>(apply(
            &mut state,
            change(Change::RemovePoint(proto::RemovePoint {
                point: String::from("p1"),
            })),
        ));
        assert!(matches!(
            use_of(&state, 5),
            Some(proto::segment::Use::Held(_))
        ));
        done::<proto::Noted>(report(&mut state, Reported::Whole(p1.clone())));
        assert!(is_free(&state, 5));
        let refusal = refused(report(&mut state, Reported::Whole(p1)));
        assert_eq!(refusal.detail_type, "virtax.machine.NoSuchPoint");
    }

    fn hold(state: &mut proto::State, node: &str, dns: Option<(&str, &str)>) {
        done::<proto::Noted>(apply(
            state,
            change(Change::HoldAddresses(proto::HoldAddresses {
                node: String::from(node),
                held: Vec::new(),
                dns: dns.map(|(address, name)| proto::Dns {
                    address: String::from(address),
                    name: String::from(name),
                }),
            })),
        ));
    }

    fn records_of<'a>(zone: &'a proto::Zone, name: &str) -> Vec<&'a proto::DnsRecord> {
        zone.records
            .iter()
            .filter(|record| record.name == name)
            .collect()
    }

    #[test]
    fn a_zones_name_servers_are_the_ingress_nodes_listeners() {
        let mut state = proto::State::default();
        hold(
            &mut state,
            "ingress-0",
            Some(("109.94.97.83", "NS1.staging.virtax.dev.")),
        );
        let zone: proto::Zone = done(apply(
            &mut state,
            change(Change::CreateZone(proto::CreateZone {
                id: String::from("z1"),
                made: None,
                domain: String::from("staging.virtax.dev"),
                name_servers: vec![String::from("1.1.1.1")],
                described: None,
            })),
        ));
        assert_eq!(zone.name_servers, ["ns1.staging.virtax.dev"]);
        let records = records_of(&zone, "ns1.staging.virtax.dev");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].kind(), proto::RecordKind::A);
        assert_eq!(records[0].values, ["109.94.97.83"]);
        assert_eq!(records[0].by(), proto::dns_record::By::Cluster);

        hold(
            &mut state,
            "ingress-1",
            Some(("192.0.2.7", "ns2.example.net")),
        );
        assert_eq!(
            state.zones[0].name_servers,
            ["ns1.staging.virtax.dev", "ns2.example.net"]
        );
        assert!(records_of(&state.zones[0], "ns2.example.net").is_empty());

        hold(
            &mut state,
            "ingress-0",
            Some(("109.94.97.84", "ns1.staging.virtax.dev")),
        );
        let records = records_of(&state.zones[0], "ns1.staging.virtax.dev");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].values, ["109.94.97.84"]);

        done::<proto::Member>(apply(
            &mut state,
            change(Change::Join(proto::JoinNode {
                name: String::from("ingress-0"),
                at: String::from("10.0.0.2"),
                kind: proto::NodeKind::Ingress as i32,
            })),
        ));
        done::<proto::Left>(apply(
            &mut state,
            change(Change::Leave(proto::LeaveNode {
                node: String::from("ingress-0"),
            })),
        ));
        assert_eq!(state.zones[0].name_servers, ["ns2.example.net"]);
        assert!(records_of(&state.zones[0], "ns1.staging.virtax.dev").is_empty());

        hold(&mut state, "ingress-1", None);
        assert!(state.zones[0].name_servers.is_empty());
    }

    #[test]
    fn too_long_a_name_is_over_the_limit() {
        let mut state = proto::State::default();
        let refusal = refused(apply(
            &mut state,
            change(Change::CreateNetwork(proto::CreateNetwork {
                id: String::from("n1"),
                made: None,
                described: named(&"x".repeat(LIMITS.name + 1)),
            })),
        ));
        assert_eq!(refusal.code(), tonic::Code::InvalidArgument);
        let detail: model::OverLimit = refusal.decode().unwrap();
        assert_eq!(detail.what(), model::over_limit::What::Name);
        assert!(state.networks.is_empty());
    }

    #[test]
    fn a_worker_drains_once_its_machines_are_gone_and_then_leaves() {
        let mut state = cluster();
        done::<proto::Placed>(apply(&mut state, efi_machine("m1", "d1", "10.1.0.2")));
        let member: proto::Member = done(apply(
            &mut state,
            change(Change::Drain(proto::DrainNode {
                node: String::from("w1"),
            })),
        ));
        assert_eq!(member.membership(), proto::Membership::Draining);
        let leave = |state: &mut proto::State| {
            apply(
                state,
                change(Change::Leave(proto::LeaveNode {
                    node: String::from("w1"),
                })),
            )
        };
        assert_eq!(
            refused(leave(&mut state)).detail_type,
            "virtax.cluster.NotDrained"
        );
        transition(&mut state, "m1", Phase::Running);
        apply(
            &mut state,
            change(Change::HibernateMachine(proto::HibernateMachine {
                machine: String::from("m1"),
            })),
        );
        transition(&mut state, "m1", Phase::Hibernated);
        assert_eq!(state.members[0].membership(), proto::Membership::Drained);
        let left: proto::Left = done(leave(&mut state));
        assert_eq!(left.left, "w1");
    }

    #[test]
    fn a_secret_in_use_stays() {
        let mut state = proto::State::default();
        done::<model::SecretStore>(apply(
            &mut state,
            change(Change::CreateStore(proto::CreateStore {
                id: String::from("s1"),
                made: None,
                sealed: HashMap::from([(String::from("token"), vec![1, 2, 3])]),
                described: None,
            })),
        ));
        let secret = model::SecretRef {
            store: String::from("s1"),
            name: String::from("token"),
        };
        state.machines.push(proto::Placed {
            id: String::from("m1"),
            inside: Some(model::Inside {
                environment: Some(model::Environment {
                    env: HashMap::from([(
                        String::from("TOKEN"),
                        model::EnvValue {
                            env_value: Some(model::env_value::EnvValue::Secret(secret.clone())),
                        },
                    )]),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        });
        let refusal = refused(apply(
            &mut state,
            change(Change::RemoveSecret(proto::RemoveSecret {
                secret: Some(secret.clone()),
            })),
        ));
        assert_eq!(refusal.detail_type, "virtax.machine.SecretInUse");
        let refusal = refused(apply(
            &mut state,
            change(Change::RemoveStore(proto::RemoveStore {
                store: String::from("s1"),
            })),
        ));
        assert_eq!(refusal.detail_type, "virtax.machine.StoreInUse");
        assert_eq!(
            store_of(&state.stores[0]).secrets,
            vec![String::from("token")]
        );
        assert_eq!(
            state.stores[0].sealed.get("token").map(Vec::as_slice),
            Some(&[1, 2, 3][..])
        );
    }

    #[test]
    fn a_key_is_seen_only_by_its_person() {
        let mut state = proto::State::default();
        done::<proto::ApiKey>(apply(
            &mut state,
            change(Change::CreateKey(proto::CreateKey {
                id: String::from("k1"),
                of: String::from("ann"),
                made: None,
                expires: None,
                described: named("ci"),
                hash: vec![9],
            })),
        ));
        let revoke = |state: &mut proto::State, of: &str| {
            apply(
                state,
                change(Change::RevokeKey(proto::RevokeKey {
                    key: String::from("k1"),
                    of: String::from(of),
                })),
            )
        };
        assert_eq!(state.keys[0].hash, vec![9]);
        assert_eq!(
            refused(revoke(&mut state, "bob")).detail_type,
            "virtax.cluster.NoSuchKey"
        );
        let revoked: proto::Revoked = done(revoke(&mut state, "ann"));
        assert_eq!(revoked.revoked, "k1");
        assert!(state.keys.is_empty());
    }

    #[test]
    fn a_disk_from_an_image_is_made_then_ready_and_its_copies_keep_what_it_says() {
        let mut state = proto::State::default();
        let disk: model::Disk = done(apply(
            &mut state,
            change(Change::DiskFromImage(proto::DiskFromImage {
                id: String::from("d1"),
                made: None,
                image: String::from("alpine"),
                credentials: None,
                described: None,
                live: String::from("l1"),
            })),
        ));
        assert!(!disk.ready);
        assert_eq!(state.making.len(), 1);
        let says = model::ImageSays {
            image: String::from("alpine"),
            command: vec![String::from("/bin/sh")],
            ..Default::default()
        };
        let ready: model::Disk = done(apply(
            &mut state,
            change(Change::Reported(proto::Reported {
                reported: Some(Reported::Ready(proto::ReadyDisk {
                    disk: String::from("d1"),
                    size: 4096,
                    says: Some(says.clone()),
                })),
            })),
        ));
        assert!(ready.ready);
        assert_eq!(ready.size, 4096);
        assert_eq!(state.volumes[0].size, 4096);
        assert!(state.making.is_empty());
        let copy: model::Disk = done(apply(
            &mut state,
            change(Change::CopyDisk(proto::CopyDisk {
                id: String::from("d2"),
                made: None,
                disk: String::from("d1"),
                described: None,
                live: String::from("l3"),
                source_live: String::from("l2"),
            })),
        ));
        assert_eq!(copy.says, Some(says));
    }

    const ALPINE: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const ALPINE_LAYER: &str = "image-0123456789abcdef01234567-1";

    fn from_image(state: &mut proto::State, id: &str) -> model::Disk {
        done(apply(
            state,
            change(Change::DiskFromImage(proto::DiskFromImage {
                id: String::from(id),
                made: None,
                image: String::from("alpine:3.20"),
                credentials: None,
                described: None,
                live: format!("{id}-live"),
            })),
        ))
    }

    fn resolve(state: &mut proto::State, disk: &str, digest: &str) -> Outcome {
        report(
            state,
            Reported::Resolved(proto::reported::Resolved {
                disk: String::from(disk),
                digest: String::from(digest),
            }),
        )
    }

    fn made(state: &mut proto::State, disk: &str, says: &model::ImageSays) -> model::Disk {
        done(report(
            state,
            Reported::Ready(proto::ReadyDisk {
                disk: String::from(disk),
                size: 4096,
                says: Some(says.clone()),
            }),
        ))
    }

    fn failed_to_make(state: &mut proto::State, disk: &str) -> model::Disk {
        done(report(
            state,
            Reported::Failed(proto::reported::Failed {
                failed: String::from(disk),
                why: String::from("the registry went away"),
            }),
        ))
    }

    fn disk<'a>(state: &'a proto::State, id: &str) -> &'a model::Disk {
        &state.disks[disk_at(state, id).unwrap()]
    }

    fn chain(state: &proto::State, id: &str) -> Vec<(String, Is)> {
        state.volumes[volume_at(state, id).unwrap()]
            .chain
            .iter()
            .map(|layer| (layer.layer.clone(), layer.is()))
            .collect()
    }

    fn alpine_says() -> model::ImageSays {
        model::ImageSays {
            image: String::from("alpine:3.20"),
            command: vec![String::from("/bin/sh")],
            ..Default::default()
        }
    }

    #[test]
    fn an_image_layer_is_named_by_the_digest_and_made_once_for_every_disk_of_it() {
        let mut state = proto::State::default();
        let first = from_image(&mut state, "d1");
        assert!(!first.ready);
        assert_eq!(chain(&state, "d1"), [(String::from("d1-live"), Is::Live)]);
        from_image(&mut state, "d2");
        done::<model::Disk>(resolve(&mut state, "d1", ALPINE));
        done::<model::Disk>(resolve(&mut state, "d2", ALPINE));
        assert_eq!(
            chain(&state, "d2"),
            [
                (String::from(ALPINE_LAYER), Is::Frozen),
                (String::from("d2-live"), Is::Live)
            ]
        );
        assert_eq!(state.images.len(), 1);
        assert_eq!(state.images[0].layer, ALPINE_LAYER);
        assert_eq!(state.images[0].maker, "d1");
        assert_eq!(state.making[1].digest, ALPINE);

        let says = alpine_says();
        assert!(made(&mut state, "d1", &says).ready);
        assert!(state.making.is_empty());
        let waited = disk(&state, "d2");
        assert!(waited.ready);
        assert_eq!(waited.size, 4096);
        assert_eq!(waited.says, Some(says.clone()));
        assert!(state.images[0].made);
        assert!(state.images[0].maker.is_empty());

        from_image(&mut state, "d3");
        let later: model::Disk = done(resolve(&mut state, "d3", ALPINE));
        assert!(later.ready);
        assert_eq!(later.size, 4096);
        assert_eq!(later.says, Some(says));
        assert!(state.making.is_empty());
        assert_eq!(state.volumes[2].size, 4096);
    }

    #[test]
    fn a_resolved_report_is_taken_once_and_a_bad_or_other_digest_is_refused() {
        let mut state = proto::State::default();
        from_image(&mut state, "d1");
        let refusal = refused(resolve(&mut state, "d1", "sha256:abc"));
        assert_eq!(refusal.detail_type, "virtax.cluster.Malformed");
        let refusal = refused(resolve(&mut state, "d1", &ALPINE.to_uppercase()));
        assert_eq!(refusal.detail_type, "virtax.cluster.Malformed");
        done::<model::Disk>(resolve(&mut state, "d1", ALPINE));
        let before = state.clone();
        done::<model::Disk>(resolve(&mut state, "d1", ALPINE));
        assert_eq!(state, before);
        let other = ALPINE.replace("0123", "4567");
        let refusal = refused(resolve(&mut state, "d1", &other));
        assert_eq!(refusal.detail_type, "virtax.cluster.Malformed");
        made(&mut state, "d1", &alpine_says());
        let before = state.clone();
        done::<model::Disk>(resolve(&mut state, "d1", ALPINE));
        assert_eq!(state, before);
        refused(resolve(&mut state, "d1", &other));
    }

    #[test]
    fn a_maker_that_fails_gives_the_layer_up_and_the_next_disk_makes_a_new_one() {
        let mut state = proto::State::default();
        from_image(&mut state, "d1");
        from_image(&mut state, "d2");
        done::<model::Disk>(resolve(&mut state, "d1", ALPINE));
        done::<model::Disk>(resolve(&mut state, "d2", ALPINE));
        let failed = failed_to_make(&mut state, "d1");
        assert_eq!(failed.failed.as_deref(), Some("the registry went away"));
        let waited = disk(&state, "d2");
        assert!(!waited.ready);
        assert!(
            waited
                .failed
                .as_deref()
                .is_some_and(|why| why.ends_with("the registry went away"))
        );
        assert!(state.making.is_empty());
        assert_eq!(state.images[0].generation, 2);
        assert_eq!(state.images[0].layer, "image-0123456789abcdef01234567-2");
        assert!(state.images[0].maker.is_empty());

        from_image(&mut state, "d3");
        done::<model::Disk>(resolve(&mut state, "d3", ALPINE));
        assert_eq!(state.images[0].maker, "d3");
        assert_eq!(chain(&state, "d3")[0].0, "image-0123456789abcdef01234567-2");
    }

    #[test]
    fn an_unreadable_layer_is_made_again_and_its_disks_say_to_be_made_again() {
        let mut state = cluster();
        from_image(&mut state, "d2");
        done::<model::Disk>(resolve(&mut state, "d2", ALPINE));
        made(&mut state, "d2", &alpine_says());
        done::<model::Disk>(apply(
            &mut state,
            change(Change::CopyDisk(proto::CopyDisk {
                id: String::from("d3"),
                made: None,
                disk: String::from("d2"),
                described: None,
                live: String::from("d3-live"),
                source_live: String::from("d2-live-2"),
            })),
        ));
        done::<proto::Noted>(report(
            &mut state,
            Reported::Unreadable(proto::reported::Unreadable {
                layer: String::from(ALPINE_LAYER),
                why: String::from("two first segments"),
            }),
        ));
        for broken in ["d2", "d3"] {
            assert!(
                disk(&state, broken)
                    .failed
                    .as_deref()
                    .is_some_and(|why| why.contains("remove the disk and make it again")),
                "{broken}"
            );
        }
        assert_eq!(disk(&state, "d1").failed, None);
        let refusal = refused(apply(&mut state, efi_machine("m1", "d2", "10.1.0.2")));
        assert_eq!(refusal.detail_type, "virtax.machine.NeverReady");
        assert_eq!(state.images[0].generation, 2);
        assert!(!state.images[0].made);

        let before = state.clone();
        done::<proto::Noted>(report(
            &mut state,
            Reported::Unreadable(proto::reported::Unreadable {
                layer: String::from(ALPINE_LAYER),
                why: String::from("two first segments"),
            }),
        ));
        assert_eq!(state, before);

        from_image(&mut state, "d4");
        let new: model::Disk = done(resolve(&mut state, "d4", ALPINE));
        assert!(!new.ready);
        assert_eq!(state.images[0].maker, "d4");
        assert_eq!(chain(&state, "d4")[0].0, "image-0123456789abcdef01234567-2");
    }

    #[test]
    fn removing_the_disk_that_makes_a_layer_hands_the_making_to_one_that_waits() {
        let mut state = proto::State::default();
        from_image(&mut state, "d1");
        from_image(&mut state, "d2");
        done::<model::Disk>(resolve(&mut state, "d1", ALPINE));
        done::<model::Disk>(resolve(&mut state, "d2", ALPINE));
        done::<proto::Removed>(apply(
            &mut state,
            change(Change::RemoveDisk(proto::RemoveDisk {
                disk: String::from("d1"),
            })),
        ));
        assert_eq!(state.images[0].maker, "d2");
        made(&mut state, "d2", &alpine_says());
        assert!(disk(&state, "d2").ready);
        assert!(state.images[0].made);
    }

    #[test]
    fn a_session_is_kept_until_it_signs_out() {
        let mut state = proto::State::default();
        done::<proto::Started>(apply(
            &mut state,
            change(Change::StartSession(proto::StartSession {
                person: Some(proto::Person {
                    id: String::from("ann"),
                    email: String::from("ann@example.com"),
                    name: None,
                }),
                hash: vec![7],
                until: None,
            })),
        ));
        assert_eq!(state.sessions.len(), 1);
        let out: proto::SignedOut = done(apply(
            &mut state,
            change(Change::SignOut(proto::SignOut {
                person: String::from("ann"),
                hash: vec![7],
            })),
        ));
        assert_eq!(out.signed_out, "ann");
        assert!(state.sessions.is_empty());
    }

    fn report(state: &mut proto::State, reported: Reported) -> Outcome {
        apply(
            state,
            change(Change::Reported(proto::Reported {
                reported: Some(reported),
            })),
        )
    }

    #[test]
    fn a_segment_is_granted_only_while_it_is_free() {
        let mut state = cluster();
        let grant = |by: &str| {
            Reported::Granted(proto::reported::Granted {
                granted: Some(proto::Segment {
                    on: String::from("pool-0"),
                    at: 7,
                    r#use: None,
                }),
                to: Some(disk_layer("l1")),
                by: String::from(by),
            })
        };
        done::<proto::Noted>(report(&mut state, grant("w1")));
        let taken = refused(report(&mut state, grant("w2")));
        assert_eq!(taken.detail_type, "virtax.cluster.SegmentTaken");
        assert_eq!(taken.code(), tonic::Code::FailedPrecondition);
    }

    #[test]
    fn a_command_that_ended_leaves_its_machine_wanted_stopped_and_regions_are_kept() {
        let mut state = cluster();
        done::<proto::Placed>(apply(
            &mut state,
            change(Change::CreateMachine(proto::CreateMachine {
                id: String::from("m1"),
                made: None,
                start: Some(model::Start {
                    from: Some(model::start::From::Oci(Box::new(model::FromOci {
                        disk: String::from("d1"),
                        size: Some(model::Size {
                            cpus: 1,
                            memory: 1 << 30,
                            most: None,
                        }),
                        inside: Some(model::Inside {
                            run: Some(model::Run {
                                command: vec![String::from("true")],
                                ..Default::default()
                            }),
                            ..Default::default()
                        }),
                    }))),
                }),
                described: None,
                devices: Vec::new(),
                on: String::from("w1"),
                idle: None,
            })),
        ));
        done::<proto::Noted>(report(
            &mut state,
            Reported::Regions(proto::Regions {
                machine: String::from("m1"),
                are: vec![proto::MemoryRegion {
                    at: 0,
                    size: 1 << 30,
                    layers: vec![String::from("mem-1")],
                }],
            }),
        ));
        assert_eq!(state.regions.len(), 1);
        let ended = done::<proto::Placed>(report(
            &mut state,
            Reported::Ended(proto::Ended {
                machine: String::from("m1"),
                how: Some(proto::ended::How::Code(3)),
            }),
        ));
        assert_eq!(ended.wanted(), Phase::Stopped);
        assert_eq!(ended.ended, Some(proto::placed::Ended::Code(3)));
    }
    #[test]
    fn a_machine_whose_worker_is_dead_is_removed_without_waiting_for_it() {
        let mut state = cluster();
        done::<proto::Placed>(apply(
            &mut state,
            change(Change::CreateMachine(proto::CreateMachine {
                id: String::from("m1"),
                made: None,
                start: Some(model::Start {
                    from: Some(model::start::From::Oci(Box::new(model::FromOci {
                        disk: String::from("d1"),
                        size: Some(model::Size {
                            cpus: 1,
                            memory: 1 << 30,
                            most: None,
                        }),
                        inside: Some(model::Inside {
                            run: Some(model::Run {
                                command: vec![String::from("true")],
                                ..Default::default()
                            }),
                            ..Default::default()
                        }),
                    }))),
                }),
                described: None,
                devices: Vec::new(),
                on: String::from("w1"),
                idle: None,
            })),
        ));
        done::<proto::Placed>(report(
            &mut state,
            Reported::Transition(proto::Transition {
                machine: String::from("m1"),
                to: Phase::Running as i32,
            }),
        ));
        done::<proto::Wanted>(apply(
            &mut state,
            change(Change::StopMachine(proto::StopMachine {
                machine: String::from("m1"),
                force: true,
                grace: 0,
            })),
        ));
        let waiting = refused(apply(
            &mut state,
            change(Change::RemoveMachine(proto::RemoveMachine {
                machine: String::from("m1"),
            })),
        ));
        assert_eq!(waiting.detail_type, "virtax.machine.WrongPhase");
        done::<proto::Member>(apply(
            &mut state,
            change(Change::Health(proto::FoundHealth {
                node: String::from("w1"),
                found: proto::Found::Dead as i32,
            })),
        ));
        done::<proto::Removed>(apply(
            &mut state,
            change(Change::RemoveMachine(proto::RemoveMachine {
                machine: String::from("m1"),
            })),
        ));
        assert!(state.machines.is_empty());
    }
}
