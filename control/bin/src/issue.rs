use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rcgen::{CertificateParams, Issuer, KeyPair};
use tokio_util::sync::CancellationToken;
use virtax_cluster::configuration::{self, Ca};
use virtax_cluster::proto::{
    Certificate, CertificateFailed, CertificateIssued, Health, KeptCertificate, RangeUse,
    certificate, change::Change, learner,
};
use virtax_cluster::state::{Certificates, Hosts, State, Zones};
use x509_parser::pem::parse_x509_pem;

use crate::acme;
use crate::api::Api;

const EVERY: Duration = Duration::from_secs(5);
const DAYS: u32 = 90;
const SOON: i64 = 30 * 86_400;
const AGAIN: Duration = Duration::from_secs(3600);

fn issued(ca: &Ca, hostnames: &[String]) -> Result<(String, String, SystemTime), rcgen::Error> {
    let signer = KeyPair::from_pem(ca.key.as_str())?;
    let authority = Issuer::from_ca_cert_pem(ca.certificate.as_str(), signer)?;
    let key = KeyPair::generate()?;
    let mut params = CertificateParams::new(hostnames.to_vec())?;
    let days = ca.days.unwrap_or(DAYS);
    let now = SystemTime::now();
    let until = now + Duration::from_secs(u64::from(days) * 86_400);
    params.not_before = now.into();
    params.not_after = until.into();
    let leaf = params.signed_by(&key, &authority)?;
    let chain = format!("{}{}", leaf.pem(), ca.certificate.as_str());
    Ok((chain, key.serialize_pem(), until))
}

fn validity(chain: &str) -> Option<(i64, i64)> {
    let (_, pem) = parse_x509_pem(chain.as_bytes()).ok()?;
    let leaf = pem.parse_x509().ok()?;
    let validity = leaf.validity();
    Some((
        validity.not_before.timestamp(),
        validity.not_after.timestamp(),
    ))
}

fn seconds(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |since| {
        i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
    })
}

fn running_out(kept: &KeptCertificate, now: SystemTime) -> bool {
    let Some(certificate) = &kept.certificate else {
        return false;
    };
    if certificate.state() != certificate::State::Issued {
        return false;
    }
    let Some((from, until)) = validity(&kept.chain).or_else(|| {
        let until = certificate.expires.as_ref()?.seconds;
        Some((until - SOON, until))
    }) else {
        return false;
    };
    let soon = ((until - from) / 3).min(SOON);
    until - seconds(now) < soon
}

fn issued_change(api: &Api, id: &str, chain: String, key: &str) -> Change {
    let expires = validity(&chain).map(|(_, until)| prost_types::Timestamp {
        seconds: until,
        nanos: 0,
    });
    match api.seal(key.as_bytes()) {
        Ok(sealed) => Change::CertificateIssued(CertificateIssued {
            certificate: id.to_owned(),
            chain,
            key: sealed,
            expires,
        }),
        Err(status) => Change::CertificateFailed(CertificateFailed {
            certificate: id.to_owned(),
            why: status.message().to_owned(),
        }),
    }
}

async fn record(api: &Api, id: &str, change: Change) {
    if let Err(status) = api.propose::<Certificate>(change).await {
        tracing::warn!(%status, certificate = id, "what became of the certificate is not recorded");
    }
}

fn ingress_alive(state: &State) -> HashSet<&str> {
    state
        .table::<virtax_cluster::state::Members>()
        .in_order()
        .filter(|member| member.health() == Health::Alive)
        .filter_map(|member| match member.node.as_ref()?.kind.as_ref()? {
            learner::Kind::Ingress(ingress) => Some(ingress.name.as_str()),
            learner::Kind::Worker(_) => None,
        })
        .collect()
}

fn provable(state: &State, hostnames: &[String], challenge: configuration::Challenge) -> bool {
    let alive = ingress_alive(state);
    match challenge {
        configuration::Challenge::Dns01 => {
            let listeners = state.table::<virtax_cluster::state::Listeners>();
            let answered = alive.iter().any(|node| {
                listeners
                    .get(&String::from(*node))
                    .is_some_and(|listener| listener.dns.is_some())
            });
            answered
                && hostnames.iter().all(|name| {
                    state
                        .table::<Zones>()
                        .over(&virtax_cluster::apply::dns_name(name))
                        .next()
                        .is_some()
                })
        }
        configuration::Challenge::Http01 => {
            let held = state
                .table::<virtax_cluster::state::Ranges>()
                .on::<virtax_cluster::state::RangeByUse>(&(RangeUse::Hosts as i32))
                .flat_map(|range| &range.held)
                .any(|held| alive.contains(held.by.as_str()));
            held && hostnames.iter().all(|name| {
                state
                    .table::<Hosts>()
                    .named(name)
                    .is_some_and(|host| host.resolves)
            })
        }
    }
}

fn grounds(state: &State, hostnames: &[String], challenge: configuration::Challenge) -> Vec<bool> {
    let alive = ingress_alive(state);
    match challenge {
        configuration::Challenge::Dns01 => {
            let listeners = state.table::<virtax_cluster::state::Listeners>();
            let answered = alive.iter().any(|node| {
                listeners
                    .get(&String::from(*node))
                    .is_some_and(|listener| listener.dns.is_some())
            });
            std::iter::once(answered)
                .chain(hostnames.iter().map(|name| {
                    state
                        .table::<Zones>()
                        .over(&virtax_cluster::apply::dns_name(name))
                        .any(|zone| zone.delegated)
                }))
                .collect()
        }
        configuration::Challenge::Http01 => {
            let held = state
                .table::<virtax_cluster::state::Ranges>()
                .on::<virtax_cluster::state::RangeByUse>(&(RangeUse::Hosts as i32))
                .flat_map(|range| &range.held)
                .any(|held| alive.contains(held.by.as_str()));
            std::iter::once(held)
                .chain(hostnames.iter().map(|name| {
                    state
                        .table::<Hosts>()
                        .named(name)
                        .is_some_and(|host| host.resolves)
                }))
                .collect()
        }
    }
}

fn way(
    state: &State,
    hostnames: &[String],
    acme: &configuration::Acme,
) -> configuration::Challenge {
    use configuration::Challenge::{Dns01, Http01};
    if !acme.proves(Http01) {
        return Dns01;
    }
    if !acme.proves(Dns01) {
        return Http01;
    }
    let handed = hostnames.iter().all(|name| {
        state
            .table::<Zones>()
            .over(&virtax_cluster::apply::dns_name(name))
            .any(|zone| zone.delegated)
    });
    let wildcard = hostnames.iter().any(|name| name.starts_with("*."));
    if handed || wildcard { Dns01 } else { Http01 }
}

fn due(asked: bool, again: bool, since: Option<Duration>, changed: bool) -> bool {
    asked || (again && (changed || since.is_none_or(|since| since >= AGAIN)))
}

#[cfg(test)]
mod order_tests;

#[derive(Default)]
struct Asking {
    busy: HashSet<String>,
    renewed: HashMap<String, Instant>,
    grounds: HashMap<String, Vec<bool>>,
}

impl Asking {
    /// Forgets when each certificate but those of `still` was last asked
    /// for, and on what grounds: one removed, or one whose issuing ended.
    /// A certificate asked for now is busy until its asking ends, whatever
    /// this forgets.
    fn forget_all_but(&mut self, still: &HashSet<String>) {
        self.renewed.retain(|id, _| still.contains(id));
        self.grounds.retain(|id, _| still.contains(id));
    }
}

/// Whether the certificate `kept` is one an issuer is asked for at `now`:
/// from an issuer, and pending, renewing, running out or failed.
fn wanted(kept: &KeptCertificate, now: SystemTime) -> bool {
    let Some(Certificate {
        source: Some(certificate::Source::Issuer(_)),
        state,
        ..
    }) = kept.certificate.as_ref()
    else {
        return false;
    };
    *state == certificate::State::Pending as i32
        || kept.renewing
        || *state == certificate::State::Failed as i32
        || running_out(kept, now)
}

/// The certificates of `certificates` an issuer is asked for at `now`, by id.
fn still_wanted<'k>(
    certificates: impl Iterator<Item = &'k KeptCertificate>,
    now: SystemTime,
) -> HashSet<String> {
    certificates
        .filter(|kept| wanted(kept, now))
        .filter_map(|kept| kept.certificate.as_ref().map(|it| it.id.clone()))
        .collect()
}

#[cfg(test)]
mod asking_tests;

pub async fn obtain(api: Api, stop: CancellationToken) {
    let asking = Arc::new(Mutex::new(Asking::default()));
    loop {
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(EVERY) => {}
        }
        if !api.cluster.is_leader() {
            continue;
        }
        let now = SystemTime::now();
        let whole = api.state();
        let certificates = whole.table::<Certificates>().clone();
        let still = still_wanted(certificates.in_order(), now);
        asking
            .lock()
            .expect("the certificates asked for are not poisoned")
            .forget_all_but(&still);
        for kept in certificates.in_order() {
            let running_out = running_out(kept, now);
            let Some(Certificate {
                id,
                hostnames,
                source: Some(certificate::Source::Issuer(from)),
                state,
                ..
            }) = kept.certificate.as_ref()
            else {
                continue;
            };
            let asked = *state == certificate::State::Pending as i32 || kept.renewing;
            let failed = *state == certificate::State::Failed as i32;
            if !asked && !running_out && !failed {
                continue;
            }
            let (id, hostnames, from) = (id.clone(), hostnames.clone(), from.clone());
            let issuer = api
                .cluster
                .common()
                .issuers
                .iter()
                .find(|issuer| issuer.name().as_str() == from.issuer)
                .cloned();
            let change = match issuer {
                Some(configuration::Issuer::Ca(_)) | None if !asked && !running_out => continue,
                Some(configuration::Issuer::Ca(ca)) => match issued(&ca, &hostnames) {
                    Ok((chain, key, _)) => issued_change(&api, &id, chain, &key),
                    Err(error) => Change::CertificateFailed(CertificateFailed {
                        certificate: id.clone(),
                        why: format!("the issuer could not sign it: {error}"),
                    }),
                },
                Some(configuration::Issuer::Acme(acme)) => {
                    let challenge = way(&whole, &hostnames, &acme);
                    {
                        let mut asking = asking
                            .lock()
                            .expect("the certificates asked for are not poisoned");
                        if asking.busy.contains(&id) {
                            continue;
                        }
                        let now_grounds = grounds(&whole, &hostnames, challenge);
                        if failed && !asking.renewed.contains_key(&id) {
                            asking.renewed.insert(id.clone(), Instant::now());
                            asking.grounds.insert(id.clone(), now_grounds);
                            continue;
                        }
                        let since = asking.renewed.get(&id).map(Instant::elapsed);
                        let changed = failed
                            && asking
                                .grounds
                                .get(&id)
                                .is_some_and(|then| *then != now_grounds);
                        if !due(asked, running_out || failed, since, changed)
                            || !provable(&whole, &hostnames, challenge)
                        {
                            continue;
                        }
                        asking.busy.insert(id.clone());
                        asking.renewed.insert(id.clone(), Instant::now());
                        asking.grounds.insert(id.clone(), now_grounds);
                    }
                    let (api, asking) = (api.clone(), asking.clone());
                    tokio::spawn(async move {
                        use tracing::Instrument;
                        let span = tracing::info_span!(
                            parent: None,
                            "virtax.certificate.obtain",
                            otel.name = virtax_program::telemetry::metrics::spans::CERTIFICATE_OBTAIN,
                            "virtax.certificate.id" = %id,
                        );
                        async move {
                            tracing::info!(
                                certificate = id,
                                issuer = acme.name.as_str(),
                                "asking the ACME authority for a certificate"
                            );
                            let change = match acme::obtain(&api, &acme, &id, &hostnames, challenge)
                                .await
                            {
                                Ok(got) => issued_change(&api, &id, got.chain, &got.key),
                                Err(why) => {
                                    tracing::warn!(certificate = id, %why, "the ACME authority gave no certificate");
                                    Change::CertificateFailed(CertificateFailed {
                                        certificate: id.clone(),
                                        why,
                                    })
                                }
                            };
                            record(&api, &id, change).await;
                            asking
                                .lock()
                                .expect("the certificates asked for are not poisoned")
                                .busy
                                .remove(&id);
                        }
                        .instrument(span)
                        .await;
                    });
                    continue;
                }
                None => Change::CertificateFailed(CertificateFailed {
                    certificate: id.clone(),
                    why: format!("the configuration has no issuer {}", from.issuer),
                }),
            };
            record(&api, &id, change).await;
        }
    }
}
