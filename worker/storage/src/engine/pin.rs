//! Pinned layers: kept whole on this worker's own disk, fetched from the pool
//! behind what machines read, and never let go of for room while pinned.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::time::Duration;

use super::cluster::{AnyLayer, Asking, LayerName, PointId, Told};
use super::engine::Engine;
use super::layer::Layer;

/// How long the pinner waits before it looks again at a pin that is not
/// whole: for room, for the worker's answer, or for the pool.
const LOOK_AGAIN: Duration = Duration::from_secs(1);
/// How many chunks of a pinned layer are fetched at once.
const AT_ONCE: usize = 4;

/// How far a pin is as last told: whole, or what the disk lacks for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Said {
    pub(super) whole: bool,
    pub(super) lacks: u64,
}

impl Said {
    pub(super) const WHOLE: Said = Said {
        whole: true,
        lacks: 0,
    };
    /// Not whole, and lacking no room: being fetched, or waiting for the
    /// worker or the pool.
    pub(super) const COMING: Said = Said {
        whole: false,
        lacks: 0,
    };
}

#[derive(Debug, Default)]
pub(super) struct Pins {
    layers: Mutex<HashMap<AnyLayer, Option<Said>>>,
    changed: Condvar,
    /// The pinned disk layers said to lack places their maps reach: warned
    /// of once, until they are whole.
    holed: Mutex<BTreeSet<LayerName>>,
}

impl Pins {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<AnyLayer, Option<Said>>> {
        self.layers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The disk layers pinned.
    pub(super) fn pinned(&self) -> BTreeSet<LayerName> {
        self.lock()
            .keys()
            .filter_map(|layer| match layer {
                AnyLayer::Disk(name) => Some(name.clone()),
                AnyLayer::Memory(_) | AnyLayer::State(_) => None,
            })
            .collect()
    }

    /// Wakes the pinner, as for a stop: taken under the lock it waits on, so
    /// that it never misses it.
    pub(super) fn wake(&self) {
        let _layers = self.lock();
        self.changed.notify_all();
    }

    /// `layer`, pinned, is to be fetched again: its copy was let go of.
    pub(super) fn again(&self, layer: &AnyLayer) {
        let mut layers = self.lock();
        if let Some(said) = layers.get_mut(layer) {
            *said = None;
        }
        self.changed.notify_all();
    }

    pub(super) fn holds(&self, layer: &AnyLayer) -> bool {
        self.lock().contains_key(layer)
    }
}

impl Engine {
    /// Pins each of `layers`, a disk's, a layer of memory or a point's
    /// state: it is fetched whole to this worker's disk, and kept there
    /// whatever the room until it is unpinned. How far each is is told as
    /// [`Told::Pinned`]: on each change, and again when it is pinned again
    /// (the worker pins again on each new link).
    pub fn pin(&self, layers: &[AnyLayer]) {
        self.pins_ordered();
        let mut pinned = self.pins.lock();
        for layer in layers {
            match pinned.get(layer) {
                Some(Some(said)) => self.shared.tell(Told::Pinned {
                    of: layer.clone(),
                    whole: said.whole,
                    lacks: said.lacks,
                }),
                Some(None) => {}
                None => {
                    pinned.insert(layer.clone(), None);
                }
            }
        }
        drop(pinned);
        self.pins.changed.notify_all();
    }

    /// Unpins each of `layers`: what of it is here is kept as anything in
    /// the pool is, while there is room.
    pub fn unpin(&self, layers: &[AnyLayer]) {
        let mut pinned = self.pins.lock();
        for layer in layers {
            if pinned.remove(layer).is_some() {
                match layer {
                    AnyLayer::State(point) => self.unpin_state(point),
                    AnyLayer::Memory(memory) => self.unpin_memory(memory),
                    AnyLayer::Disk(name) => self.unpin_layer(name),
                }
            }
        }
    }

    /// Disk layer `name` is unpinned: what its pin kept of its open goes,
    /// so that, kept here as anything in the pool is, it is opened as any
    /// layer is; and it is warned of again if pinned again with a hole.
    fn unpin_layer(&self, name: &LayerName) {
        self.pins
            .holed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(name);
        match std::fs::remove_file(self.pin_record_path(name)) {
            Ok(()) => {
                tracing::info!(layer = %name, "an unpinned layer no longer keeps what its open reads")
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(layer = %name, %error, "what an unpinned layer's open reads was not removed")
            }
        }
    }

    /// Whether disk layer `layer` is pinned here.
    pub fn is_pinned(&self, layer: &LayerName) -> bool {
        self.pins.holds(&AnyLayer::Disk(layer.clone()))
    }

    /// Whether `point`'s state is pinned here.
    pub(super) fn is_state_pinned(&self, point: &PointId) -> bool {
        self.pins.holds(&AnyLayer::State(point.clone()))
    }

    /// Starts the thread that brings each pinned layer whole to this
    /// worker's disk, behind what machines read.
    pub(super) fn keep_pins(engine: &Arc<Engine>) {
        let weak = Arc::downgrade(engine);
        let pins = Arc::clone(&engine.pins);
        let shared = Arc::clone(&engine.shared);
        engine.shared.spawn("virtax-pins".to_owned(), move || {
            keep_pinned(&weak, &pins, &shared);
        });
    }

    /// Brings `layer` a step closer to whole here, and answers how far it
    /// is.
    fn bring_pinned(&self, layer: &AnyLayer) -> Said {
        match layer {
            AnyLayer::Disk(name) => self.bring_pinned_layer(name),
            AnyLayer::State(point) => self.bring_pinned_state(point),
            AnyLayer::Memory(memory) => self.bring_pinned_memory(memory),
        }
    }

    /// Whether `layer`, told whole, is whole here still: nothing let go of
    /// what it had here.
    fn whole_still(&self, layer: &AnyLayer) -> bool {
        match layer {
            AnyLayer::Disk(name) => self.known(name).is_some_and(|layer| {
                layer.store.chunks_lacking().is_empty() && layer.reached_unplaced().is_empty()
            }),
            AnyLayer::State(point) => self.pinned_state_here(point),
            // Whole until unpinned, or until a bring finds it read wrong:
            // nothing else writes or removes it.
            AnyLayer::Memory(memory) => self.pinned_memory_file(memory).exists(),
        }
    }

    fn bring_pinned_layer(&self, name: &LayerName) -> Said {
        let lacking = Said::COMING;
        let layer = match self.open_pinned(name) {
            Ok(layer) => layer,
            Err(why) => {
                tracing::debug!(layer = %name, why, "a pinned layer is not open here yet");
                return lacking;
            }
        };
        let chunks = layer.store.chunks_lacking();
        if chunks.is_empty() {
            return self.whole_unless_holed(name, &layer);
        }
        let chunk = layer.store.chunk_size();
        let want = chunks.len() as u64 * chunk;
        if !self.room_for(AT_ONCE.min(chunks.len()) as u64 * chunk) {
            return Said {
                whole: false,
                lacks: want,
            };
        }
        for batch in chunks.chunks(AT_ONCE) {
            if !self.room_for(batch.len() as u64 * chunk)
                || self.shared.is_stopped()
                || !self.is_pinned(name)
            {
                break;
            }
            // Fetched as a read is, under the layer's readers: a drop of its
            // local copies waits for them, and none begins while it drops.
            let fetched = {
                let _reading = layer.reading();
                virtax_pool::in_background(|| layer.store.fetch_chunks(batch))
            };
            if let Err(error) = fetched {
                tracing::info!(layer = %name, %error, "chunks of a pinned layer did not come");
                break;
            }
        }
        match layer.store.chunks_lacking().is_empty() {
            true => self.whole_unless_holed(name, &layer),
            false => lacking,
        }
    }

    /// Whole, for pinned layer `name` whose every chunk with a place is
    /// here; unless its map reaches a segment with no place.
    fn whole_unless_holed(&self, name: &LayerName, layer: &Layer) -> Said {
        // Chunks are lacking only of segments the layer has places for. One
        // its map reaches with none (a layer opened warned, a view behind)
        // is not here, and could not be read: not whole until a later
        // answer names it, which the next turn's open learns.
        let holes = layer.reached_unplaced();
        let mut holed = self
            .pins
            .holed
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if holes.is_empty() {
            holed.remove(name);
            drop(holed);
            self.keep_pinned_open(name, layer);
            return Said::WHOLE;
        }
        if holed.insert(name.clone()) {
            tracing::warn!(layer = %name, segments = ?holes, "a pinned layer's map reaches segments no place the worker answers holds: it is not whole here until an answer names them");
        }
        Said::COMING
    }

    /// The pinned layer `name`, open here: whole in the pool, read from the
    /// places the worker answers for it.
    pub(super) fn open_pinned(&self, name: &LayerName) -> Result<Arc<Layer>, String> {
        let segments = match self.shared.cluster.disk_layer(name) {
            Ok(segments) => segments,
            Err(Asking::No(no)) => return Err(no.to_string()),
            Err(Asking::Unanswered(why)) => return Err(why),
        };
        let _opening = self.forgetting.read().map_err(|_| "stopped".to_owned())?;
        if !self.is_pinned(name) {
            return Err("unpinned meanwhile".to_owned());
        }
        self.open_frozen(name, &segments)
            .map_err(|error| error.to_string())
    }
}

fn keep_pinned(weak: &Weak<Engine>, pins: &Pins, shared: &super::shared::Shared) {
    loop {
        let Some(engine) = weak.upgrade() else {
            return;
        };
        if shared.is_stopped() {
            return;
        }
        engine.sweep_unclaimed();
        let pinned: Vec<(AnyLayer, Option<Said>)> = pins
            .lock()
            .iter()
            .map(|(name, said)| (name.clone(), *said))
            .collect();
        let mut all_whole = true;
        for (layer, was) in pinned {
            let now = match was {
                Some(said) if said.whole && engine.whole_still(&layer) => said,
                _ => engine.bring_pinned(&layer),
            };
            all_whole &= now.whole;
            let mut told = pins.lock();
            let Some(said) = told.get_mut(&layer) else {
                continue;
            };
            if *said != Some(now) {
                *said = Some(now);
                // Told under the pins' lock: an unpin waits for it, so no
                // pin is told after it is unpinned.
                engine.shared.tell(Told::Pinned {
                    of: layer,
                    whole: now.whole,
                    lacks: now.lacks,
                });
            }
        }
        drop(engine);
        let layers = pins.lock();
        let unsaid = layers.values().any(Option::is_none);
        if !unsaid && !shared.is_stopped() {
            let wait = match all_whole {
                true => LOOK_AGAIN * 10,
                false => LOOK_AGAIN,
            };
            let _ = pins
                .changed
                .wait_timeout(layers, wait)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}
