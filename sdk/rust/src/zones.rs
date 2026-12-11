//! Zones: domains the cluster answers DNS for, with the records in them.

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use virtax_client::api::zone as api;
use virtax_cluster_proto as cluster;

use crate::Error;
use crate::client::Client;
use crate::ids::ZoneId;
use crate::wire::{self, Carried, Describing, Matching, describing, matching, sends};
use crate::words::words;

const KEPT: Duration = Duration::from_secs(5 * 60);

words! {
    /// The kind of a record in DNS.
    RecordKind, "record kind" {
        /// An IPv4 address.
        A => "a",
        /// An IPv6 address.
        Aaaa => "aaaa",
        /// Another name.
        Cname => "cname",
        /// Text.
        Txt => "txt",
        /// A mail server.
        Mx => "mx",
        /// The certificate authorities that may issue for the name.
        Caa => "caa",
    }
}

impl RecordKind {
    pub(crate) fn from_wire(kind: cluster::RecordKind) -> Self {
        match kind {
            cluster::RecordKind::A => Self::A,
            cluster::RecordKind::Aaaa => Self::Aaaa,
            cluster::RecordKind::Cname => Self::Cname,
            cluster::RecordKind::Txt => Self::Txt,
            cluster::RecordKind::Mx => Self::Mx,
            cluster::RecordKind::Caa => Self::Caa,
        }
    }

    pub(crate) fn wire(self) -> cluster::RecordKind {
        match self {
            Self::A => cluster::RecordKind::A,
            Self::Aaaa => cluster::RecordKind::Aaaa,
            Self::Cname => cluster::RecordKind::Cname,
            Self::Txt => cluster::RecordKind::Txt,
            Self::Mx => cluster::RecordKind::Mx,
            Self::Caa => cluster::RecordKind::Caa,
        }
    }
}

words! {
    /// Who made a record.
    RecordBy, "maker of a record" {
        /// The cluster, for a host or a certificate's proof: only the cluster changes it.
        Cluster => "cluster",
        /// A caller, through the control API.
        Caller => "caller",
    }
}

/// One record in a zone.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct DnsRecord {
    /// Its name, under the zone's domain.
    pub name: String,
    /// Its kind.
    pub kind: RecordKind,
    /// Its values.
    pub values: Vec<String>,
    /// How long resolvers may keep it.
    pub ttl: Duration,
    /// Who made it.
    pub by: RecordBy,
}

/// A zone, as the cluster has it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Zone {
    /// Its id.
    pub id: ZoneId,
    /// The domain the cluster answers for, with every name under it.
    pub domain: String,
    /// The names of the ingress nodes' DNS listeners: what the zone above must name to hand this zone to the cluster.
    pub name_servers: Vec<String>,
    /// Whether the zone above hands the zone to those name servers yet.
    pub delegated: bool,
    /// Its records.
    pub records: Vec<DnsRecord>,
    /// Its name; empty when it was given none.
    pub name: String,
    /// Its labels.
    pub labels: BTreeMap<String, String>,
    /// Its tags.
    pub tags: Vec<String>,
    /// When it was made.
    pub made: Option<SystemTime>,
}

impl Zone {
    pub(crate) fn from_wire(zone: cluster::Zone) -> Self {
        Self {
            records: zone
                .records
                .into_iter()
                .map(|record| DnsRecord {
                    kind: RecordKind::from_wire(record.kind()),
                    by: match record.by() {
                        cluster::dns_record::By::Cluster => RecordBy::Cluster,
                        cluster::dns_record::By::Caller => RecordBy::Caller,
                    },
                    name: record.name,
                    values: record.values,
                    ttl: Duration::from_secs(record.ttl),
                })
                .collect(),
            id: zone.id.into(),
            domain: zone.domain,
            name_servers: zone.name_servers,
            delegated: zone.delegated,
            name: zone.name,
            labels: wire::labels(zone.labels),
            tags: zone.tags,
            made: wire::time(zone.made.as_ref()),
        }
    }
}

impl Client {
    /// Making and finding zones.
    #[must_use]
    pub fn zones(&self) -> Zones {
        Zones {
            client: self.clone(),
        }
    }

    /// One zone, by its id.
    #[must_use]
    pub fn zone(&self, id: impl Into<ZoneId>) -> ZoneHandle {
        ZoneHandle {
            client: self.clone(),
            id: id.into(),
        }
    }
}

/// Making and finding zones: [`Client::zones`].
#[derive(Clone, Debug)]
pub struct Zones {
    client: Client,
}

impl Zones {
    /// A new zone for the domain. It is handed to the cluster once the zone above names its name servers.
    pub fn create(&self, domain: impl Into<String>) -> CreateZone {
        CreateZone {
            client: self.client.clone(),
            domain: domain.into(),
            described: Describing::default(),
        }
    }

    /// One zone.
    ///
    /// # Errors
    ///
    /// [`Missing::NoSuchZone`](crate::Missing::NoSuchZone) when there is none of this id.
    pub async fn get(&self, id: impl Into<ZoneId>) -> Result<Zone, Error> {
        let request = api::GetRequest {
            zone: id.into().into(),
        };
        let zone = self.client.services.zone.clone().get(request).await?;
        Ok(Zone::from_wire(zone.into_inner()))
    }

    /// Every zone, or fewer when the list is narrowed.
    pub fn list(&self) -> ListZones {
        ListZones {
            client: self.client.clone(),
            matching: Matching::default(),
        }
    }
}

/// One zone: [`Client::zone`].
#[derive(Clone, Debug)]
pub struct ZoneHandle {
    client: Client,
    id: ZoneId,
}

impl ZoneHandle {
    /// Its id.
    #[must_use]
    pub fn id(&self) -> &ZoneId {
        &self.id
    }

    /// The zone as the cluster has it now.
    ///
    /// # Errors
    ///
    /// [`Missing::NoSuchZone`](crate::Missing::NoSuchZone) when there is none of this id.
    pub async fn get(&self) -> Result<Zone, Error> {
        self.client.zones().get(&self.id).await
    }

    /// Changes its name, labels or tags.
    pub fn update(&self) -> UpdateZone {
        UpdateZone {
            client: self.client.clone(),
            id: self.id.clone(),
            described: Describing::default(),
        }
    }

    /// Sets the record of this name and kind to these values, making it or replacing it; resolvers
    /// may keep it for 5 minutes unless [`SetRecord::ttl`] says otherwise.
    pub fn set<V: Into<String>>(
        &self,
        name: impl Into<String>,
        kind: RecordKind,
        values: impl IntoIterator<Item = V>,
    ) -> SetRecord {
        SetRecord {
            client: self.client.clone(),
            request: api::SetRequest {
                zone: self.id.clone().into(),
                name: name.into(),
                kind: kind.wire().into(),
                values: values.into_iter().map(Into::into).collect(),
                ttl: 0,
            },
            ttl: KEPT,
        }
    }

    /// Takes the record of this name and kind away.
    ///
    /// # Errors
    ///
    /// [`Missing::NoSuchRecord`](crate::Missing::NoSuchRecord) when the zone has none, and
    /// [`Conflict::MadeByCluster`](crate::Conflict::MadeByCluster) for a record the cluster made.
    pub async fn unset(&self, name: impl Into<String>, kind: RecordKind) -> Result<Zone, Error> {
        let request = api::UnsetRequest {
            zone: self.id.clone().into(),
            name: name.into(),
            kind: kind.wire().into(),
        };
        let zone = self.client.services.zone.clone().unset(request).await?;
        Ok(Zone::from_wire(zone.into_inner()))
    }

    /// Removes a zone that no host and no certificate uses names in.
    ///
    /// # Errors
    ///
    /// [`Conflict::ZoneInUse`](crate::Conflict::ZoneInUse) while something still does.
    pub async fn remove(&self) -> Result<ZoneId, Error> {
        let request = api::RemoveRequest {
            zone: self.id.clone().into(),
        };
        let removed = self.client.services.zone.clone().remove(request).await?;
        Ok(removed.into_inner().removed.into())
    }
}

/// Makes a zone: [`Zones::create`].
#[derive(Clone, Debug)]
#[must_use = "a zone is made only when this is awaited"]
pub struct CreateZone {
    client: Client,
    domain: String,
    described: Describing,
}

impl CreateZone {
    describing!();
}

sends!(CreateZone => Zone, |this| {
    let request = api::CreateRequest {
        domain: this.domain,
        described: this.described.wire(),
    };
    let zone = this.client.services.zone.clone().create(request).await?;
    Ok(Zone::from_wire(zone.into_inner()))
});

/// Changes a zone's name, labels or tags: [`ZoneHandle::update`].
#[derive(Clone, Debug)]
#[must_use = "nothing changes until this is awaited"]
pub struct UpdateZone {
    client: Client,
    id: ZoneId,
    described: Describing,
}

impl UpdateZone {
    describing!();
}

sends!(UpdateZone => Zone, |this| {
    let request = api::UpdateRequest {
        zone: this.id.into(),
        described: this.described.wire(),
    };
    let zone = this.client.services.zone.clone().update(request).await?;
    Ok(Zone::from_wire(zone.into_inner()))
});

/// Sets a record: [`ZoneHandle::set`].
#[derive(Clone, Debug)]
#[must_use = "nothing changes until this is awaited"]
pub struct SetRecord {
    client: Client,
    request: api::SetRequest,
    ttl: Duration,
}

impl SetRecord {
    /// How long resolvers may keep it; 5 minutes unless given. In whole seconds: a span with a part of a second is
    /// refused, [`Invalid::NotAsGiven`](crate::Invalid::NotAsGiven), before anything is sent.
    pub fn ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }
}

sends!(SetRecord => Zone, |this| {
    let request = api::SetRequest {
        ttl: wire::as_given("ttl", Carried::Seconds(this.ttl))?,
        ..this.request
    };
    let zone = this.client.services.zone.clone().set(request).await?;
    Ok(Zone::from_wire(zone.into_inner()))
});

/// Lists zones: narrow it with its methods, then `.await` it.
#[derive(Debug)]
#[must_use = "a list is asked for only when it is awaited"]
pub struct ListZones {
    client: Client,
    matching: Matching,
}

impl ListZones {
    matching!();
}

sends!(ListZones => Vec<Zone>, |this| {
    let request = api::ListRequest {
        matching: this.matching.wire(),
    };
    let list = this.client.services.zone.clone().list(request).await?;
    Ok(list.into_inner().zones.into_iter().map(Zone::from_wire).collect())
});
