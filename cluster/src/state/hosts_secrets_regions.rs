//! The public names the cluster serves (hosts, zones and certificates), the
//! secrets it keeps (stores, API keys and registry credentials), held as
//! tables.

use super::kinds::Feeds;
use super::table::{Field, Kind, NoIndexes, Table};
use crate::proto;

/// The hosts served under a name, by id: a create puts its host last, a
/// remove takes it out, and every other write is in place. No two hosts
/// share a hostname, and a host's hostname never changes.
pub struct Hosts;

crate::index!(
    /// A host by its hostname, which no two hosts share.
    pub unique HostByHostname on Hosts: String = |host: &proto::Host| Some(
        host.hostname.clone()
    )
);
crate::index!(
    /// A host by the machine it goes to.
    pub HostByMachine on Hosts: String = |host: &proto::Host| host
        .to
        .as_ref()
        .map(|to| to.machine.clone())
);
crate::indexes!(pub HostIndexes for Hosts { HostByMachine; unique HostByHostname });

impl Field for Hosts {
    const FIELD: &'static str = "hosts";
    type Key = String;
    type Row = proto::Host;
}

impl Kind for Hosts {
    type Indexes = HostIndexes;

    fn key(row: &proto::Host) -> String {
        row.id.clone()
    }
}

impl Feeds for Hosts {}

impl Table<Hosts> {
    /// The host of `hostname`, if any.
    pub fn named(&self, hostname: &str) -> Option<&proto::Host> {
        self.on::<HostByHostname>(&hostname.to_owned()).next()
    }
}

/// The zones the cluster answers for, by id, each with its records: a
/// create puts its zone last, a remove takes it out, and every other write
/// is in place. Which zone holds a name is the first in blob order whose
/// domain the name is under.
pub struct Zones;

impl Field for Zones {
    const FIELD: &'static str = "zones";
    type Key = String;
    type Row = proto::Zone;
}

crate::index!(
    /// A zone by its domain's labels, last first, joined by dots: the zones
    /// a name is under hold one of its own labels' runs from the last, and
    /// the zones under a domain lie together after its own.
    pub ZoneByDomain on Zones: String = |zone: &proto::Zone| Some(labels_last_first(&zone.domain))
);
crate::indexes!(pub ZoneIndexes for Zones { ZoneByDomain });

/// `name`'s labels, last first, joined by dots: `a.example.com` is
/// `com.example.a`. A name is under a domain (it is the domain or ends with
/// a dot and the domain) exactly when the domain's labels are the last of
/// its own.
pub fn labels_last_first(name: &str) -> String {
    name.split('.').rev().collect::<Vec<_>>().join(".")
}

impl Kind for Zones {
    type Indexes = ZoneIndexes;

    fn key(row: &proto::Zone) -> String {
        row.id.clone()
    }
}

impl Feeds for Zones {}

impl Table<Zones> {
    /// The zones `name` is under, in blob order: the first is the one that
    /// holds the name.
    pub fn over(&self, name: &str) -> impl DoubleEndedIterator<Item = &proto::Zone> {
        let labels: Vec<&str> = name.split('.').rev().collect();
        let mut keys: Vec<String> = Vec::new();
        for last in 1..=labels.len() {
            keys.extend(
                self.on::<ZoneByDomain>(&labels[..last].join("."))
                    .map(|zone| zone.id.clone()),
            );
        }
        self.in_order_of(&keys).collect::<Vec<_>>().into_iter()
    }

    /// The zones `domain` is under or that are under it, in blob order.
    pub fn overlapping(&self, domain: &str) -> impl DoubleEndedIterator<Item = &proto::Zone> {
        let own = labels_last_first(domain);
        let below = format!("{own}.")..format!("{own}/");
        let mut keys: Vec<String> = self.over(domain).map(|zone| zone.id.clone()).collect();
        keys.extend(self.by::<ZoneByDomain>(below).map(|zone| zone.id.clone()));
        self.in_order_of(&keys).collect::<Vec<_>>().into_iter()
    }
}

/// The certificates the cluster shows, by id, with their sealed keys: each
/// is put last when made and written in place after.
pub struct Certificates;

crate::index!(
    /// A certificate by the one host it was issued for alone.
    pub CertificateByAlone on Certificates: String = |kept: &proto::KeptCertificate| kept
        .alone
        .clone()
);
crate::indexes!(pub CertificateIndexes for Certificates { CertificateByAlone });

impl Field for Certificates {
    const FIELD: &'static str = "certificates";
    type Key = String;
    type Row = proto::KeptCertificate;
}

impl Kind for Certificates {
    type Indexes = CertificateIndexes;

    fn key(row: &proto::KeptCertificate) -> String {
        row.certificate
            .as_ref()
            .map(|certificate| certificate.id.clone())
            .unwrap_or_default()
    }

    fn keyed(row: &proto::KeptCertificate) -> bool {
        row.certificate.is_some()
    }
}

impl Feeds for Certificates {}

/// The stores of secrets, by id, with their sealed values: each is put last
/// when made and written in place after.
pub struct Stores;

impl Field for Stores {
    const FIELD: &'static str = "stores";
    type Key = String;
    type Row = proto::KeptStore;
}

impl Kind for Stores {
    type Indexes = NoIndexes;

    fn key(row: &proto::KeptStore) -> String {
        row.store
            .as_ref()
            .map(|store| store.id.clone())
            .unwrap_or_default()
    }

    fn keyed(row: &proto::KeptStore) -> bool {
        row.store.is_some()
    }
}

impl Feeds for Stores {}

/// The API keys, by id, with the hash of each one's secret: each is put
/// last when made and written in place after.
pub struct Keys;

crate::index!(
    /// A key by the hash of its secret: a caller is signed in with the
    /// first unexpired key of its hash in blob order.
    pub KeyByHash on Keys: Vec<u8> = |kept: &proto::KeptKey| Some(kept.hash.clone())
);
crate::index!(
    /// A key by the person it is of: a person's keys are listed in blob
    /// order.
    pub KeyByOf on Keys: String = |kept: &proto::KeptKey| kept
        .key
        .as_ref()
        .map(|key| key.of.clone())
);
crate::indexes!(pub KeyIndexes for Keys { KeyByHash, KeyByOf });

impl Field for Keys {
    const FIELD: &'static str = "keys";
    type Key = String;
    type Row = proto::KeptKey;
}

impl Kind for Keys {
    type Indexes = KeyIndexes;

    fn key(row: &proto::KeptKey) -> String {
        row.key
            .as_ref()
            .map(|key| key.id.clone())
            .unwrap_or_default()
    }

    fn keyed(row: &proto::KeptKey) -> bool {
        row.key.is_some()
    }
}

impl Feeds for Keys {}

impl Table<Keys> {
    /// The keys whose secret hashes to `hash`, in blob order.
    pub fn hashed(&self, hash: &[u8]) -> impl Iterator<Item = &proto::KeptKey> {
        let hash = hash.to_vec();
        self.by_in_order::<KeyByHash>(hash.clone()..=hash)
    }

    /// The keys of `person`, in blob order.
    pub fn of_person(&self, person: &str) -> impl Iterator<Item = &proto::KeptKey> {
        let person = person.to_owned();
        self.by_in_order::<KeyByOf>(person.clone()..=person)
    }
}

/// The credentials images are fetched with, by id, with their sealed
/// passwords: each is put last when made and written in place after.
pub struct Credentials;

impl Field for Credentials {
    const FIELD: &'static str = "credentials";
    type Key = String;
    type Row = proto::KeptCredential;
}

impl Kind for Credentials {
    type Indexes = NoIndexes;

    fn key(row: &proto::KeptCredential) -> String {
        row.credential
            .as_ref()
            .map(|credential| credential.id.clone())
            .unwrap_or_default()
    }

    fn keyed(row: &proto::KeptCredential) -> bool {
        row.credential.is_some()
    }
}

impl Feeds for Credentials {}
