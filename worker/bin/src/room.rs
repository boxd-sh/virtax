use std::sync::Arc;
use std::time::Duration;

use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::cluster::Cluster;
use crate::state::Places;

/// How often the worker looks at its room in the pool when nothing changes.
const LOOK: Duration = Duration::from_secs(5);
/// How long the worker waits before it asks again when the pool had nothing,
/// unless it sees the pool's room change sooner.
const FULL: Duration = Duration::from_secs(30);

/// Keeps this worker's room in the pool: asks the cluster for a piece before
/// the worker runs dry, and gives back a piece it holds nothing in while it
/// has more than it needs. A worker held up does neither: its view would not
/// show a piece handed to it, and would still show one it gave back as its
/// own to grant from. Nor does it give back a piece that holds a segment in
/// `held_by_deletes`: one this worker gave back whose delete may still land,
/// which would delete what the worker handed the piece next wrote there.
pub async fn tend<C: Cluster>(
    cluster: Arc<C>,
    held_by_deletes: Arc<std::sync::Mutex<Places>>,
    stop: CancellationToken,
) {
    let mut changes = cluster.changes();
    let mut again: Option<(Instant, u64)> = None;
    loop {
        if let Some(why) = cluster.held() {
            tracing::debug!(%why, "this worker is held up: it asks for no room and gives none back");
            tokio::select! {
                () = stop.cancelled() => return,
                _ = changes.changed() => {}
                () = tokio::time::sleep(LOOK) => {}
            }
            continue;
        }
        let node = cluster.node().clone();
        let state = cluster.state();
        let may_ask =
            again.is_none_or(|(at, unhanded)| Instant::now() >= at || state.unhanded() != unhanded);
        let granted = cluster.granted();
        if state.room_wanted_beside(&node, &granted) && may_ask {
            tracing::info!("this worker asks the cluster for room in the pool");
            match cluster.room().await {
                Ok(()) => {
                    again = None;
                    continue;
                }
                Err(why) => {
                    tracing::warn!(%why, "the cluster hands no room of the pool now; asking again when it has more, or later");
                    again = Some((Instant::now() + FULL, state.unhanded()));
                }
            }
        } else if let Some(piece) = state.spare_beside(&node, &{
            let mut used = granted.clone();
            used.extend(
                &held_by_deletes
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
            used
        }) {
            match cluster.give_back(piece.clone()).await {
                Ok(()) => {
                    tracing::info!(on = %piece.on, from = piece.from, to = piece.to, "a piece of the pool this worker does not use is given back");
                    continue;
                }
                Err(why) => {
                    tracing::warn!(on = %piece.on, from = piece.from, to = piece.to, %why, "a piece of the pool cannot be given back")
                }
            }
        }
        tokio::select! {
            () = stop.cancelled() => return,
            _ = changes.changed() => {}
            () = tokio::time::sleep(LOOK) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::cluster::Local;
    use crate::names::{MemoryLayerName, NodeName};
    use crate::state::{AnyLayer, MemoryLayer, PIECE, State, Stretch};

    const GIB: u64 = 1 << 30;

    async fn until(what: &str, mut done: impl FnMut() -> bool) {
        let started = Instant::now();
        while !done() {
            assert!(started.elapsed() < Duration::from_secs(10), "{what}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn pieces(cluster: &Local) -> u64 {
        let state = cluster.state();
        state
            .pieces_of(cluster.node())
            .iter()
            .map(|piece| (piece.to - piece.from) / PIECE)
            .sum()
    }

    #[tokio::test]
    async fn two_workers_on_one_pool_take_room_as_they_write_and_give_back_what_they_do_not_use() {
        let directory = tempfile::tempdir().unwrap();
        let a = Arc::new(
            Local::open(
                NodeName::from("worker-a"),
                directory.path().join("record.json"),
                || {
                    let mut state = State::new(GIB, Vec::new());
                    state.sizes.insert("pool".into(), 6 * PIECE);
                    state
                },
            )
            .unwrap(),
        );
        let b = Arc::new(a.beside(NodeName::from("worker-b")));
        let stop = CancellationToken::new();
        tokio::spawn(tend(a.clone(), Arc::default(), stop.clone()));
        tokio::spawn(tend(b.clone(), Arc::default(), stop.clone()));
        until("each worker is handed a piece", || {
            pieces(&a) == 1 && pieces(&b) == 1
        })
        .await;

        let memory = MemoryLayerName::from("mem_a");
        a.change(|state| {
            state.memory.insert(
                memory.clone(),
                MemoryLayer {
                    size: 0,
                    segments: Vec::new(),
                    whole: false,
                    here: BTreeSet::new(),
                },
            );
        })
        .unwrap();
        for _ in 0..60 {
            a.grant(&AnyLayer::Memory(memory.clone())).await.unwrap();
        }
        until(
            "a worker that writes is handed more before it runs dry",
            || pieces(&a) == 2,
        )
        .await;
        for _ in 0..60 {
            a.grant(&AnyLayer::Memory(memory.clone())).await.unwrap();
        }
        until("and more", || pieces(&a) == 3).await;

        b.room().await.unwrap();
        b.room().await.unwrap();
        until(
            "a worker that does not write gives back what it does not use",
            || pieces(&b) == 1,
        )
        .await;
        assert_eq!(
            a.state().unhanded(),
            2 * PIECE / GIB,
            "and the cluster has it to hand out again"
        );
        let state = a.state();
        let handed: Vec<_> = state.handed.values().flatten().collect();
        for (index, one) in handed.iter().enumerate() {
            for other in &handed[index + 1..] {
                assert!(
                    one.on != other.on || one.to <= other.from || other.to <= one.from,
                    "{one:?} and {other:?} overlap"
                );
            }
        }
        let a_placed = state.memory[&memory].segments.clone();
        assert!(a_placed.iter().all(|placed| {
            state.pieces_of(a.node()).iter().any(|piece| {
                piece.on == placed.on && piece.from <= placed.at && placed.at < piece.to
            })
        }));
        stop.cancel();
    }

    /// A piece this worker would give back, holding a segment it gave back
    /// whose delete may still land: kept until the delete is done, so that
    /// no other worker is handed it and writes there first.
    #[tokio::test]
    async fn a_piece_holding_a_segment_whose_delete_may_still_land_is_given_back_only_once_it_is_done()
     {
        let directory = tempfile::tempdir().unwrap();
        let a = Arc::new(
            Local::open(
                NodeName::from("worker-a"),
                directory.path().join("record.json"),
                || {
                    let mut state = State::new(GIB, Vec::new());
                    state.sizes.insert("pool".into(), 6 * PIECE);
                    state
                },
            )
            .unwrap(),
        );
        a.room().await.unwrap();
        a.room().await.unwrap();
        a.room().await.unwrap();
        let state = a.state();
        let mut handed: Vec<Stretch> = state
            .pieces_of(a.node())
            .iter()
            .flat_map(|stretch| {
                (stretch.from..stretch.to)
                    .step_by(PIECE as usize)
                    .map(|from| Stretch {
                        on: stretch.on.clone(),
                        from,
                        to: from + PIECE,
                    })
            })
            .collect();
        handed.sort_by_key(|piece| piece.from);
        assert_eq!(handed.len(), 3, "{handed:?}");
        let held = Arc::new(std::sync::Mutex::new(Places::default()));
        for piece in &handed {
            held.lock()
                .unwrap()
                .insert(piece.on.clone(), piece.from + GIB);
        }
        let stop = CancellationToken::new();
        tokio::spawn(tend(a.clone(), Arc::clone(&held), stop.clone()));
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(
            pieces(&a),
            3,
            "no piece is given back while a delete in it may still land"
        );
        let (kept, done) = (handed[1].clone(), handed[2].clone());
        held.lock()
            .unwrap()
            .retain(|on, at| !(*on == done.on && done.from <= at && at < done.to));
        until("the piece whose delete is done is given back", || {
            pieces(&a) == 2
        })
        .await;
        let holds = |piece: &Stretch| {
            a.state().pieces_of(a.node()).iter().any(|stretch| {
                stretch.on == piece.on && stretch.from <= piece.from && piece.to <= stretch.to
            })
        };
        assert!(!holds(&done), "it is the one given back");
        assert!(holds(&kept), "and not the one whose delete may still land");
        stop.cancel();
    }

    #[tokio::test]
    async fn a_held_worker_asks_for_no_room_and_gives_none_back() {
        let directory = tempfile::tempdir().unwrap();
        let a = Arc::new(
            Local::open(
                NodeName::from("worker-a"),
                directory.path().join("record.json"),
                || {
                    let mut state = State::new(GIB, Vec::new());
                    state.sizes.insert("pool".into(), 6 * PIECE);
                    state
                },
            )
            .unwrap(),
        );
        a.hold(Some("its build cannot apply what the cluster agreed"));
        let stop = CancellationToken::new();
        tokio::spawn(tend(a.clone(), Arc::default(), stop.clone()));
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(pieces(&a), 0, "a held worker asks for no room");
        a.hold(None);
        until("it is handed a piece once it follows again", || {
            pieces(&a) == 1
        })
        .await;
        a.room().await.unwrap();
        until("it gives back what it does not use", || pieces(&a) == 1).await;
        a.room().await.unwrap();
        a.hold(Some("its build cannot apply what the cluster agreed"));
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(pieces(&a), 2, "a held worker gives nothing back");
        stop.cancel();
    }
}
