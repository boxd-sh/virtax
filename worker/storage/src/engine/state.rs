use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use super::EngineError;
use super::cluster::{AnyLayer, PointId, Told};
use super::engine::Engine;
use super::format::{BLOCK, BLOCK_U64, SegmentKind, StateHeader, data_crc, tag};
use super::place::{PoolPlace, Stream, flush_all};

const MAX_STATE: u64 = 1 << 30;
const TRIES: u32 = 3;

impl Engine {
    pub fn keep_state(&self, point: &PointId, state: &[u8]) -> Result<(), EngineError> {
        let any = AnyLayer::State(point.clone());
        let len = state.len() as u64;
        if len > MAX_STATE {
            return Err(EngineError::Invalid(format!(
                "the state of point {point} is {len} bytes, more than the {MAX_STATE} a state may be"
            )));
        }
        let segments = self.shared.cluster.state(point)?;
        let found = self.shared.pools.find(&any, &segments)?;
        if found.sealed > 0 || found.held_elsewhere > 0 {
            return match self.read_state(point, &found.state) {
                Ok(kept) if kept == state => {
                    self.shared.tell(Told::Kept(point.clone()));
                    Ok(())
                }
                Ok(_) | Err(_) => Err(EngineError::Invalid(format!(
                    "point {point} has another state in the pool already"
                ))),
            };
        }
        let layout = self.state_layout();
        let mut places = found.state;
        for ordinal in 0..layout.segments_for(BLOCK_U64 + len) {
            if let Entry::Vacant(vacant) = places.entry(ordinal) {
                let segment = self.shared.cluster.segment(any.clone())?;
                vacant.insert(self.shared.pools.take(
                    segment,
                    SegmentKind::State,
                    ordinal,
                    &any,
                )?);
            }
        }
        let mut stream = StateHeader {
            tag: tag(point.as_str()),
            len,
            crc: data_crc(state),
        }
        .encode();
        stream.extend_from_slice(state);
        stream.resize(stream.len().next_multiple_of(BLOCK), 0);
        let all: Vec<&PoolPlace> = places.values().collect();
        let mut tries = 0;
        loop {
            let mark = self.shared.pools.mark();
            let written = layout
                .write(&places, 0, &stream)
                .and_then(|()| flush_all(&all, mark).map_err(EngineError::from));
            match written {
                Ok(()) => break,
                Err(EngineError::Pool(failure)) if tries < TRIES => {
                    tracing::warn!(%point, %failure, "a point's state was not made safe; writing it again");
                    tries += 1;
                }
                Err(error) => return Err(error),
            }
        }
        tracing::info!(%point, bytes = len, segments = places.len(), "a point's state is in the pool");
        self.shared.tell(Told::Kept(point.clone()));
        Ok(())
    }

    pub fn fetch_state(&self, point: &PointId) -> Result<Vec<u8>, EngineError> {
        let any = AnyLayer::State(point.clone());
        let segments = self.shared.cluster.state(point)?;
        let found = self.shared.pools.find(&any, &segments)?;
        let state = self.read_state(point, &found.state)?;
        tracing::info!(%point, bytes = state.len(), "a point's state was brought from the pool");
        self.shared.tell(Told::Fetched {
            point: point.clone(),
            state: state.clone(),
        });
        Ok(state)
    }

    fn state_layout(&self) -> Stream {
        Stream {
            segment: self.shared.segment,
        }
    }

    fn read_state(
        &self,
        point: &PointId,
        places: &BTreeMap<u32, PoolPlace>,
    ) -> Result<Vec<u8>, EngineError> {
        let any = AnyLayer::State(point.clone());
        let not_whole = || EngineError::NotWhole(any.clone());
        if !places.contains_key(&0) {
            return Err(not_whole());
        }
        let layout = self.state_layout();
        let mut head = vec![0; BLOCK];
        layout.read(places, 0, &mut head)?;
        let header = StateHeader::decode(&head).map_err(|_| not_whole())?;
        if header.tag != tag(point.as_str()) || header.len > MAX_STATE {
            return Err(not_whole());
        }
        let wanted = layout.segments_for(BLOCK_U64 + header.len);
        if (0..wanted).any(|ordinal| !places.contains_key(&ordinal)) {
            return Err(not_whole());
        }
        let mut state = vec![0; header.len.next_multiple_of(BLOCK_U64) as usize];
        layout.read(places, BLOCK_U64, &mut state)?;
        state.truncate(header.len as usize);
        if data_crc(&state) != header.crc {
            return Err(EngineError::Corrupt(
                any,
                "it does not match its checksum".to_owned(),
            ));
        }
        Ok(state)
    }
}
