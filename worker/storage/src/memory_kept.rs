//! A host module kept in memory, for tests on either side of the link: it
//! holds layers whole, in part under coverers, or being received, as the
//! module holds them, and takes a write into a layer held in part as the
//! module does. A page the layer holds, written with the same bytes, is
//! nothing; written with other bytes, the write is refused with EIO and
//! nothing of it lands. A page it lacks is laid. A layer only being
//! received takes every write in place.

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use virtax_host_module::{MemoryLayerName, PAGE, Pages};
use virtax_machine::Bytes;

use super::{LayerState, Module};
use crate::engine::{PageSink, PageSource};

const PAGE_BYTES: usize = PAGE as usize;

#[derive(Debug, Clone)]
struct Kept {
    /// Each page held, by its index.
    pages: BTreeMap<u64, Vec<u8>>,
    state: LayerState,
}

/// A host module in memory, shared between its sinks and its tests.
#[derive(Debug, Default, Clone)]
pub struct KeptModule {
    layers: Arc<Mutex<std::collections::HashMap<MemoryLayerName, Kept>>>,
}

impl KeptModule {
    pub fn new() -> Self {
        Self::default()
    }

    fn layers(
        &self,
    ) -> std::sync::MutexGuard<'_, std::collections::HashMap<MemoryLayerName, Kept>> {
        self.layers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Holds `layer` whole with `pages`, by page index.
    pub fn hold_whole(&self, layer: &MemoryLayerName, pages: BTreeMap<u64, Vec<u8>>) {
        self.layers().insert(
            layer.clone(),
            Kept {
                pages,
                state: LayerState::Whole,
            },
        );
    }

    /// Holds `layer` in part with `pages`, lacking what `covered_by` hold.
    pub fn hold_in_part(
        &self,
        layer: &MemoryLayerName,
        pages: BTreeMap<u64, Vec<u8>>,
        covered_by: Vec<MemoryLayerName>,
    ) {
        self.layers().insert(
            layer.clone(),
            Kept {
                pages,
                state: LayerState::InPart(covered_by),
            },
        );
    }

    /// The pages `layer` holds, by page index.
    pub fn pages_of(&self, layer: &MemoryLayerName) -> Option<BTreeMap<u64, Vec<u8>>> {
        self.layers().get(layer).map(|kept| kept.pages.clone())
    }

    /// Lets `layer` go.
    pub fn forget(&self, layer: &MemoryLayerName) {
        self.layers().remove(layer);
    }
}

impl Module for KeptModule {
    fn outgoing(&self, layer: &MemoryLayerName) -> io::Result<Box<dyn PageSource>> {
        let layers = self.layers();
        let kept = layers
            .get(layer)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no layer {layer}")))?;
        if kept.state != LayerState::Whole {
            return Err(io::Error::other(format!("layer {layer} is not whole")));
        }
        Ok(Box::new(KeptSource {
            pages: kept.pages.clone(),
        }))
    }

    fn incoming(&self, layer: &MemoryLayerName) -> io::Result<Box<dyn PageSink>> {
        let mut layers = self.layers();
        let filling = match layers.get(layer).map(|kept| &kept.state) {
            None => false,
            Some(LayerState::InPart(_)) => true,
            Some(LayerState::Whole) => {
                return Err(io::Error::from_raw_os_error(libc::EEXIST));
            }
            Some(LayerState::Receiving | LayerState::Absent) => {
                return Err(io::Error::from_raw_os_error(libc::EBUSY));
            }
        };
        let kept = layers.entry(layer.clone()).or_insert_with(|| Kept {
            pages: BTreeMap::new(),
            state: LayerState::Receiving,
        });
        let held = match filling {
            true => kept.pages.keys().copied().collect(),
            false => std::collections::BTreeSet::new(),
        };
        let before = std::mem::replace(&mut kept.state, LayerState::Receiving);
        Ok(Box::new(KeptSink {
            module: self.clone(),
            layer: layer.clone(),
            held,
            before: Mutex::new(Some(before)),
        }))
    }

    fn state(&self, layer: &MemoryLayerName) -> io::Result<LayerState> {
        Ok(self
            .layers()
            .get(layer)
            .map_or(LayerState::Absent, |kept| kept.state.clone()))
    }
}

struct KeptSource {
    pages: BTreeMap<u64, Vec<u8>>,
}

impl PageSource for KeptSource {
    fn pages(&self) -> Vec<Pages> {
        let mut runs: Vec<Pages> = Vec::new();
        for page in self.pages.keys() {
            let from = page * PAGE;
            match runs.last_mut() {
                Some(run) if run.from.0 + run.size.0 == from => run.size = Bytes(run.size.0 + PAGE),
                _ => runs.push(Pages {
                    from: Bytes(from),
                    size: Bytes(PAGE),
                }),
            }
        }
        runs
    }

    fn read(&self, from: u64, into: &mut [u8]) -> io::Result<()> {
        if !from.is_multiple_of(PAGE) || !into.len().is_multiple_of(PAGE_BYTES) {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        for (at, chunk) in into.chunks_mut(PAGE_BYTES).enumerate() {
            let page = from / PAGE + at as u64;
            match self.pages.get(&page) {
                Some(bytes) => chunk.copy_from_slice(bytes),
                None => return Err(io::Error::from_raw_os_error(libc::EFAULT)),
            }
        }
        Ok(())
    }
}

struct KeptSink {
    module: KeptModule,
    layer: MemoryLayerName,
    /// The pages the layer held in part when this bring began: a write of
    /// one of them is compared, never laid.
    held: std::collections::BTreeSet<u64>,
    /// How it was held before, until the bring ends.
    before: Mutex<Option<LayerState>>,
}

impl KeptSink {
    fn end(&self, state: LayerState) -> io::Result<()> {
        let taken = self
            .before
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if taken.is_none() {
            return Err(io::Error::other("the layer of memory is finished already"));
        }
        let mut layers = self.module.layers();
        let kept = layers
            .get_mut(&self.layer)
            .ok_or_else(|| io::Error::other("the layer was let go while it was brought"))?;
        kept.state = state;
        Ok(())
    }
}

impl PageSink for KeptSink {
    fn write(&self, from: u64, data: &[u8]) -> io::Result<()> {
        if !from.is_multiple_of(PAGE) || !data.len().is_multiple_of(PAGE_BYTES) {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        let mut layers = self.module.layers();
        let kept = layers
            .get_mut(&self.layer)
            .ok_or_else(|| io::Error::other("the layer was let go while it was brought"))?;
        let pages = || {
            data.chunks(PAGE_BYTES)
                .enumerate()
                .map(|(at, bytes)| (from / PAGE + at as u64, bytes))
        };
        // Judged whole before anything lands: other bytes over a held page
        // refuse the write, and nothing of it changes.
        for (page, bytes) in pages() {
            if self.held.contains(&page) && kept.pages.get(&page).map(Vec::as_slice) != Some(bytes)
            {
                return Err(io::Error::from_raw_os_error(libc::EIO));
            }
        }
        for (page, bytes) in pages() {
            if !self.held.contains(&page) {
                kept.pages.insert(page, bytes.to_vec());
            }
        }
        Ok(())
    }

    fn finish(&self) -> io::Result<()> {
        self.end(LayerState::Whole)
    }

    fn finish_covered(&self, covered_by: &[MemoryLayerName]) -> io::Result<()> {
        self.end(LayerState::InPart(covered_by.to_vec()))
    }
}

impl Drop for KeptSink {
    /// A bring not finished leaves the layer as it was held before it: a
    /// fill that failed leaves it held in part, still right under its
    /// coverers; a first bring leaves nothing.
    fn drop(&mut self) {
        let Some(before) = self
            .before
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        else {
            return;
        };
        let mut layers = self.module.layers();
        match before {
            LayerState::Receiving => {
                layers.remove(&self.layer);
            }
            state => {
                if let Some(kept) = layers.get_mut(&self.layer) {
                    kept.state = state;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(layer: &str) -> MemoryLayerName {
        MemoryLayerName::try_from(layer).expect("a name")
    }

    fn page(byte: u8) -> Vec<u8> {
        vec![byte; PAGE_BYTES]
    }

    #[test]
    fn a_fill_takes_the_same_bytes_as_nothing_refuses_others_and_lays_what_is_lacking() {
        let module = KeptModule::new();
        let layer = name("m-2");
        module.hold_in_part(&layer, BTreeMap::from([(0, page(1))]), vec![name("m-3")]);
        let sink = module.incoming(&layer).expect("a fill");
        sink.write(0, &page(1)).expect("the same bytes are nothing");
        sink.write(0, &[page(1), page(2)].concat())
            .expect("the same bytes over the held page, and a page lacking laid");
        let refused = sink.write(0, &[page(9), page(3)].concat());
        assert_eq!(
            refused
                .expect_err("other bytes over a held page")
                .raw_os_error(),
            Some(libc::EIO),
        );
        assert_eq!(
            module.pages_of(&layer).expect("held"),
            BTreeMap::from([(0, page(1)), (1, page(2))]),
            "nothing of a refused write lands, not even the page it lacked"
        );
        sink.finish().expect("whole");
        assert_eq!(module.state(&layer).expect("a state"), LayerState::Whole);
    }

    #[test]
    fn a_fill_that_fails_leaves_the_layer_in_part_under_its_coverers() {
        let module = KeptModule::new();
        let layer = name("m-2");
        module.hold_in_part(&layer, BTreeMap::from([(0, page(1))]), vec![name("m-3")]);
        let sink = module.incoming(&layer).expect("a fill");
        assert!(sink.write(0, &page(7)).is_err());
        drop(sink);
        assert_eq!(
            module.state(&layer).expect("a state"),
            LayerState::InPart(vec![name("m-3")])
        );
        let first = name("m-9");
        drop(module.incoming(&first).expect("a first bring"));
        assert_eq!(module.state(&first).expect("a state"), LayerState::Absent);
    }

    #[test]
    fn a_layer_only_received_takes_every_write_in_place_and_is_held_in_part_when_covered() {
        let module = KeptModule::new();
        let layer = name("m-1");
        let sink = module.incoming(&layer).expect("a bring");
        sink.write(0, &page(1)).expect("laid");
        sink.write(0, &page(2)).expect("written again in place");
        sink.finish_covered(&[name("m-2")]).expect("in part");
        assert_eq!(
            module.state(&layer).expect("a state"),
            LayerState::InPart(vec![name("m-2")])
        );
        assert_eq!(
            module.pages_of(&layer).expect("held"),
            BTreeMap::from([(0, page(2))])
        );
    }
}
