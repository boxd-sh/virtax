use std::time::{SystemTime, UNIX_EPOCH};

use tonic::{Code, Request, Response, Status};
use virtax_cluster::proto::{Noted, SetLicense, change::Change};
use virtax_cluster::state::State;
use virtax_control_api::license::license_server::License as Service;
use virtax_control_api::license::{
    self as wire, Feature, GetRequest, InstallRequest, LicenseSeen, NoLicense, NotTaken,
    Rejection as WireRejection, RemoveRequest, Terms, license_seen,
};
use virtax_license::{At, ClusterId, Licensed, Rejection};

use crate::api::Api;
use crate::failure::failure;

pub struct Held {
    pub cluster: Option<ClusterId>,
    pub text: Option<String>,
}

pub fn held(state: &State) -> Held {
    Held {
        cluster: state.id().map(ClusterId::new),
        text: state.license().map(str::to_owned),
    }
}

/// Whether a license is installed or removed by a change: only from the
/// sixth rules, which keep it; below them the cluster's nodes do not all
/// run a build that can.
pub fn proposes(state: &State) -> bool {
    virtax_cluster::rules::sixth(state)
}

pub fn at(now: SystemTime) -> At {
    At(now.duration_since(UNIX_EPOCH).map_or(0, |since| {
        i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
    }))
}

pub fn licensed(held: &Held, now: SystemTime) -> Licensed {
    virtax_license::licensed(held.text.as_deref(), held.cluster.as_ref(), at(now))
}

pub fn seen(cluster: Option<&ClusterId>, licensed: &Licensed) -> LicenseSeen {
    use license_seen::{Held as Has, Refused, State as Stands, Unheld};
    let has = |license: &virtax_license::License| Has {
        license: Some(license_of(license)),
    };
    let state = match licensed {
        Licensed::None => Stands::None(Unheld {}),
        Licensed::Valid(license) => Stands::Valid(has(license)),
        Licensed::ExpiringSoon(license) => Stands::ExpiringSoon(has(license)),
        Licensed::Grace(license) => Stands::Grace(has(license)),
        Licensed::Expired(license) => Stands::Expired(has(license)),
        Licensed::Rejected(why) => Stands::Rejected(Refused {
            why: rejection(*why).into(),
        }),
    };
    LicenseSeen {
        cluster: cluster.map(ToString::to_string),
        state: Some(state),
    }
}

fn license_of(license: &virtax_license::License) -> wire::LicenseNamed {
    let time = |at: At| prost_types::Timestamp {
        seconds: at.0,
        nanos: 0,
    };
    wire::LicenseNamed {
        id: license.id.to_string(),
        licensee: license.licensee.clone(),
        issued: Some(time(license.issued)),
        expires: Some(time(license.expires)),
        grace: license.grace_days,
        cluster: license.cluster.as_ref().map(ToString::to_string),
        terms: license.terms.map(|terms| i32::from(terms_of(terms))),
        features: license
            .features
            .iter()
            .map(|feature| i32::from(feature_of(*feature)))
            .collect(),
    }
}

pub const fn feature_of(feature: virtax_license::Feature) -> Feature {
    match feature {
        virtax_license::Feature::UsageReportsOptOut => Feature::UsageReportsOptOut,
    }
}

const fn terms_of(terms: virtax_license::Terms) -> Terms {
    match terms {
        virtax_license::Terms::Noncommercial => Terms::Noncommercial,
        virtax_license::Terms::SmallCompany => Terms::SmallCompany,
        virtax_license::Terms::Evaluation => Terms::Evaluation,
        virtax_license::Terms::Commercial => Terms::Commercial,
    }
}

const fn rejection(why: Rejection) -> WireRejection {
    match why {
        Rejection::NotALicense => WireRejection::NotALicense,
        Rejection::NewerFormat => WireRejection::NewerFormat,
        Rejection::UnknownKey => WireRejection::UnknownKey,
        Rejection::BadSignature => WireRejection::BadSignature,
        Rejection::OtherCluster => WireRejection::OtherCluster,
        Rejection::UnboundEvaluation => WireRejection::UnboundEvaluation,
        Rejection::BadDates => WireRejection::BadDates,
    }
}

fn not_taken(why: Rejection) -> Status {
    failure(
        Code::InvalidArgument,
        "the text is not a license this cluster takes",
        "virtax.control.license.NotTaken",
        &NotTaken {
            why: rejection(why).into(),
        },
    )
}

fn no_license() -> Status {
    failure(
        Code::NotFound,
        "the cluster has no license",
        "virtax.control.license.NoLicense",
        &NoLicense {},
    )
}

#[tonic::async_trait]
impl Service for Api {
    async fn install(
        &self,
        request: Request<InstallRequest>,
    ) -> Result<Response<LicenseSeen>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        let state = self.state();
        let held = held(&state);
        virtax_license::read(&request.text, held.cluster.as_ref()).map_err(not_taken)?;
        if !proposes(&state) {
            return Err(self.rules_not_agreed(&state, virtax_cluster::rules::SIXTH));
        }
        let text = request.text.trim().to_owned();
        self.propose::<Noted>(Change::SetLicense(SetLicense {
            text: Some(text.clone()),
        }))
        .await?;
        let installed = Held {
            cluster: held.cluster,
            text: Some(text),
        };
        Ok(Response::new(seen(
            installed.cluster.as_ref(),
            &licensed(&installed, SystemTime::now()),
        )))
    }

    async fn get(&self, _request: Request<GetRequest>) -> Result<Response<LicenseSeen>, Status> {
        let held = held(&self.state());
        Ok(Response::new(seen(
            held.cluster.as_ref(),
            &licensed(&held, SystemTime::now()),
        )))
    }

    async fn remove(
        &self,
        _request: Request<RemoveRequest>,
    ) -> Result<Response<LicenseSeen>, Status> {
        let state = self.state();
        let held = held(&state);
        if held.text.is_none() {
            return Err(no_license());
        }
        if !proposes(&state) {
            return Err(self.rules_not_agreed(&state, virtax_cluster::rules::SIXTH));
        }
        self.propose::<Noted>(Change::SetLicense(SetLicense { text: None }))
            .await?;
        Ok(Response::new(seen(held.cluster.as_ref(), &Licensed::None)))
    }
}

#[cfg(test)]
#[path = "license_tests.rs"]
mod tests;
