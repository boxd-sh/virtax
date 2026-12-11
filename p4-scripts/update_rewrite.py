p='cluster/src/apply/public.rs'
s=open(p).read()
def rep(old,new,cnt=1):
    global s
    n=s.count(old)
    assert n==cnt,(n,old[:90])
    s=s.replace(old,new)
rep("""/// Writes each zone again as `rewrite` leaves it, in place, and only those
/// it changed.
fn rewrite_zones(state: &mut State, mut rewrite: impl FnMut(&mut proto::Zone)) {
    let changed: Vec<proto::Zone> = state
        .table::<Zones>()
        .in_order()
        .filter_map(|zone| {
            let mut new = zone.clone();
            rewrite(&mut new);
            (new != *zone).then_some(new)
        })
        .collect();
    for zone in changed {
        let Ok(_) = state.put::<Zones>(zone);
    }
}

/// Writes a host again in place: its hostname is the one it had, so the
/// unique index of hostnames cannot refuse it.
fn host_again(state: &mut State, host: proto::Host) {
    if let Err(clash) = state.put::<Hosts>(host) {
        tracing::error!(
            index = clash.index,
            holder = clash.holder,
            "a host written again under its own hostname was refused"
        );
    }
}
""","""/// Changes each zone as `rewrite` says, where it stands.
fn rewrite_zones(state: &mut State, mut rewrite: impl FnMut(&mut proto::Zone)) {
    let ids: Vec<String> = state
        .table::<Zones>()
        .in_order()
        .map(|zone| zone.id.clone())
        .collect();
    for id in ids {
        change_zone(state, &id, &mut rewrite);
    }
}

/// Changes the zone of `id` where it stands; `None` when there is none.
fn change_zone<T>(
    state: &mut State,
    id: &str,
    change: impl FnOnce(&mut proto::Zone) -> T,
) -> Option<T> {
    let Ok(made) = state.update::<Zones>(&id.to_owned(), change)?;
    Some(made)
}

/// Changes the host of `id` where it stands; `None` when there is none.
/// The hostname stays the one it was, so the unique index of hostnames
/// cannot refuse it.
fn change_host<T>(
    state: &mut State,
    id: &str,
    change: impl FnOnce(&mut proto::Host) -> T,
) -> Option<T> {
    match state.update::<Hosts>(&id.to_owned(), change)? {
        Ok(made) => Some(made),
        Err(clash) => {
            tracing::error!(
                index = clash.index,
                holder = clash.holder,
                "a host changed where it stands was refused under its own hostname"
            );
            None
        }
    }
}

/// Changes the certificate of `id` where it stands; `None` when there is
/// none.
fn change_certificate<T>(
    state: &mut State,
    id: &str,
    change: impl FnOnce(&mut proto::KeptCertificate) -> T,
) -> Option<T> {
    let Ok(made) = state.update::<Certificates>(&id.to_owned(), change)?;
    Some(made)
}
""")
rep("""    let owned: Vec<proto::Host> = state
        .table::<Hosts>()
        .in_order()
        .filter(|host| {
            matches!(host.dns, None | Some(Dns::Owner(_))) && under(&host.hostname, &domain)
        })
        .cloned()
        .collect();
    for mut host in owned {
        host.dns = Some(Dns::Cluster(proto::host::ByCluster { zone: id.clone() }));
        host_again(state, host);
    }""","""    let owned: Vec<String> = state
        .table::<Hosts>()
        .in_order()
        .filter(|host| {
            matches!(host.dns, None | Some(Dns::Owner(_))) && under(&host.hostname, &domain)
        })
        .map(|host| host.id.clone())
        .collect();
    for host in owned {
        change_host(state, &host, |host| {
            host.dns = Some(Dns::Cluster(proto::host::ByCluster { zone: id.clone() }));
        });
    }""")
rep("""        let Some(mut zone) = zone_of(state, name).cloned() else {
            continue;
        };
        if addresses.is_empty() {
            continue;
        }
        zone.records.retain(|record| !listener_record(record, name));
        zone.records.extend(address_records(name, &addresses));
        let Ok(_) = state.put::<Zones>(zone);
    }""","""        let Some(zone) = zone_of(state, name).map(|zone| zone.id.clone()) else {
            continue;
        };
        if addresses.is_empty() {
            continue;
        }
        change_zone(state, &zone, |zone| {
            zone.records.retain(|record| !listener_record(record, name));
            zone.records.extend(address_records(name, &addresses));
        });
    }""")
rep("""    let mut zone = zone_at(state, &change.zone)?.clone();
    zone.delegated = change.delegated;
    let Ok(_) = state.put::<Zones>(zone);
    refresh_hosts(state);""","""    zone_at(state, &change.zone)?;
    change_zone(state, &change.zone, |zone| zone.delegated = change.delegated);
    refresh_hosts(state);""")
rep("""        let Some(mut zone) = zone_of(state, &name).cloned() else {
            continue;
        };
        let records = address_records(&name, &addresses);
        zone.records.retain(|record| {
            record.name != name || !records.iter().any(|ours| ours.kind == record.kind)
        });
        zone.records.extend(records);
        let Ok(_) = state.put::<Zones>(zone);
    }""","""        let Some(zone) = zone_of(state, &name).map(|zone| zone.id.clone()) else {
            continue;
        };
        let records = address_records(&name, &addresses);
        change_zone(state, &zone, |zone| {
            zone.records.retain(|record| {
                record.name != name || !records.iter().any(|ours| ours.kind == record.kind)
            });
            zone.records.extend(records);
        });
    }""")
rep("""    let mut zone = zone_at(state, &change.zone)?.clone();
    let answer = update(&mut zone, change.described)?;
    let Ok(_) = state.put::<Zones>(zone);
    Ok(answer)""","""    zone_at(state, &change.zone)?;
    let by = change.described.unwrap_or_default();
    within_limits(&by)?;
    change_zone(state, &change.zone, |zone| update(zone, Some(by)))
        .unwrap_or_else(|| Err(no_such_zone(&change.zone)))""")
rep("""pub(super) fn set_record(state: &mut State, change: proto::SetRecord) -> Applied {
    let mut zone = zone_at(state, &change.zone)?.clone();
    let kind = change.kind();
    let name = record_name(&zone, &change.name)?;
    if by_cluster(&zone, &name, kind) {""","""pub(super) fn set_record(state: &mut State, change: proto::SetRecord) -> Applied {
    let zone = zone_at(state, &change.zone)?;
    let kind = change.kind();
    let name = record_name(zone, &change.name)?;
    if by_cluster(zone, &name, kind) {""")
rep("""    zone.records
        .retain(|record| record.name != name || record.kind() != kind);
    zone.records.push(proto::DnsRecord {
        name,
        kind: kind as i32,
        values: change.values,
        ttl: change.ttl,
        by: By::Caller as i32,
    });
    let answer = Answer::of(&zone);
    let Ok(_) = state.put::<Zones>(zone);
    Ok(answer)
}""","""    change_zone(state, &change.zone, |zone| {
        zone.records
            .retain(|record| record.name != name || record.kind() != kind);
        zone.records.push(proto::DnsRecord {
            name,
            kind: kind as i32,
            values: change.values,
            ttl: change.ttl,
            by: By::Caller as i32,
        });
        Answer::of(&*zone)
    })
    .ok_or_else(|| no_such_zone(&change.zone))
}""")
rep("""pub(super) fn unset_record(state: &mut State, change: proto::UnsetRecord) -> Applied {
    let mut zone = zone_at(state, &change.zone)?.clone();
    let kind = change.kind();
    let name = record_name(&zone, &change.name)?;
    if by_cluster(&zone, &name, kind) {""","""pub(super) fn unset_record(state: &mut State, change: proto::UnsetRecord) -> Applied {
    let zone = zone_at(state, &change.zone)?;
    let kind = change.kind();
    let name = record_name(zone, &change.name)?;
    if by_cluster(zone, &name, kind) {""")
rep("""    let before = zone.records.len();
    zone.records
        .retain(|record| record.name != name || record.kind() != kind);
    if zone.records.len() == before {
        return Err(proto::NoSuchRecord {
            name,
            kind: kind as i32,
        }
        .into());
    }
    let answer = Answer::of(&zone);
    let Ok(_) = state.put::<Zones>(zone);
    Ok(answer)
}""","""    if !zone
        .records
        .iter()
        .any(|record| record.name == name && record.kind() == kind)
    {
        return Err(proto::NoSuchRecord {
            name,
            kind: kind as i32,
        }
        .into());
    }
    change_zone(state, &change.zone, |zone| {
        zone.records
            .retain(|record| record.name != name || record.kind() != kind);
        Answer::of(&*zone)
    })
    .ok_or_else(|| no_such_zone(&change.zone))
}""")
rep("""pub(super) fn certificate_issued(state: &mut State, issued: proto::CertificateIssued) -> Applied {
    let mut kept = certificate_at(state, &issued.certificate)?.clone();
    if issued.chain.is_empty() || issued.key.is_empty() {
        return Err(malformed("the issued chain and its sealed key"));
    }
    kept.chain = issued.chain;
    kept.key = issued.key;
    kept.renewing = false;
    kept.ordered = None;
    let certificate = kept.certificate.get_or_insert_with(Default::default);
    certificate.set_state(proto::certificate::State::Issued);
    certificate.why = None;
    certificate.expires = issued.expires;
    let answer = Answer::of(&*certificate);
    let Ok(_) = state.put::<Certificates>(kept);
    Ok(answer)
}""","""pub(super) fn certificate_issued(state: &mut State, issued: proto::CertificateIssued) -> Applied {
    certificate_at(state, &issued.certificate)?;
    if issued.chain.is_empty() || issued.key.is_empty() {
        return Err(malformed("the issued chain and its sealed key"));
    }
    change_certificate(state, &issued.certificate, |kept| {
        kept.chain = issued.chain;
        kept.key = issued.key;
        kept.renewing = false;
        kept.ordered = None;
        let certificate = kept.certificate.get_or_insert_with(Default::default);
        certificate.set_state(proto::certificate::State::Issued);
        certificate.why = None;
        certificate.expires = issued.expires;
        Answer::of(&*certificate)
    })
    .ok_or_else(|| no_such_certificate(&issued.certificate))
}""")
rep("""pub(super) fn certificate_failed(state: &mut State, failed: proto::CertificateFailed) -> Applied {
    let mut kept = certificate_at(state, &failed.certificate)?.clone();
    kept.renewing = false;
    let certificate = kept.certificate.get_or_insert_with(Default::default);
    if certificate.state() != proto::certificate::State::Issued {
        certificate.set_state(proto::certificate::State::Failed);
    }
    certificate.why = Some(failed.why);
    let answer = Answer::of(&*certificate);
    let Ok(_) = state.put::<Certificates>(kept);
    Ok(answer)
}""","""pub(super) fn certificate_failed(state: &mut State, failed: proto::CertificateFailed) -> Applied {
    certificate_at(state, &failed.certificate)?;
    change_certificate(state, &failed.certificate, |kept| {
        kept.renewing = false;
        let certificate = kept.certificate.get_or_insert_with(Default::default);
        if certificate.state() != proto::certificate::State::Issued {
            certificate.set_state(proto::certificate::State::Failed);
        }
        certificate.why = Some(failed.why);
        Answer::of(&*certificate)
    })
    .ok_or_else(|| no_such_certificate(&failed.certificate))
}""")
rep("""    let mut kept = certificate_at(state, &ordered.certificate)?.clone();
    kept.ordered = match ordered.url.is_empty() {
        true => None,
        false => Some(proto::Ordered {
            url: ordered.url,
            key: ordered.key,
            at: ordered.at,
        }),
    };
    let answer = Answer::of(&*kept.certificate.get_or_insert_with(Default::default));
    let Ok(_) = state.put::<Certificates>(kept);
    Ok(answer)
}""","""    certificate_at(state, &ordered.certificate)?;
    change_certificate(state, &ordered.certificate, |kept| {
        kept.ordered = match ordered.url.is_empty() {
            true => None,
            false => Some(proto::Ordered {
                url: ordered.url,
                key: ordered.key,
                at: ordered.at,
            }),
        };
        Answer::of(&*kept.certificate.get_or_insert_with(Default::default))
    })
    .ok_or_else(|| no_such_certificate(&ordered.certificate))
}""")
rep("""    let settled: Vec<proto::Host> = state
        .table::<Hosts>()
        .in_order()
        .filter_map(|host| {
            let mut new = host.clone();
            if let Some(proto::host::Dns::Cluster(by)) = &new.dns {
                new.resolves = handed.contains(&by.zone);
            }
            let shown = new.mode() == proto::Mode::Pass
                || new
                    .certificate
                    .as_ref()
                    .is_some_and(|certificate| issued.contains(certificate));
            new.ready = new.resolves && shown;
            (new != *host).then_some(new)
        })
        .collect();
    for host in settled {
        host_again(state, host);
    }
}""","""    let ids: Vec<String> = state
        .table::<Hosts>()
        .in_order()
        .map(|host| host.id.clone())
        .collect();
    for id in ids {
        change_host(state, &id, |host| {
            if let Some(proto::host::Dns::Cluster(by)) = &host.dns {
                host.resolves = handed.contains(&by.zone);
            }
            let shown = host.mode() == proto::Mode::Pass
                || host
                    .certificate
                    .as_ref()
                    .is_some_and(|certificate| issued.contains(certificate));
            host.ready = host.resolves && shown;
        });
    }
}""")
rep("""    let mut host = host_at(state, &change.host)?.clone();
    host.resolves = change.resolves;
    host_again(state, host);
    settle_hosts(state);""","""    host_at(state, &change.host)?;
    change_host(state, &change.host, |host| host.resolves = change.resolves);
    settle_hosts(state);""")
rep("""                let Some(mut zone) = state.table::<Zones>().get(&zone).cloned() else {
                    continue;
                };
                zone.records
                    .retain(|record| record.name != hostname || record.by() != By::Cluster);
                zone.records.extend(address_records(&hostname, &addresses));
                let Ok(_) = state.put::<Zones>(zone);
            }
            None => {
                if let Some(mut host) = state.table::<Hosts>().named(&hostname).cloned() {
                    let dns = Some(Dns::Owner(proto::host::ByOwner {
                        addresses: addresses.iter().map(ToString::to_string).collect(),
                    }));
                    if host.dns != dns {
                        host.dns = dns;
                        host_again(state, host);
                    }
                }
            }""","""                change_zone(state, &zone, |zone| {
                    zone.records
                        .retain(|record| record.name != hostname || record.by() != By::Cluster);
                    zone.records.extend(address_records(&hostname, &addresses));
                });
            }
            None => {
                if let Some(id) = state
                    .table::<Hosts>()
                    .named(&hostname)
                    .map(|host| host.id.clone())
                {
                    change_host(state, &id, |host| {
                        host.dns = Some(Dns::Owner(proto::host::ByOwner {
                            addresses: addresses.iter().map(ToString::to_string).collect(),
                        }));
                    });
                }
            }""")
rep("""        Some(zone) => {
            let mut held = zone_at(state, &zone)?.clone();
            let records = address_records(&hostname, &addresses);
            held.records.retain(|record| {
                record.name != hostname || !records.iter().any(|ours| ours.kind == record.kind)
            });
            held.records.extend(records);
            let Ok(_) = state.put::<Zones>(held);
            Dns::Cluster(proto::host::ByCluster { zone })
        }""","""        Some(zone) => {
            let records = address_records(&hostname, &addresses);
            change_zone(state, &zone, |held| {
                held.records.retain(|record| {
                    record.name != hostname || !records.iter().any(|ours| ours.kind == record.kind)
                });
                held.records.extend(records);
            })
            .ok_or_else(|| no_such_zone(&zone))?;
            Dns::Cluster(proto::host::ByCluster { zone })
        }""")
rep("""    let mut host = host_at(state, &change.host)?.clone();
    let answer = update(&mut host, change.described)?;
    host_again(state, host);
    Ok(answer)
}""","""    host_at(state, &change.host)?;
    let by = change.described.unwrap_or_default();
    within_limits(&by)?;
    change_host(state, &change.host, |host| update(host, Some(by)))
        .unwrap_or_else(|| Err(no_such_host(&change.host)))
}""")
rep("""    let mut host = host_at(state, &change.host)?.clone();
    host_target(state, change.to.as_ref())?;
    host.to = change.to;
    let answer = Answer::of(&host);
    host_again(state, host);
    Ok(answer)
}""","""    host_at(state, &change.host)?;
    host_target(state, change.to.as_ref())?;
    change_host(state, &change.host, |host| {
        host.to = change.to;
        Answer::of(&*host)
    })
    .ok_or_else(|| no_such_host(&change.host))
}""")
rep("""    let mut host = host_at(state, &change.host)?.clone();
    host.certificate = id;
    let answer = Answer::of(&host);
    host_again(state, host);
    Ok(answer)
}""","""    change_host(state, &change.host, |host| {
        host.certificate = id;
        Answer::of(&*host)
    })
    .ok_or_else(|| no_such_host(&change.host))
}""")
rep("""    let mut host = host_at(state, &change.host)?.clone();
    host.from = from_blocks(change.from)?;
    let answer = Answer::of(&host);
    host_again(state, host);
    Ok(answer)
}""","""    host_at(state, &change.host)?;
    let from = from_blocks(change.from)?;
    change_host(state, &change.host, |host| {
        host.from = from;
        Answer::of(&*host)
    })
    .ok_or_else(|| no_such_host(&change.host))
}""")
rep("""    let mut host = host_at(state, &change.host)?.clone();
    host.proxy_protocol = Some(change.on);
    let answer = Answer::of(&host);
    host_again(state, host);
    Ok(answer)
}""","""    host_at(state, &change.host)?;
    change_host(state, &change.host, |host| {
        host.proxy_protocol = Some(change.on);
        Answer::of(&*host)
    })
    .ok_or_else(|| no_such_host(&change.host))
}""")
rep("""    if let Some(Dns::Cluster(by)) = &host.dns
        && let Ok(zone) = zone_at(state, &by.zone)
    {
        let mut zone = zone.clone();
        zone.records
            .retain(|record| record.name != host.hostname || record.by() != By::Cluster);
        let Ok(_) = state.put::<Zones>(zone);
    }""","""    if let Some(Dns::Cluster(by)) = &host.dns {
        change_zone(state, &by.zone, |zone| {
            zone.records
                .retain(|record| record.name != host.hostname || record.by() != By::Cluster);
        });
    }""")
open(p,'w').write(s)
print("ok")
