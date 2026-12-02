use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError};
use std::time::Duration;
use std::time::SystemTime;

use super::cluster::LayerName;
use super::engine::Engine;
use super::format::LayerState;
use super::layer::{Layer, Phase};
use super::store::unescaped;

pub(super) const DROPPED: &str = "%dropped";

fn allocated(path: &Path) -> u64 {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => fs::read_dir(path)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|entry| allocated(&entry.path()))
                    .sum()
            })
            .unwrap_or(0),
        Ok(metadata) => metadata.blocks().saturating_mul(512),
        Err(_) => 0,
    }
}

fn newest(path: &Path) -> SystemTime {
    fs::read_dir(path)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter_map(|entry| entry.metadata().ok()?.modified().ok())
                .max()
                .unwrap_or(SystemTime::UNIX_EPOCH)
        })
        .unwrap_or(SystemTime::UNIX_EPOCH)
}

pub(super) fn deleted(paths: &[PathBuf]) -> u64 {
    let mut freed = 0;
    for path in paths {
        let size = allocated(path);
        let removed = match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(path),
            Ok(_) => fs::remove_file(path),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        };
        match removed {
            Ok(()) => freed += size,
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "a local copy was not deleted")
            }
        }
    }
    freed
}

impl Engine {
    fn dropped_dir(&self) -> PathBuf {
        self.shared.layers_root.join(DROPPED)
    }

    /// Deletes what an earlier drop of whole directories left half deleted.
    pub(super) fn clear_dropped(&self) {
        deleted(&[self.dropped_dir()]);
    }

    /// The directories of layers no machine here uses and nothing pushes,
    /// whose every byte is in the pool, least recently used first.
    fn closed_and_whole(&self) -> Vec<(SystemTime, LayerName, PathBuf)> {
        let open: BTreeSet<LayerName> = self
            .open_layers()
            .iter()
            .map(|layer| layer.name.clone())
            .collect();
        let served = self.layers_in_use();
        let pushing: BTreeSet<LayerName> = self.left_to_push().into_iter().collect();
        let Ok(entries) = fs::read_dir(&self.shared.layers_root) else {
            return Vec::new();
        };
        let mut found: Vec<(SystemTime, LayerName, PathBuf)> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = LayerName::from(unescaped(entry.file_name().to_str()?)?);
                if open.contains(&name) || served.contains(&name) || pushing.contains(&name) {
                    return None;
                }
                let path = entry.path();
                let state = LayerState::decode(&fs::read(path.join("layer")).ok()?).ok()?;
                (state.local_from == u64::MAX || self.shared.told_whole(&name))
                    .then(|| (newest(&path), name, path))
            })
            .collect();
        found.sort();
        found
    }

    fn drop_closed(&self, name: &LayerName, path: &Path) -> u64 {
        static DROPS: AtomicU64 = AtomicU64::new(0);
        let away = {
            let _forgetting = self.forgetting();
            if self.open_layers().iter().any(|layer| layer.name == *name) {
                return 0;
            }
            let away = self.dropped_dir().join(format!(
                "{}-{}",
                DROPS.fetch_add(1, Ordering::Relaxed),
                path.file_name()
                    .and_then(|file| file.to_str())
                    .unwrap_or("layer")
            ));
            if let Err(error) =
                fs::create_dir_all(self.dropped_dir()).and_then(|()| fs::rename(path, &away))
            {
                tracing::warn!(layer = %name, %error, "a layer's local copy was not set aside");
                return 0;
            }
            away
        };
        deleted(&[away])
    }

    fn drop_open(layer: &Arc<Layer>) -> u64 {
        let Some(to) = layer.droppable_to() else {
            return 0;
        };
        match layer.drop_local(to) {
            Ok(paths) => deleted(&paths),
            Err(error) => {
                tracing::warn!(layer = %layer.name, %error, "a layer's local copies were not let go of");
                0
            }
        }
    }

    /// Lets go of local copies of what is in the pool until `want` bytes are
    /// free again: first the directories of layers nothing here uses, then
    /// the local copies of layers that are whole, then the pushed segments of
    /// live layers, each least recently read first. Nothing unpushed goes,
    /// and nothing a read is in. Answers how much it freed.
    pub fn make_room(&self, want: u64) -> u64 {
        let mut freed = 0;
        for (_, name, path) in self.closed_and_whole() {
            if freed >= want {
                return freed;
            }
            let dropped = self.drop_closed(&name, &path);
            if dropped > 0 {
                tracing::info!(layer = %name, bytes = dropped, "a layer's local copy is dropped; it is read from the pool");
            }
            freed += dropped;
        }
        let mut open = self.open_layers();
        open.sort_by_key(|layer| (layer.phase() != Phase::Whole, layer.last_read()));
        for layer in &open {
            if freed >= want {
                return freed;
            }
            let dropped = Self::drop_open(layer);
            if dropped > 0 {
                tracing::info!(layer = %layer.name, bytes = dropped, "local copies of a layer in the pool are dropped");
            }
            freed += dropped;
        }
        freed
    }

    /// Starts the thread that makes room whenever `room_seen` asks for it.
    pub(super) fn keep_room(engine: &Arc<Engine>) {
        let weak = Arc::downgrade(engine);
        let wanted = Arc::clone(&engine.wanted);
        let shared = Arc::clone(&engine.shared);
        engine.shared.spawn("virtax-room".to_owned(), move || {
            while !shared.is_stopped() {
                let want = {
                    let (amount, asked) = &*wanted;
                    let mut amount = amount.lock().unwrap_or_else(PoisonError::into_inner);
                    if *amount == 0 {
                        amount = asked
                            .wait_timeout(amount, Duration::from_secs(1))
                            .unwrap_or_else(PoisonError::into_inner)
                            .0;
                    }
                    std::mem::take(&mut *amount)
                };
                if want == 0 {
                    continue;
                }
                let Some(engine) = weak.upgrade() else {
                    return;
                };
                let freed = engine.make_room(want);
                crate::metered::evicted(freed);
                tracing::info!(want, freed, "room was made on the worker's disk");
            }
        });
    }

    /// What the file system the local layers are on has free, of `total`,
    /// against the `reserve` under which a disk's writes wait. Under the
    /// reserve and a margin of 1/64 of the disk, room is made for twice the
    /// margin above the reserve; and until there is that much free, what a
    /// read fetches from the pool is not kept.
    pub fn room_seen(&self, free: u64, reserve: u64, total: u64) {
        let margin = total / 64;
        let enough = reserve.saturating_add(2 * margin);
        let tight = free < enough;
        if self.tight.swap(tight, Ordering::AcqRel) != tight {
            match tight {
                true => tracing::info!(
                    free,
                    reserve,
                    "the worker's disk is short: fetched chunks are not kept"
                ),
                false => tracing::info!(
                    free,
                    reserve,
                    "the worker's disk has room again: fetched chunks are kept"
                ),
            }
        }
        if free < reserve.saturating_add(margin) {
            let (amount, asked) = &*self.wanted;
            let mut amount = amount.lock().unwrap_or_else(PoisonError::into_inner);
            *amount = (*amount).max(enough - free);
            asked.notify_one();
        }
    }
}
