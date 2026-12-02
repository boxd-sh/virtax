use std::collections::{BTreeMap, BTreeSet};

use virtax_cluster::proto::{PoolStretch, State, segment::Use};
use virtax_control_api::cluster::{PoolAnswer, PoolHandedTo, PoolVolumeSeen};

const LEAST_KEPT: u64 = 64 << 30;

fn length(stretch: &PoolStretch) -> u64 {
    stretch.to.saturating_sub(stretch.from)
}

/// Every volume of the pool as the state has it: its size as the workers
/// see it, what layers hold in it, what is handed to workers, and both for
/// each worker; with what is kept for what is new.
pub fn seen(state: &State) -> PoolAnswer {
    let common = state
        .pools
        .values()
        .map(|pool| pool.segment)
        .max()
        .filter(|segment| *segment != 0)
        .unwrap_or(virtax_cluster::apply::SEGMENT);
    let holder = |on: &str, at: u64| {
        state.pools.iter().find_map(|(node, pool)| {
            pool.stretches
                .iter()
                .any(|stretch| stretch.pool == on && (stretch.from..stretch.to).contains(&at))
                .then_some((
                    node.as_str(),
                    virtax_cluster::apply::segment_of(state, pool),
                ))
        })
    };
    let names: BTreeSet<&str> = state
        .pool_sizes
        .keys()
        .map(String::as_str)
        .chain(
            state
                .pools
                .values()
                .flat_map(|pool| pool.stretches.iter().map(|stretch| stretch.pool.as_str())),
        )
        .chain(state.segments.iter().map(|segment| segment.on.as_str()))
        .collect();
    let mut volumes = Vec::new();
    for name in names {
        let mut by: BTreeMap<&str, PoolHandedTo> = BTreeMap::new();
        for (node, pool) in &state.pools {
            let handed: u64 = pool
                .stretches
                .iter()
                .filter(|stretch| stretch.pool == name)
                .map(length)
                .sum();
            if handed > 0 {
                by.insert(
                    node,
                    PoolHandedTo {
                        node: node.clone(),
                        handed,
                        used: 0,
                    },
                );
            }
        }
        let mut used = 0;
        for segment in state.segments.iter().filter(|segment| segment.on == name) {
            if !matches!(segment.r#use, Some(Use::Held(_) | Use::Sealed(_))) {
                continue;
            }
            let (node, size) = match holder(name, segment.at) {
                Some((node, size)) => (Some(node), size),
                None => (None, common),
            };
            used += size;
            if let Some(handed) = node.and_then(|node| by.get_mut(node)) {
                handed.used += size;
            }
        }
        volumes.push(PoolVolumeSeen {
            volume: name.to_owned(),
            size: state.pool_sizes.get(name).copied().unwrap_or(0),
            used,
            handed: by.values().map(|to| to.handed).sum(),
            by: by.into_values().collect(),
        });
    }
    let total: u64 = volumes.iter().map(|volume| volume.size).sum();
    PoolAnswer {
        volumes,
        reserve: (total / 20).max(LEAST_KEPT).min(total / 2),
    }
}
