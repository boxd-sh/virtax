//! What this control node, which holds the kek, finds of certificates made
//! elsewhere before it proposes a change that sets their secrets, or the
//! raise to the eleventh rules: the record takes it only while the secrets
//! still hold what was read (virtax_cluster's `take_judged`).

use std::collections::HashMap;

use sha2::Digest as _;
use virtax_cluster::proto::certificate::{FromSecrets, Source};
use virtax_cluster::proto::certificate_judged::Verdict;
use virtax_cluster::proto::{CertificateJudged, KeptCertificate};
use virtax_cluster::state::State;
use virtax_machine::proto::SecretRef;

use crate::api::Api;

/// Which certificates are judged: given what the record keeps of one, and
/// the digests its secrets have once the change is applied.
type Asked<'a> = dyn Fn(&FromSecrets, &KeptCertificate, &[u8], &[u8]) -> bool + 'a;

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
        let pending = |secret: Option<&SecretRef>| {
            secret
                .filter(|secret| secret.store == store)
                .and_then(|secret| sealed.get(&secret.name))
                .cloned()
        };
        self.judged(state, &pending, &|secrets, _, _, _| {
            set(secrets.certificate.as_ref()) || set(secrets.key.as_ref())
        })
    }

    /// The certificates made elsewhere, in the order taken, judged with their
    /// secrets as they are now, up to [`BUDGET`]: what a raise to the
    /// eleventh rules is given. Those past it are judged after the raise by
    /// [`judge_again`]. A node without the kek gives none: what it read
    /// would be taken as judged, and its secrets never judged again; the
    /// first leader with the kek judges them after the raise.
    pub fn judged_at_the_raise(&self, state: &State, to: u32) -> Vec<CertificateJudged> {
        if virtax_cluster::rules::eleventh(state)
            || !virtax_cluster::rules::eleventh_number(to)
            || self.cluster.common().kek.is_none()
        {
            return Vec::new();
        }
        self.judged(state, &|_| None, &|_, _, _, _| true)
    }

    /// From the eleventh rules, each certificate made elsewhere whose last
    /// verdict taken was not read of what its secrets now hold, or that has
    /// none, judged again with its secrets as they are, up to [`BUDGET`]:
    /// only those are opened.
    pub fn judged_again(&self, state: &State) -> Vec<CertificateJudged> {
        if !virtax_cluster::rules::eleventh(state) {
            return Vec::new();
        }
        self.judged(state, &|_| None, &|_, kept, chain, key| {
            kept.judged_certificate != chain || kept.judged_key != key
        })
    }

    /// The certificates `asked` names, in the order taken, judged, as many
    /// as [`BUDGET`] takes.
    fn judged(
        &self,
        state: &State,
        pending: &dyn Fn(Option<&SecretRef>) -> Option<Vec<u8>>,
        asked: &Asked<'_>,
    ) -> Vec<CertificateJudged> {
        let certificates = state.table::<virtax_cluster::state::Certificates>();
        let mut used = 0;
        let mut judged = Vec::new();
        for kept in
            state.in_taken_order::<virtax_cluster::state::Certificates>(certificates.in_order())
        {
            let Some(mut one) = self.judge(state, kept, pending, asked) else {
                continue;
            };
            if prost::Message::encoded_len(&one) > BUDGET {
                one.verdict = Some(Verdict::Why(TOO_LONG.to_owned()));
            }
            used += prost::Message::encoded_len(&one);
            if used > BUDGET {
                break;
            }
            judged.push(one);
        }
        judged
    }

    fn judge(
        &self,
        state: &State,
        kept: &KeptCertificate,
        pending: &dyn Fn(Option<&SecretRef>) -> Option<Vec<u8>>,
        asked: &Asked<'_>,
    ) -> Option<CertificateJudged> {
        let certificate = kept.certificate.as_ref()?;
        let Some(Source::Secrets(secrets)) = &certificate.source else {
            return None;
        };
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
        let chain_read = sha2::Sha256::digest(&chain).to_vec();
        let key_read = sha2::Sha256::digest(&key).to_vec();
        if !asked(secrets, kept, &chain_read, &key_read) {
            return None;
        }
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
            certificate_read: chain_read,
            key_read,
            verdict: Some(verdict),
        })
    }
}

/// The most bytes of verdicts one change carries: well under the largest
/// change, so that a raise or a change of verdicts is never too large to
/// propose; what is past it is judged at the next try.
const BUDGET: usize = 1 << 20;

/// What a certificate whose chain alone is past [`BUDGET`] shows: it is
/// judged so, with what was read of its secrets, and the judging goes on
/// past it.
const TOO_LONG: &str = "its chain is too long to be judged";

/// From the eleventh rules, on the leader: each time the agreed state moves
/// on (a change applied, a snapshot installed, the first entry of a new
/// leader's term), one try at a change of verdicts for the certificates made
/// elsewhere whose shown pair is not of what their secrets now hold: a set
/// whose own verdict was left because another set crossed it, one set
/// before the raise was agreed, one past the raise's budget. No timer: once
/// every verdict is taken, nothing is proposed. A node without the kek
/// judges nothing.
pub async fn judge_again(api: Api, stop: tokio_util::sync::CancellationToken) {
    let Some(mut moves) = api.cluster.repository().moves() else {
        return;
    };
    let mut leading = Some(api.cluster.leading());
    loop {
        try_again(&api).await;
        tokio::select! {
            () = stop.cancelled() => return,
            moved = moves.moved() => if moved.is_none() { return },
            changed = async {
                match leading.as_mut() {
                    Some(leading) => leading.changed().await,
                    None => std::future::pending().await,
                }
            } => if changed.is_err() { leading = None },
        }
    }
}

/// One try of [`judge_again`]: at its start, after each move of the agreed
/// state, and when the leader changes, so that a node that comes to lead
/// with nothing more to apply still judges what is left.
async fn try_again(api: &Api) {
    if !api.cluster.is_leader() || api.cluster.common().kek.is_none() {
        return;
    }
    let judged = api.judged_again(&api.state());
    if judged.is_empty() {
        return;
    }
    let count = judged.len();
    if let Err(status) = api
        .propose::<virtax_cluster::proto::Noted>(
            virtax_cluster::proto::change::Change::JudgeCertificates(
                virtax_cluster::proto::JudgeCertificates { judged },
            ),
        )
        .await
    {
        tracing::debug!(%status, count, "certificates made elsewhere are judged again at the next try");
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
mod pass_tests;
#[cfg(test)]
mod tests;
