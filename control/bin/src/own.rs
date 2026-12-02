use std::time::Duration;

use tokio_util::sync::CancellationToken;
use virtax_cluster::configuration;
use virtax_cluster::proto::own_name::Program;
use virtax_cluster::proto::{
    Noted, OwnName, SetOwnNames, certificate, change::Change, set_own_names::Named,
};

use crate::api::{Api, Kind, new_id, now};

const EVERY: Duration = Duration::from_secs(10);

fn configured(common: &virtax_cluster::Common) -> Vec<(Program, configuration::OwnName)> {
    [
        (Program::Api, common.api.clone()),
        (Program::Console, common.console.clone()),
    ]
    .into_iter()
    .filter_map(|(program, name)| Some((program, name?)))
    .collect()
}

fn wanted(api: &Api) -> Result<Vec<Named>, String> {
    let state = api.state();
    let common = api.cluster.common();
    let mut names = Vec::new();
    for (program, config) in configured(common) {
        let hostname = config.hostname.trim_end_matches('.').to_lowercase();
        let issuer_name = config
            .issuer
            .as_ref()
            .or(common.default_issuer.as_ref())
            .ok_or_else(|| format!("{hostname} names no issuer, and there is no default issuer"))?;
        let issuer = api
            .chosen(issuer_name.as_str())
            .map_err(|status| format!("{hostname}: {}", status.message()))?;
        let kept = state
            .own_names
            .iter()
            .find(|own| own.program() == program && own.hostname == hostname)
            .map(|own| own.certificate.clone())
            .filter(|id| {
                state
                    .certificates
                    .iter()
                    .filter_map(|kept| kept.certificate.as_ref())
                    .any(|known| {
                        known.id == *id
                            && matches!(
                                &known.source,
                                Some(certificate::Source::Issuer(from)) if from.issuer == issuer.name
                            )
                    })
            });
        let mut name = OwnName {
            program: 0,
            hostname,
            certificate: kept.unwrap_or_else(|| new_id(Kind::Certificate)),
            from: config.from.clone(),
        };
        name.set_program(program);
        names.push(Named {
            name: Some(name),
            issuer: Some(issuer),
        });
    }
    Ok(names)
}

pub async fn keep(api: Api, stop: CancellationToken) {
    loop {
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(EVERY) => {}
        }
        if !api.cluster.is_leader() {
            continue;
        }
        let names = match wanted(&api) {
            Ok(names) => names,
            Err(why) => {
                tracing::warn!(%why, "the cluster's own names are not served");
                continue;
            }
        };
        let current = api.state().own_names.clone();
        let same = current.len() == names.len()
            && names
                .iter()
                .filter_map(|named| named.name.as_ref())
                .all(|name| current.contains(name));
        if same {
            continue;
        }
        let shown: Vec<String> = names
            .iter()
            .filter_map(|named| named.name.as_ref())
            .map(|name| name.hostname.clone())
            .collect();
        match api
            .propose::<Noted>(Change::SetOwnNames(SetOwnNames {
                names,
                made: Some(now()),
            }))
            .await
        {
            Ok(_) => tracing::info!(names = ?shown, "the cluster's own names are kept"),
            Err(status) => {
                tracing::warn!(%status, names = ?shown, "the cluster's own names are refused");
            }
        }
    }
}
