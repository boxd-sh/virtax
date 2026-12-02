use super::{Answer, Applied, Refusal, given, malformed, proto, worker_at};

pub const PIECE: u64 = 64 << 30;

fn overlaps(a: &proto::PoolStretch, b: &proto::PoolStretch) -> bool {
    a.pool == b.pool && a.from < b.to && b.from < a.to
}

fn handed(state: &proto::State) -> Vec<&proto::PoolStretch> {
    state
        .pools
        .values()
        .flat_map(|pool| &pool.stretches)
        .collect()
}

/// What of the stretches a worker tells is held by no other node: the parts
/// another node holds are left out, so that no place has two holders.
pub fn unheld(
    state: &proto::State,
    node: &str,
    told: Vec<proto::PoolStretch>,
) -> Vec<proto::PoolStretch> {
    let others: Vec<&proto::PoolStretch> = state
        .pools
        .iter()
        .filter(|(holder, _)| holder.as_str() != node)
        .flat_map(|(_, pool)| &pool.stretches)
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

fn free_pieces(state: &proto::State, pool: &str, size: u64) -> Vec<proto::PoolStretch> {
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

pub fn wanted(state: &mut proto::State, report: proto::reported::RoomWanted) -> Applied {
    given(&report.node, "the worker that wants room")?;
    worker_at(state, &report.node)?;
    let mut volumes: Vec<(&String, &u64)> = state.pool_sizes.iter().collect();
    volumes.sort();
    let piece = volumes
        .iter()
        .map(|(pool, size)| free_pieces(state, pool, **size))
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
        .pools
        .values()
        .map(|pool| pool.segment)
        .max()
        .unwrap_or(0);
    state
        .pools
        .entry(report.node)
        .or_insert_with(|| proto::WorkerPool {
            stretches: Vec::new(),
            segment,
        })
        .stretches
        .push(piece.clone());
    Ok(Answer::of(&proto::RoomHanded { piece: Some(piece) }))
}

pub fn given_back(state: &mut proto::State, report: proto::reported::RoomGiven) -> Applied {
    given(&report.node, "the worker that gives room back")?;
    let piece = report
        .piece
        .ok_or_else(|| malformed("the piece given back"))?;
    if piece.from >= piece.to {
        return Err(malformed("a piece that is not empty"));
    }
    let Some(pool) = state.pools.get(&report.node) else {
        return Err(malformed("a piece the worker has been handed"));
    };
    let Some(at) = pool.stretches.iter().position(|stretch| {
        stretch.pool == piece.pool && stretch.from <= piece.from && piece.to <= stretch.to
    }) else {
        return Err(malformed("a piece the worker has been handed"));
    };
    let used = state.segments.iter().any(|segment| {
        segment.on == piece.pool
            && (piece.from..piece.to).contains(&segment.at)
            && matches!(
                segment.r#use,
                Some(proto::segment::Use::Held(_) | proto::segment::Use::Sealed(_))
            )
    });
    if used {
        return Err(malformed("a piece none of the worker's segments is in"));
    }
    let Some(pool) = state.pools.get_mut(&report.node) else {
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
    Ok(Answer::of(&proto::Noted {}))
}

pub fn seen(state: &mut proto::State, volumes: &[proto::PoolSeen]) {
    for volume in volumes {
        let size = state.pool_sizes.entry(volume.pool.clone()).or_default();
        *size = (*size).max(volume.size);
    }
}

#[cfg(test)]
mod segment_tests;
