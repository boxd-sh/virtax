use std::io::Write;
use std::sync::{Mutex, PoisonError};

use prost::Message;
use std::time::{Duration, SystemTime};

use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tonic::{Request, Response, Status};
use virtax_cluster::configuration::UsageReports;
use virtax_control_api::usage_reports::usage_reports_server::UsageReports as Service;
use virtax_control_api::usage_reports::{Because, GetRequest, Reporting};
use virtax_license::{Feature, Licensed};

use crate::api::Api;
use crate::license::{Held, held, licensed};
use crate::usage::{Known, Sized, THIS, next};

pub const EVERY: Duration = Duration::from_secs(3600);
pub const GIVEN_UP_AFTER: Duration = Duration::from_secs(10);
pub const SAID_AT_MOST_EVERY: Duration = Duration::from_secs(24 * 3600);
pub const RECEIVER: &str = "https://telemetry.boxd.sh/";
pub const PATH: &str = "virtax/v1/report";

#[derive(Debug, Default)]
pub struct Reports {
    last: Mutex<Option<SystemTime>>,
}

impl Reports {
    pub fn last(&self) -> Option<SystemTime> {
        *self.last.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn sent(&self, at: SystemTime) {
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = Some(at);
    }

    fn forget(&self) {
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

pub fn because(held: &Held, licensed: &Licensed, configured: UsageReports) -> Because {
    let allowed = licensed
        .license()
        .is_some_and(|license| license.has(Feature::UsageReportsOptOut));
    match (&held.cluster, configured, allowed) {
        (None, _, _) => Because::NoClusterId,
        (Some(_), UsageReports::Sent, _) => Because::NotTurnedOff,
        (Some(_), UsageReports::TurnedOff, true) => Because::TurnedOff,
        (Some(_), UsageReports::TurnedOff, false) => Because::NoOptOut,
    }
}

const fn sends(because: Because) -> bool {
    matches!(because, Because::NotTurnedOff | Because::NoOptOut)
}

impl Api {
    pub fn reporting(&self, now: SystemTime) -> Reporting {
        let state = self.state();
        let held = held(&state);
        let licensed = licensed(&held, now);
        let because = because(&held, &licensed, self.cluster.common().usage_reports);
        let controls = vec![Sized::default(); self.cluster.controls().len()];
        let report = held.cluster.as_ref().map(|cluster| {
            next(
                &state,
                &Known {
                    cluster,
                    licensed: &licensed,
                    controls: &controls,
                },
                THIS,
                now,
            )
        });
        Reporting {
            sent: sends(because),
            because: because.into(),
            last: self.reports.last().map(Into::into),
            next: report,
        }
    }
}

#[tonic::async_trait]
impl Service for Api {
    async fn get(&self, _request: Request<GetRequest>) -> Result<Response<Reporting>, Status> {
        if self.cluster.is_leader() {
            return Ok(Response::new(self.reporting(SystemTime::now())));
        }
        let encoded = self
            .cluster
            .leader_usage_reports()
            .await
            .map_err(|status| {
                tracing::debug!(%status, "the leader cannot be asked how the reports are sent");
                crate::failure::no_leader()
            })?;
        Reporting::decode(encoded.as_slice())
            .map(Response::new)
            .map_err(|_| crate::failure::no_leader())
    }
}

#[derive(Debug)]
pub struct Schedule {
    next: Option<Instant>,
    every: Duration,
}

impl Default for Schedule {
    fn default() -> Self {
        Self::every(EVERY)
    }
}

impl Schedule {
    pub fn every(every: Duration) -> Self {
        Self { next: None, every }
    }

    pub fn due(&mut self, leading: bool, now: Instant, part: Duration) -> bool {
        match (leading, self.next) {
            (false, _) => {
                self.next = None;
                false
            }
            (true, None) => {
                self.next = Some(now + self.every + part);
                false
            }
            (true, Some(next)) if now >= next => {
                self.next = Some(next + self.every);
                true
            }
            (true, Some(_)) => false,
        }
    }
}

#[derive(Debug, Default)]
pub struct Said {
    last: Option<Instant>,
}

impl Said {
    pub fn again(&mut self, now: Instant) -> bool {
        let again = self
            .last
            .is_none_or(|last| now.duration_since(last) >= SAID_AT_MOST_EVERY);
        if again {
            self.last = Some(now);
        }
        again
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Unsent {
    #[error("the report could not be written: {0}")]
    Written(#[from] std::io::Error),
    #[error("{0}")]
    Http(#[from] reqwest::Error),
}

pub fn receiver(report_to: Option<&url::Url>) -> Result<url::Url, url::ParseError> {
    match report_to {
        Some(to) => to.join(PATH),
        None => url::Url::parse(RECEIVER)?.join(PATH),
    }
}

pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(GIVEN_UP_AFTER)
        .build()
        .unwrap_or_default()
}

pub async fn post(client: &reqwest::Client, to: &url::Url, json: &[u8]) -> Result<(), Unsent> {
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gzip.write_all(json)?;
    let body = gzip.finish()?;
    client
        .post(to.clone())
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(reqwest::header::CONTENT_ENCODING, "gzip")
        .body(body)
        .timeout(GIVEN_UP_AFTER)
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}

fn part_of(every: Duration) -> Duration {
    let mut bytes = [0; 8];
    let millis = u64::try_from(every.as_millis()).unwrap_or(u64::MAX).max(1);
    match getrandom::fill(&mut bytes) {
        Ok(()) => Duration::from_millis(u64::from_le_bytes(bytes) % millis),
        Err(_) => Duration::ZERO,
    }
}

pub fn json_of(report: &virtax_control_api::usage_reports::UsageReport) -> Vec<u8> {
    virtax_client::shape::answer(report, "virtax.control.usage_reports.UsageReport")
        .to_string()
        .into_bytes()
}

pub async fn send(api: Api, to: url::Url, every: Duration, stop: CancellationToken) {
    const LOOK_EVERY: Duration = Duration::from_secs(1);
    let client = client();
    let mut schedule = Schedule::every(every);
    let mut said = Said::default();
    let mut leading = false;
    loop {
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(LOOK_EVERY) => {}
        }
        let now_leading = api.cluster.is_leader();
        if now_leading != leading {
            api.reports.forget();
            leading = now_leading;
        }
        if !schedule.due(leading, Instant::now(), part_of(every)) {
            continue;
        }
        let reporting = api.reporting(SystemTime::now());
        let Some(report) = reporting.next.filter(|_| reporting.sent) else {
            continue;
        };
        match post(&client, &to, &json_of(&report)).await {
            Ok(()) => api.reports.sent(SystemTime::now()),
            Err(why) if said.again(Instant::now()) => {
                tracing::warn!(%why, "a usage report could not be sent; it is not sent again");
            }
            Err(_) => {}
        }
    }
}

pub fn answer_others(api: &Api) {
    let answering = api.clone();
    api.cluster.answer_usage_reports_with(Box::new(move || {
        answering.reporting(SystemTime::now()).encode_to_vec()
    }));
}

#[cfg(test)]
#[path = "reports_tests.rs"]
mod tests;
