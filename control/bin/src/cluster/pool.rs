use std::collections::{BTreeMap, BTreeSet};

use virtax_cluster::proto::PoolStretch;
use virtax_cluster::state::{PoolSizes, Pools};
use virtax_control_api::cluster::{PoolAnswer, PoolHandedTo, PoolVolumeSeen};

const LEAST_KEPT: u64 = 64 << 30;

fn length(stretch: &PoolStretch) -> u64 {
    stretch.to.saturating_sub(stretch.from)
}

/// The parts of `stretch` (from, to) that none of `earlier` covers: a place
/// in stretches handed to two workers is counted to the first by name.
fn outside(stretch: (u64, u64), earlier: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut parts = vec![stretch];
    for (from, to) in earlier {
        parts = parts
            .into_iter()
            .flat_map(|(start, end)| {
                [(start, end.min(*from)), (start.max(*to), end)]
                    .into_iter()
                    .filter(|(start, end)| start < end)
            })
            .collect();
    }
    parts
}

/// The pool as the state the handler answers from has it: [`seen`] of
/// [`Agrees::state`](crate::api::Agrees::state).
pub fn answer(agrees: &impl crate::api::Agrees) -> PoolAnswer {
    seen(&agrees.state())
}

/// Every volume of the pool as the state has it: its size as the workers
/// see it, what layers hold in it, what is handed to workers, and both for
/// each worker; with what is kept for what is new.
pub fn seen(state: &virtax_cluster::state::State) -> PoolAnswer {
    let common = state
        .table::<Pools>()
        .highest::<virtax_cluster::state::BySegment>()
        .copied()
        .unwrap_or(virtax_cluster::apply::SEGMENT);
    let pools: Vec<_> = state.table::<Pools>().in_order().collect();
    let names: BTreeSet<&str> = state
        .table::<PoolSizes>()
        .in_order()
        .map(|row| row.volume.as_str())
        .chain(pools.iter().flat_map(|row| {
            row.pool()
                .stretches
                .iter()
                .map(|stretch| stretch.pool.as_str())
        }))
        .chain(state.segments().volumes())
        .collect();
    let mut volumes = Vec::new();
    for name in names {
        let mut by: BTreeMap<&str, PoolHandedTo> = BTreeMap::new();
        for row in &pools {
            let (node, pool) = (&row.node, row.pool());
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
        let places = state.segments();
        let mut used = 0;
        let mut in_stretches = 0;
        let mut earlier: Vec<(u64, u64)> = Vec::new();
        for row in &pools {
            let (node, pool) = (&row.node, row.pool());
            let own: Vec<(u64, u64)> = pool
                .stretches
                .iter()
                .filter(|stretch| stretch.pool == name)
                .map(|stretch| (stretch.from, stretch.to))
                .collect();
            let first: Vec<PoolStretch> = own
                .iter()
                .flat_map(|stretch| outside(*stretch, &earlier))
                .map(|(from, to)| PoolStretch {
                    pool: name.to_owned(),
                    from,
                    to,
                })
                .collect();
            earlier.extend(own);
            let taken = virtax_cluster::apply::taken_in(places, &first, Some(name));
            let size = taken.saturating_mul(virtax_cluster::apply::segment_of(state, pool));
            used += size;
            in_stretches += taken;
            if let Some(handed) = by.get_mut(node.as_str()) {
                handed.used += size;
            }
        }
        used += places
            .used_on(name)
            .saturating_sub(in_stretches)
            .saturating_mul(common);
        volumes.push(PoolVolumeSeen {
            volume: name.to_owned(),
            size: state
                .table::<PoolSizes>()
                .get(&name.to_owned())
                .map_or(0, |row| row.size),
            used,
            handed: by.values().map(|to| to.handed).sum(),
            by: by.into_values().collect(),
        });
    }
    let total: u64 = volumes.iter().map(|volume| volume.size).sum();
    PoolAnswer {
        volumes,
        reserve: (total / 20).max(LEAST_KEPT).min(total / 4),
    }
}
