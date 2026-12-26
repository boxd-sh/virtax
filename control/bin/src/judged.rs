//! What this control node, which holds the kek, finds of certificates made
//! elsewhere before it proposes a change that sets their secrets, or the
//! raise to the eleventh rules: the record takes it only while the secrets
//! still hold what was read (virtax_cluster's `take_judged`).

use std::collections::HashMap;

use sha2::Digest as _;
use virtax_cluster::proto::certificate::Source;
use virtax_cluster::proto::certificate_judged::Verdict;
use virtax_cluster::proto::{CertificateJudged, KeptCertificate};
use virtax_cluster::state::State;
use virtax_machine::proto::SecretRef;

use crate::api::Api;

impl Api {
    /// Each certificate made elsewhere that names a secret of `store` that
    /// `sealed` sets, judged with its secrets as they are once the change is
    /// applied; none below the eleventh rules, which keep no pair.
    pub fn judged_at_a_set(
        &self,
        state: &State,
        store: &str,
        sealed: &HashMap<String, Vec<u8>>,
    ) -> Vec<CertificateJudged> {
        if !virtax_cluster::rules::eleventh(state) {
            return Vec::new();
        }
        let set = |secret: Option<&SecretRef>| {
            secret.is_some_and(|secret| secret.store == store && sealed.contains_key(&secret.name))
        };
        self.judged(
            state,
            |secret| {
                secret
                    .filter(|secret| secret.store == store)
                    .and_then(|secret| sealed.get(&secret.name))
                    .cloned()
            },
            |secrets| set(secrets.certificate.as_ref()) || set(secrets.key.as_ref()),
        )
    }

    /// Every certificate made elsewhere, judged with its secrets as they are
    /// now: what a raise to the eleventh rules is given.
    pub fn judged_at_the_raise(&self, state: &State, to: u32) -> Vec<CertificateJudged> {
        if virtax_cluster::rules::eleventh(state) || !virtax_cluster::rules::eleventh_number(to) {
            return Vec::new();
        }
        self.judged(state, |_| None, |_| true)
    }

    fn judged(
        &self,
        state: &State,
        pending: impl Fn(Option<&SecretRef>) -> Option<Vec<u8>>,
        asked: impl Fn(&virtax_cluster::proto::certificate::FromSecrets) -> bool,
    ) -> Vec<CertificateJudged> {
        let certificates = state.table::<virtax_cluster::state::Certificates>();
        state
            .in_taken_order::<virtax_cluster::state::Certificates>(certificates.in_order())
            .into_iter()
            .filter_map(|kept| self.judge(state, kept, &pending, &asked))
            .collect()
    }

    fn judge(
        &self,
        state: &State,
        kept: &KeptCertificate,
        pending: &impl Fn(Option<&SecretRef>) -> Option<Vec<u8>>,
        asked: &impl Fn(&virtax_cluster::proto::certificate::FromSecrets) -> bool,
    ) -> Option<CertificateJudged> {
        let certificate = kept.certificate.as_ref()?;
        let Some(Source::Secrets(secrets)) = &certificate.source else {
            return None;
        };
        if !asked(secrets) {
            return None;
        }
        let sealed = |secret: Option<&SecretRef>| {
            pending(secret).or_else(|| {
                let secret = secret?;
                state
                    .table::<virtax_cluster::state::Stores>()
                    .get(&secret.store)?
                    .sealed
                    .get(&secret.name)
                    .cloned()
            })
        };
        let chain = sealed(secrets.certificate.as_ref())?;
        let key = sealed(secrets.key.as_ref())?;
        let opened = |sealed: &[u8]| {
            self.open(sealed)
                .ok()
                .and_then(|plain| String::from_utf8(plain).ok())
        };
        let verdict = match (opened(&chain), opened(&key)) {
            (Some(chain), Some(key)) => verdict(&certificate.hostnames, chain, &key),
            _ => Verdict::Why("its secrets cannot be opened with this cluster's kek".to_owned()),
        };
        Some(CertificateJudged {
            certificate: certificate.id.clone(),
            certificate_read: sha2::Sha256::digest(&chain).to_vec(),
            key_read: sha2::Sha256::digest(&key).to_vec(),
            verdict: Some(verdict),
        })
    }
}

/// A pair's chain when it is whole and covers every one of `hosts`, or why
/// it cannot be shown.
fn verdict(hosts: &[String], chain: String, key: &str) -> Verdict {
    if let Some(why) = virtax_program::pair::unshowable(&chain, key) {
        return Verdict::Why(why);
    }
    let names = virtax_program::pair::names(&chain);
    let uncovered = hosts.iter().find(|host| {
        !names
            .iter()
            .any(|name| virtax_cluster::apply::covers(name, host))
    });
    match uncovered {
        Some(host) => Verdict::Why(format!("its certificate does not cover {host}")),
        None => Verdict::Chain(chain),
    }
}

#[cfg(test)]
mod tests;
