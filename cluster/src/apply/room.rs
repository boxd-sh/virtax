use super::{Answer, Applied, Refusal, given, malformed, proto, worker_at};
use crate::state::{Members, Pool, PoolSize, PoolSizes, Pools, State, is_worker};

pub const PIECE: u64 = 64 << 30;

fn overlaps(a: &proto::PoolStretch, b: &proto::PoolStretch) -> bool {
    a.pool == b.pool && a.from < b.to && b.from < a.to
}

fn handed(state: &State) -> Vec<&proto::PoolStretch> {
    state
        .table::<Pools>()
        .in_order()
        .flat_map(|pool| &pool.pool().stretches)
        .collect()
}

/// What of the stretches a worker tells is held by no other node: the parts
/// another node holds are left out, so that no place has two holders.
pub fn unheld(state: &State, node: &str, told: Vec<proto::PoolStretch>) -> Vec<proto::PoolStretch> {
    let others: Vec<&proto::PoolStretch> = state
        .table::<Pools>()
        .in_order()
        .filter(|pool| pool.node != node)
        .flat_map(|pool| &pool.pool().stretches)
        .collect();
    let mut left = told;
    for other in others {
        left = left
            .into_iter()
            .flat_map(|stretch| {
                if !overlaps(&stretch, other) {
                    return vec![stretch];
                }
                let mut parts = Vec::new();
                if stretch.from < other.from {
                    parts.push(proto::PoolStretch {
                        to: other.from,
                        ..stretch.clone()
                    });
                }
                if other.to < stretch.to {
                    parts.push(proto::PoolStretch {
                        from: other.to,
                        ..stretch
                    });
                }
                parts
            })
            .collect();
    }
    left
}

fn free_pieces(state: &State, pool: &str, size: u64) -> Vec<proto::PoolStretch> {
    let taken = handed(state);
    (0..size.div_ceil(PIECE))
        .map(|at| proto::PoolStretch {
            pool: String::from(pool),
            from: at * PIECE,
            to: ((at + 1) * PIECE).min(size),
        })
        .filter(|piece| !taken.iter().any(|stretch| overlaps(piece, stretch)))
        .collect()
}

/// Why the worker `node` is given no room of the pool, in words, when it is
/// that it holds no piece of the pool and the cluster has none left to hand
/// out: each worker writes only into pieces handed to it, so a worker with
/// none waits until another gives one back. None for any other worker, and
/// while some piece is left.
pub fn no_piece(state: &State, node: &str) -> Option<String> {
    let holds = state
        .table::<Pools>()
        .get(&String::from(node))
        .is_some_and(|pool| !pool.pool().stretches.is_empty());
    let volumes: Vec<(&str, u64)> = state
        .table::<PoolSizes>()
        .in_order()
        .map(|size| (size.volume.as_str(), size.size))
        .collect();
    let left = volumes
        .iter()
        .any(|(pool, size)| !free_pieces(state, pool, *size).is_empty());
    if holds || left || volumes.is_empty() {
        return None;
    }
    let workers = state
        .table::<Members>()
        .in_order()
        .filter(|member| is_worker(member))
        .count();
    let pool = match volumes.as_slice() {
        [(name, size)] => format!("the pool volume {name} of {}", in_gib(*size)),
        many => format!(
            "the pool's {} volumes, {} in all,",
            many.len(),
            in_gib(many.iter().map(|(_, size)| size).sum())
        ),
    };
    let verb = match volumes.len() {
        1 => "is",
        _ => "are",
    };
    Some(format!(
        "{pool} {verb} shared by {workers} workers, and each needs a piece of {} of its own",
        in_gib(PIECE)
    ))
}

fn in_gib(bytes: u64) -> String {
    const GIB: u64 = 1 << 30;
    match bytes % GIB {
        0 => format!("{} GiB", bytes / GIB),
        rest => format!("{}.{} GiB", bytes / GIB, rest * 10 / GIB),
    }
}

pub fn wanted(state: &mut State, report: proto::reported::RoomWanted) -> Applied {
    given(&report.node, "the worker that wants room")?;
    worker_at(state, &report.node)?;
    let volumes: Vec<(String, u64)> = state
        .table::<PoolSizes>()
        .in_order()
        .map(|size| (size.volume.clone(), size.size))
        .collect();
    let piece = volumes
        .iter()
        .map(|(pool, size)| free_pieces(state, pool, *size))
        .filter(|free| !free.is_empty())
        .max_by_key(|free| {
            (
                free.iter().map(|piece| piece.to - piece.from).sum::<u64>(),
                std::cmp::Reverse(free[0].pool.clone()),
            )
        })
        .and_then(|free| free.into_iter().next())
        .ok_or_else(|| Refusal::from(proto::PoolFull {}))?;
    let segment = state
        .table::<Pools>()
        .highest::<crate::state::BySegment>()
        .copied()
        .unwrap_or(0);
    let mut pool = state.table::<Pools>().get(&report.node).map_or_else(
        || proto::WorkerPool {
            stretches: Vec::new(),
            segment,
        },
        |pool| pool.pool().clone(),
    );
    pool.stretches.push(piece.clone());
    let Ok(_) = state.put::<Pools>(Pool::new(report.node, pool));
    Ok(Answer::of(&proto::RoomHanded { piece: Some(piece) }))
}

pub fn given_back(state: &mut crate::state::State, report: proto::reported::RoomGiven) -> Applied {
    given(&report.node, "the worker that gives room back")?;
    let piece = report
        .piece
        .ok_or_else(|| malformed("the piece given back"))?;
    if piece.from >= piece.to {
        return Err(malformed("a piece that is not empty"));
    }
    let Some(pool) = state.table::<Pools>().get(&report.node).map(Pool::pool) else {
        return Err(malformed("a piece the worker has been handed"));
    };
    let Some(at) = pool.stretches.iter().position(|stretch| {
        stretch.pool == piece.pool && stretch.from <= piece.from && piece.to <= stretch.to
    }) else {
        return Err(malformed("a piece the worker has been handed"));
    };
    let used = state.segments().used_in(&piece.pool, piece.from, piece.to) > 0;
    if used {
        return Err(malformed("a piece none of the worker's segments is in"));
    }
    let Some(mut pool) = state
        .table::<Pools>()
        .get(&report.node)
        .map(|pool| pool.pool().clone())
    else {
        return Err(malformed("a piece the worker has been handed"));
    };
    let stretch = pool.stretches.remove(at);
    for part in [(stretch.from, piece.from), (piece.to, stretch.to)] {
        if part.0 < part.1 {
            pool.stretches.push(proto::PoolStretch {
                pool: stretch.pool.clone(),
                from: part.0,
                to: part.1,
            });
        }
    }
    let Ok(_) = state.put::<Pools>(Pool::new(report.node, pool));
    Ok(Answer::of(&proto::Noted {}))
}

pub fn seen(state: &mut State, volumes: &[proto::PoolSeen]) {
    for volume in volumes {
        let size = state
            .table::<PoolSizes>()
            .get(&volume.pool)
            .map_or(0, |known| known.size)
            .max(volume.size);
        let Ok(_) = state.put::<PoolSizes>(PoolSize::new(volume.pool.clone(), size));
    }
}

#[cfg(test)]
mod segment_tests;
