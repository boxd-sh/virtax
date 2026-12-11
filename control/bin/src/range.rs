use std::hash::{BuildHasher, Hasher, RandomState};
use std::time::SystemTime;

use tonic::{Request, Response, Status};
use virtax_cluster::configuration::{RangeConfig, RangeUse};
use virtax_cluster::proto::{self, NoSuchRange, State};
use virtax_control_api::range::range_server::Range as Service;
use virtax_control_api::range::{GetRequest, ListAnswer, ListRequest};

use crate::api::Api;
use crate::failure::refused;

pub fn config(range: &RangeConfig) -> proto::RangeConfig {
    proto::RangeConfig {
        name: range.name.to_string(),
        r#use: used(range.r#use) as i32,
        blocks: range.blocks.iter().map(ToString::to_string).collect(),
        only: range.spans(),
    }
}

fn used(range: RangeUse) -> proto::RangeUse {
    match range {
        RangeUse::Ports => proto::RangeUse::Ports,
        RangeUse::Hosts => proto::RangeUse::Hosts,
    }
}

fn known(range: &RangeConfig, state: &State) -> proto::Range {
    proto::Range {
        name: range.name.to_string(),
        r#use: used(range.r#use) as i32,
        blocks: range.blocks.iter().map(ToString::to_string).collect(),
        held: state
            .ranges
            .iter()
            .filter(|kept| kept.name == range.name.as_str())
            .flat_map(|kept| kept.held.iter().cloned())
            .collect(),
        only: range.spans(),
    }
}

pub fn seed() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u128(nanos);
    hasher.finish()
}

impl Api {
    pub fn range(&self, name: &str) -> Result<&RangeConfig, Status> {
        self.cluster
            .common()
            .ranges
            .iter()
            .find(|range| range.name.as_str() == name)
            .ok_or_else(|| {
                refused(&NoSuchRange {
                    range: name.to_owned(),
                })
            })
    }
}

#[tonic::async_trait]
impl Service for Api {
    async fn get(&self, request: Request<GetRequest>) -> Result<Response<proto::Range>, Status> {
        let request = request.into_inner();
        crate::given::Given::given(&request)?;
        let range = self.range(&request.range)?;
        Ok(Response::new(known(range, &self.state())))
    }

    async fn list(&self, _: Request<ListRequest>) -> Result<Response<ListAnswer>, Status> {
        let state = self.state();
        Ok(Response::new(ListAnswer {
            ranges: self
                .cluster
                .common()
                .ranges
                .iter()
                .map(|range| known(range, &state))
                .collect(),
        }))
    }
}
