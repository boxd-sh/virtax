//! A disk layer as saved places hold it: each file is one segment of the
//! pool, named POOL-OFFSET, with the segment's own header in its first block.
//! A layer's disk is read through its map (the map a frozen layer was made
//! whole with, or a checkpoint of a live one), from the segments of its log.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

pub const BLOCK: u64 = 4096;
const CRC_AT: usize = BLOCK as usize - 4;
const VERSION: u16 = 1;
const EXTENT_BYTES: usize = 24;
const NO_PLACE: u64 = u64::MAX;
pub const SECTOR: u64 = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Log,
    Map,
    Memory,
    State,
    Checkpoint,
}

impl Kind {
    fn parse(byte: u8) -> Option<Self> {
        match byte {
            1 => Some(Kind::Log),
            2 => Some(Kind::Map),
            3 => Some(Kind::Memory),
            4 => Some(Kind::State),
            5 => Some(Kind::Checkpoint),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Log => "log",
            Kind::Map => "map",
            Kind::Memory => "memory",
            Kind::State => "state",
            Kind::Checkpoint => "checkpoint",
        }
    }
}

/// One saved segment, as its header says.
#[derive(Clone, Debug)]
pub struct Segment {
    pub path: PathBuf,
    pub kind: Kind,
    pub ordinal: u32,
    pub size: u64,
    pub layer: String,
    pub node: String,
}

/// Why a saved file is not a segment of any layer.
#[derive(Debug, PartialEq, Eq)]
pub enum NotSegment {
    Short,
    Checksum,
    Magic,
    Version(u16),
    Kind(u8),
    Names,
}

fn sealed(block: &[u8], magic: &[u8; 4]) -> Result<(), NotSegment> {
    if block.len() < BLOCK as usize {
        return Err(NotSegment::Short);
    }
    let sum = u32::from_le_bytes(
        block[CRC_AT..CRC_AT + 4]
            .try_into()
            .map_err(|_| NotSegment::Short)?,
    );
    if crc32c::crc32c(&block[..CRC_AT]) != sum {
        return Err(NotSegment::Checksum);
    }
    if &block[..4] != magic {
        return Err(NotSegment::Magic);
    }
    match u16::from_le_bytes([block[4], block[5]]) {
        VERSION => Ok(()),
        other => Err(NotSegment::Version(other)),
    }
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&b[at..at + 8]);
    u64::from_le_bytes(bytes)
}

/// The header of a segment, from its first block.
pub fn header(path: &Path, block: &[u8]) -> Result<Segment, NotSegment> {
    sealed(block, b"VXSG")?;
    let kind = Kind::parse(block[6]).ok_or(NotSegment::Kind(block[6]))?;
    let layer_len = usize::from(u16_at(block, 40));
    let node_len = usize::from(u16_at(block, 42));
    let names = block
        .get(48..48 + layer_len + node_len)
        .ok_or(NotSegment::Names)?;
    let layer = String::from_utf8(names[..layer_len].to_vec()).map_err(|_| NotSegment::Names)?;
    let node = String::from_utf8(names[layer_len..].to_vec()).map_err(|_| NotSegment::Names)?;
    Ok(Segment {
        path: path.to_owned(),
        kind,
        ordinal: u32_at(block, 8),
        size: u64_at(block, 16),
        layer,
        node,
    })
}

/// Every saved file under `dir` with its header, or why it has none.
pub fn segments(dir: &Path) -> Result<Vec<(PathBuf, Result<Segment, NotSegment>)>> {
    let mut found = Vec::new();
    let mut names: Vec<PathBuf> = fs::read_dir(dir)
        .with_context(|| dir.display().to_string())?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    name.contains('-') && !name.starts_with('.') && !name.ends_with(".tsv")
                })
        })
        .collect();
    names.sort();
    for path in names {
        let mut block = vec![0u8; BLOCK as usize];
        let read = fs::File::open(&path).and_then(|mut file| file.read(&mut block))?;
        block.truncate(read);
        let segment = header(&path, &block);
        found.push((path, segment));
    }
    Ok(found)
}

/// Where a layer's map comes from: the map it was made whole with, or one of
/// its two checkpoint slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapFrom {
    Whole,
    Checkpoint(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Extent {
    pub sector: u64,
    pub sectors: u64,
    /// Where its data is in the layer's log; none for zeros.
    pub place: Option<u64>,
}

#[derive(Debug)]
pub struct Map {
    /// The layer's tag: every batch of its log carries it.
    pub tag: u64,
    pub log_end: u64,
    pub next_seq: u64,
    pub extents: Vec<Extent>,
}

/// What a range of a layer's disk reads as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Piece {
    Log {
        sector: u64,
        sectors: u64,
        at: u64,
    },
    Zeros {
        sector: u64,
        sectors: u64,
    },
    /// Not in this layer: the layers under it have it.
    Below {
        sector: u64,
        sectors: u64,
    },
}

/// A disk layer read from saved segments.
pub struct Layer {
    pub name: String,
    pub map: Map,
    pub segment: u64,
    logs: BTreeMap<u32, PathBuf>,
}

/// Reads a stream laid over `parts` (in order), each holding its share
/// after its header block.
fn stream(parts: &[&Segment], from: u64, into: &mut [u8]) -> Result<()> {
    let Some(first) = parts.first() else {
        bail!("no segment holds the stream");
    };
    let room = first.size - BLOCK;
    let mut done = 0usize;
    while done < into.len() {
        let at = from + done as u64;
        let index = usize::try_from(at / room)?;
        let within = BLOCK + at % room;
        let step = usize::try_from((room - at % room).min((into.len() - done) as u64))?;
        let part = parts
            .get(index)
            .with_context(|| format!("the stream's segment {index} is not saved"))?;
        let mut file = fs::File::open(&part.path)?;
        file.seek(SeekFrom::Start(within))?;
        file.read_exact(&mut into[done..done + step])
            .with_context(|| part.path.display().to_string())?;
        done += step;
    }
    Ok(())
}

impl Layer {
    /// Layer `name` from the segments saved under `dir`, read through the map
    /// `from` names.
    pub fn open(dir: &Path, name: &str, from: MapFrom) -> Result<Self> {
        let mine: Vec<Segment> = segments(dir)?
            .into_iter()
            .filter_map(|(_, segment)| segment.ok())
            .filter(|segment| segment.layer == name)
            .collect();
        let Some(segment) = mine.first().map(|segment| segment.size) else {
            bail!("no saved segment is of layer {name}");
        };
        let mut logs = BTreeMap::new();
        for log in mine.iter().filter(|segment| segment.kind == Kind::Log) {
            if let Some(other) = logs.insert(log.ordinal, log.path.clone()) {
                bail!(
                    "segment {} of {name}'s log is saved twice: {} and {}",
                    log.ordinal,
                    other.display(),
                    log.path.display()
                );
            }
        }
        let mut parts: Vec<&Segment> = match from {
            MapFrom::Whole => mine
                .iter()
                .filter(|segment| segment.kind == Kind::Map)
                .collect(),
            MapFrom::Checkpoint(slot) => mine
                .iter()
                .filter(|segment| segment.kind == Kind::Checkpoint && segment.ordinal % 2 == slot)
                .collect(),
        };
        parts.sort_by_key(|segment| match from {
            MapFrom::Whole => segment.ordinal,
            MapFrom::Checkpoint(_) => segment.ordinal / 2,
        });
        if parts.is_empty() {
            bail!("no saved segment holds {name}'s {from:?} map");
        }
        let mut head = vec![0u8; BLOCK as usize];
        stream(&parts, 0, &mut head)?;
        sealed(&head, b"VXMP").map_err(|why| anyhow::anyhow!("{name}'s map header: {why:?}"))?;
        let tag = u64_at(&head, 8);
        let log_end = u64_at(&head, 16);
        let next_seq = u64_at(&head, 24);
        let count = usize::try_from(u64_at(&head, 32))?;
        let crc = u32_at(&head, 40);
        let mut body = vec![0u8; count * EXTENT_BYTES];
        stream(&parts, BLOCK, &mut body)?;
        if crc32c::crc32c(&body) != crc {
            bail!("{name}'s map does not match its checksum");
        }
        let mut extents = Vec::with_capacity(count);
        let mut end = 0;
        for at in (0..body.len()).step_by(EXTENT_BYTES) {
            let place = u64_at(&body, at + 16);
            let extent = Extent {
                sector: u64_at(&body, at),
                sectors: u64_at(&body, at + 8),
                place: (place != NO_PLACE).then_some(place),
            };
            if extent.sectors == 0 || extent.sector < end {
                bail!(
                    "{name}'s map has extents out of order at sector {}",
                    extent.sector
                );
            }
            end = extent.sector + extent.sectors;
            extents.push(extent);
        }
        Ok(Self {
            name: name.to_owned(),
            map: Map {
                tag,
                log_end,
                next_seq,
                extents,
            },
            segment,
            logs,
        })
    }

    /// The log segments saved, by ordinal.
    pub fn logs(&self) -> &BTreeMap<u32, PathBuf> {
        &self.logs
    }

    /// What the `sectors` sectors from `sector` read as, in order.
    pub fn pieces(&self, sector: u64, sectors: u64) -> Vec<Piece> {
        let extents = &self.map.extents;
        let mut out = Vec::new();
        let mut at = sector;
        let end = sector + sectors;
        let mut index = extents.partition_point(|extent| extent.sector + extent.sectors <= at);
        while at < end {
            match extents.get(index) {
                Some(extent) if extent.sector <= at => {
                    let count = (extent.sector + extent.sectors).min(end) - at;
                    out.push(match extent.place {
                        Some(place) => Piece::Log {
                            sector: at,
                            sectors: count,
                            at: place + (at - extent.sector) * SECTOR,
                        },
                        None => Piece::Zeros {
                            sector: at,
                            sectors: count,
                        },
                    });
                    at += count;
                    index += 1;
                }
                next => {
                    let until = next.map_or(end, |extent| extent.sector.min(end));
                    out.push(Piece::Below {
                        sector: at,
                        sectors: until - at,
                    });
                    at = until;
                }
            }
        }
        out
    }

    /// Reads `into.len()` bytes of the layer's log at `at`.
    pub fn log_read(&self, at: u64, into: &mut [u8]) -> Result<()> {
        let mut done = 0usize;
        while done < into.len() {
            let position = at + done as u64;
            let ordinal = u32::try_from(position / self.segment)?;
            let within = position % self.segment;
            let step = usize::try_from((self.segment - within).min((into.len() - done) as u64))?;
            let path = self.logs.get(&ordinal).with_context(|| {
                format!(
                    "segment {ordinal} of {}'s log (position {position}) is not saved",
                    self.name
                )
            })?;
            let mut file = fs::File::open(path)?;
            file.seek(SeekFrom::Start(within))?;
            file.read_exact(&mut into[done..done + step])
                .with_context(|| path.display().to_string())?;
            done += step;
        }
        Ok(())
    }

    /// Reads `len` bytes of the layer's disk at byte `offset`: what the layer
    /// does not have reads as zeros, and is answered as the sectors below.
    pub fn read(&self, offset: u64, len: u64) -> Result<(Vec<u8>, u64)> {
        if !offset.is_multiple_of(SECTOR) || !len.is_multiple_of(SECTOR) {
            bail!("{offset}+{len} is not in whole sectors");
        }
        let mut out = vec![0u8; usize::try_from(len)?];
        let mut below = 0;
        for piece in self.pieces(offset / SECTOR, len / SECTOR) {
            match piece {
                Piece::Log {
                    sector,
                    sectors,
                    at,
                } => {
                    let start = usize::try_from(sector * SECTOR - offset)?;
                    let end = start + usize::try_from(sectors * SECTOR)?;
                    self.log_read(at, &mut out[start..end])?;
                }
                Piece::Zeros { .. } => {}
                Piece::Below { sectors, .. } => below += sectors,
            }
        }
        Ok((out, below))
    }
}

/// Why a replay of a layer's log found no batch of the layer at a place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoBatch {
    /// The segment of the log there is not saved.
    NotSaved(u32),
    /// The block there is no batch descriptor, and why.
    NotADescriptor(String),
    /// A descriptor of another layer (its tag).
    OtherTag(u64),
    /// A descriptor of this layer, of another batch (its sequence).
    OtherSequence(u64),
    /// A descriptor whose batch would run past the segment's end.
    PastTheSegment,
    /// A batch whose data entry `entry` does not match its checksum.
    Torn { entry: usize },
}

/// Where a replay of a layer's log began and ended, and what stopped it.
#[derive(Debug)]
pub struct Replayed {
    pub from: u64,
    pub from_seq: u64,
    pub at: u64,
    pub seq: u64,
    pub batches: u64,
    /// Where it found no batch of the layer, and why: at its end, and at
    /// the first batch of the next segment, as a writer goes on there when
    /// a batch does not fit what is left of a segment.
    pub stopped: Vec<(u64, NoBatch)>,
}

const DESCRIPTOR_ENTRIES_AT: usize = 32;
const DESCRIPTOR_ENTRY_BYTES: usize = 24;

impl Layer {
    /// The batch of the layer's log at `at`, if it is batch `seq` and reads
    /// back whole: its length in the log, or why it is none. As the storage
    /// server's own replay reads it (`Replay::batch` in the engine).
    fn batch_at(&self, at: u64, seq: u64) -> Result<std::result::Result<u64, NoBatch>> {
        let ordinal = u32::try_from(at / self.segment)?;
        if !self.logs.contains_key(&ordinal) {
            return Ok(Err(NoBatch::NotSaved(ordinal)));
        }
        let mut block = vec![0u8; BLOCK as usize];
        self.log_read(at, &mut block)?;
        if let Err(why) = sealed(&block, b"VXLB") {
            return Ok(Err(NoBatch::NotADescriptor(format!("{why:?}"))));
        }
        let count = usize::from(u16_at(&block, 6));
        let tag = u64_at(&block, 8);
        let found = u64_at(&block, 16);
        let payload_blocks = u64::from(u32_at(&block, 24));
        if DESCRIPTOR_ENTRIES_AT + count * DESCRIPTOR_ENTRY_BYTES > CRC_AT {
            return Ok(Err(NoBatch::NotADescriptor(format!("{count} entries"))));
        }
        let mut entries = Vec::with_capacity(count);
        let mut data_sectors = 0u64;
        for index in 0..count {
            let entry = DESCRIPTOR_ENTRIES_AT + index * DESCRIPTOR_ENTRY_BYTES;
            let sectors = u64::from(u32_at(&block, entry + 8));
            match block[entry + 12] {
                1 => {
                    data_sectors += sectors;
                    entries.push(Some((sectors, u32_at(&block, entry + 16))));
                }
                2 => entries.push(None),
                other => {
                    return Ok(Err(NoBatch::NotADescriptor(format!(
                        "an entry of unknown kind {other}"
                    ))));
                }
            }
        }
        if (data_sectors * SECTOR).div_ceil(BLOCK) != payload_blocks {
            return Ok(Err(NoBatch::NotADescriptor(
                "its payload does not match its entries".to_owned(),
            )));
        }
        if tag != self.map.tag {
            return Ok(Err(NoBatch::OtherTag(tag)));
        }
        if found != seq {
            return Ok(Err(NoBatch::OtherSequence(found)));
        }
        let bytes = BLOCK * (1 + payload_blocks);
        if at % self.segment + bytes > self.segment {
            return Ok(Err(NoBatch::PastTheSegment));
        }
        let mut payload = vec![0u8; usize::try_from(payload_blocks * BLOCK)?];
        self.log_read(at + BLOCK, &mut payload)?;
        let mut offset = 0usize;
        for (index, entry) in entries.iter().enumerate() {
            if let Some((sectors, crc)) = entry {
                let len = usize::try_from(sectors * SECTOR)?;
                if crc32c::crc32c(&payload[offset..offset + len]) != *crc {
                    return Ok(Err(NoBatch::Torn { entry: index }));
                }
                offset += len;
            }
        }
        Ok(Ok(bytes))
    }

    /// Replays the layer's log from where its map was taken (`log_end`,
    /// batch `next_seq`) over the saved segments, every batch checked for
    /// the layer's tag, the next sequence and every data entry's checksum,
    /// up to where a writer stopped: a place with no batch of the layer
    /// there and none at the next segment's first batch either. As the
    /// storage server's own replay goes (`Replay::through_end`).
    pub fn replay(&self) -> Result<Replayed> {
        let segment = self.segment;
        let (mut at, mut seq) = (self.map.log_end, self.map.next_seq);
        let (from, from_seq) = (at, seq);
        let mut batches = 0u64;
        let mut ends: BTreeMap<u64, u64> = BTreeMap::new();
        let mut stopped: Vec<(u64, NoBatch)> = Vec::new();
        let mut turned = false;
        loop {
            match self.batch_at(at, seq)? {
                Ok(bytes) => {
                    at += bytes;
                    seq += 1;
                    batches += 1;
                    if at.is_multiple_of(segment) {
                        ends.insert((at - 1) / segment, at);
                        at += BLOCK;
                    }
                    turned = false;
                    stopped.clear();
                }
                Err(why) if turned => {
                    stopped.push((at, why));
                    at = ends.remove(&(at / segment - 1)).unwrap_or(at);
                    break;
                }
                Err(why) => {
                    stopped.push((at, why));
                    let ordinal = at / segment;
                    ends.insert(ordinal, at);
                    at = (ordinal + 1) * segment + BLOCK;
                    turned = true;
                }
            }
        }
        Ok(Replayed {
            from,
            from_seq,
            at,
            seq,
            batches,
            stopped,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEG: u64 = 1 << 20;

    fn sealed_block(mut block: Vec<u8>) -> Vec<u8> {
        let sum = crc32c::crc32c(&block[..CRC_AT]);
        block[CRC_AT..CRC_AT + 4].copy_from_slice(&sum.to_le_bytes());
        block
    }

    fn segment_header(kind: u8, ordinal: u32, layer: &str) -> Vec<u8> {
        let mut block = vec![0u8; BLOCK as usize];
        block[..4].copy_from_slice(b"VXSG");
        block[4..6].copy_from_slice(&VERSION.to_le_bytes());
        block[6] = kind;
        block[8..12].copy_from_slice(&ordinal.to_le_bytes());
        block[16..24].copy_from_slice(&SEG.to_le_bytes());
        block[40..42].copy_from_slice(&(layer.len() as u16).to_le_bytes());
        block[42..44].copy_from_slice(&1u16.to_le_bytes());
        block[48..48 + layer.len()].copy_from_slice(layer.as_bytes());
        block[48 + layer.len()] = b'w';
        sealed_block(block)
    }

    fn write(dir: &Path, name: &str, header: Vec<u8>, at: u64, data: &[u8]) {
        let mut file = header;
        file.resize(SEG as usize, 0);
        file[at as usize..at as usize + data.len()].copy_from_slice(data);
        fs::write(dir.join(name), file).expect("written");
    }

    fn map_stream(extents: &[(u64, u64, Option<u64>)]) -> Vec<u8> {
        let mut body = Vec::new();
        for (sector, sectors, place) in extents {
            body.extend_from_slice(&sector.to_le_bytes());
            body.extend_from_slice(&sectors.to_le_bytes());
            body.extend_from_slice(&place.unwrap_or(NO_PLACE).to_le_bytes());
        }
        let mut head = vec![0u8; BLOCK as usize];
        head[..4].copy_from_slice(b"VXMP");
        head[4..6].copy_from_slice(&VERSION.to_le_bytes());
        head[16..24].copy_from_slice(&(3 * SEG).to_le_bytes());
        head[24..32].copy_from_slice(&9u64.to_le_bytes());
        head[32..40].copy_from_slice(&(extents.len() as u64).to_le_bytes());
        head[40..44].copy_from_slice(&crc32c::crc32c(&body).to_le_bytes());
        let mut stream = sealed_block(head);
        stream.extend_from_slice(&body);
        stream
    }

    #[test]
    fn a_layer_s_disk_reads_through_its_map_from_the_saved_log() {
        let dir = tempfile::tempdir().expect("a directory");
        let layer = "lyr_test";
        let first = vec![7u8; 1024];
        let second = vec![9u8; 512];
        write(
            dir.path(),
            "storage-1-0",
            segment_header(1, 2, layer),
            BLOCK,
            &first,
        );
        write(
            dir.path(),
            "storage-2-0",
            segment_header(1, 3, layer),
            BLOCK,
            &second,
        );
        write(
            dir.path(),
            "storage-1-64",
            segment_header(1, 5, "lyr_other"),
            BLOCK,
            &[1u8; 512],
        );
        let map = map_stream(&[
            (0, 2, Some(2 * SEG + BLOCK)),
            (2, 1, None),
            (4, 1, Some(3 * SEG + BLOCK)),
        ]);
        write(
            dir.path(),
            "storage-2-128",
            segment_header(2, 0, layer),
            BLOCK,
            &map,
        );
        let read = Layer::open(dir.path(), layer, MapFrom::Whole).expect("opened");
        assert_eq!(read.map.next_seq, 9);
        assert_eq!(read.logs().len(), 2);
        let (bytes, below) = read.read(0, 6 * SECTOR).expect("read");
        assert_eq!(&bytes[..1024], &first[..]);
        assert_eq!(&bytes[1024..1536], &[0u8; 512][..]);
        assert_eq!(&bytes[2048..2560], &second[..]);
        assert_eq!(below, 2, "sectors 3 and 5 are below the layer");
        assert_eq!(
            read.pieces(1, 4),
            vec![
                Piece::Log {
                    sector: 1,
                    sectors: 1,
                    at: 2 * SEG + BLOCK + SECTOR
                },
                Piece::Zeros {
                    sector: 2,
                    sectors: 1
                },
                Piece::Below {
                    sector: 3,
                    sectors: 1
                },
                Piece::Log {
                    sector: 4,
                    sectors: 1,
                    at: 3 * SEG + BLOCK
                },
            ]
        );
    }

    #[test]
    fn a_file_whose_header_is_damaged_is_no_segment() {
        let mut block = segment_header(1, 0, "lyr_test");
        block[100] ^= 1;
        assert_eq!(
            header(Path::new("x-0"), &block).err(),
            Some(NotSegment::Checksum)
        );
    }

    #[test]
    fn a_map_that_does_not_match_its_checksum_is_refused() {
        let dir = tempfile::tempdir().expect("a directory");
        let mut map = map_stream(&[(0, 1, None)]);
        let last = map.len() - 1;
        map[last] ^= 1;
        write(
            dir.path(),
            "storage-1-0",
            segment_header(2, 0, "lyr_test"),
            BLOCK,
            &map,
        );
        assert!(Layer::open(dir.path(), "lyr_test", MapFrom::Whole).is_err());
    }

    const TAG: u64 = 0x7a6;

    /// A batch of the log as the storage server writes it: its descriptor
    /// block, then its data, each data entry with its checksum.
    fn batch(tag: u64, seq: u64, data: &[Vec<u8>]) -> Vec<u8> {
        let mut block = vec![0u8; BLOCK as usize];
        block[..4].copy_from_slice(b"VXLB");
        block[4..6].copy_from_slice(&VERSION.to_le_bytes());
        block[6..8].copy_from_slice(&(data.len() as u16).to_le_bytes());
        block[8..16].copy_from_slice(&tag.to_le_bytes());
        block[16..24].copy_from_slice(&seq.to_le_bytes());
        let total: usize = data.iter().map(Vec::len).sum();
        let blocks = (total as u64).div_ceil(BLOCK) as u32;
        block[24..28].copy_from_slice(&blocks.to_le_bytes());
        for (index, part) in data.iter().enumerate() {
            let at = DESCRIPTOR_ENTRIES_AT + index * DESCRIPTOR_ENTRY_BYTES;
            block[at..at + 8].copy_from_slice(&(index as u64 * 64).to_le_bytes());
            block[at + 8..at + 12]
                .copy_from_slice(&((part.len() as u64 / SECTOR) as u32).to_le_bytes());
            block[at + 12] = 1;
            block[at + 16..at + 20].copy_from_slice(&crc32c::crc32c(part).to_le_bytes());
        }
        let mut out = sealed_block(block);
        for part in data {
            out.extend_from_slice(part);
        }
        out.resize((BLOCK as usize) * (1 + blocks as usize), 0);
        out
    }

    /// A saved segment of `layer`'s log, `ordinal`, holding `parts` at their
    /// offsets within it.
    fn log_segment(dir: &Path, name: &str, ordinal: u32, layer: &str, parts: &[(u64, Vec<u8>)]) {
        let mut file = segment_header(1, ordinal, layer);
        file.resize(SEG as usize, 0);
        for (at, bytes) in parts {
            file[*at as usize..*at as usize + bytes.len()].copy_from_slice(bytes);
        }
        fs::write(dir.join(name), file).expect("written");
    }

    /// Checkpoint slot 0 of `layer`: an empty map taken at `log_end`, its
    /// next batch `next_seq`.
    fn checkpoint(dir: &Path, layer: &str, log_end: u64, next_seq: u64) {
        let mut head = vec![0u8; BLOCK as usize];
        head[..4].copy_from_slice(b"VXMP");
        head[4..6].copy_from_slice(&VERSION.to_le_bytes());
        head[8..16].copy_from_slice(&TAG.to_le_bytes());
        head[16..24].copy_from_slice(&log_end.to_le_bytes());
        head[24..32].copy_from_slice(&next_seq.to_le_bytes());
        head[40..44].copy_from_slice(&crc32c::crc32c(&[]).to_le_bytes());
        let mut file = segment_header(5, 0, layer);
        file.resize(SEG as usize, 0);
        let stream = sealed_block(head);
        file[BLOCK as usize..2 * BLOCK as usize].copy_from_slice(&stream);
        fs::write(dir.join("storage-1-512"), file).expect("written");
    }

    /// Three batches from the checkpoint: two in segment 2, the third at the
    /// first batch of segment 3 (as a batch goes on there when it does not
    /// fit what is left of segment 2).
    fn three_batches(dir: &Path, layer: &str, second: Vec<u8>) {
        let one = batch(TAG, 9, &[vec![1u8; 4096]]);
        let at_two = BLOCK + one.len() as u64;
        log_segment(
            dir,
            "storage-1-0",
            2,
            layer,
            &[(BLOCK, one), (at_two, second)],
        );
        log_segment(
            dir,
            "storage-2-0",
            3,
            layer,
            &[(BLOCK, batch(TAG, 11, &[vec![3u8; 1024], vec![4u8; 512]]))],
        );
        checkpoint(dir, layer, 2 * SEG + BLOCK, 9);
    }

    #[test]
    fn a_layer_s_log_replays_from_its_checkpoint_through_every_batch() {
        let dir = tempfile::tempdir().expect("a directory");
        let layer = "lyr_test";
        three_batches(dir.path(), layer, batch(TAG, 10, &[vec![2u8; 8192]]));
        let read = Layer::open(dir.path(), layer, MapFrom::Checkpoint(0)).expect("opened");
        let replayed = read.replay().expect("replayed");
        assert_eq!((replayed.from, replayed.from_seq), (2 * SEG + BLOCK, 9));
        assert_eq!(replayed.batches, 3, "{replayed:?}");
        assert_eq!(replayed.seq, 12);
        assert_eq!(
            replayed.at,
            3 * SEG + BLOCK + 2 * BLOCK,
            "after the third batch"
        );
        assert_eq!(
            replayed.stopped,
            vec![
                (
                    3 * SEG + 3 * BLOCK,
                    NoBatch::NotADescriptor("Checksum".to_owned())
                ),
                (4 * SEG + BLOCK, NoBatch::NotSaved(4)),
            ],
            "it ends where no batch follows in the segment nor at the next one's first"
        );
    }

    #[test]
    fn a_batch_of_another_layer_stops_the_replay_and_is_named() {
        let dir = tempfile::tempdir().expect("a directory");
        let layer = "lyr_test";
        three_batches(dir.path(), layer, batch(TAG + 1, 10, &[vec![2u8; 8192]]));
        let replayed = Layer::open(dir.path(), layer, MapFrom::Checkpoint(0))
            .expect("opened")
            .replay()
            .expect("replayed");
        assert_eq!(replayed.batches, 1, "only the first batch is the layer's");
        assert_eq!(replayed.seq, 10);
        assert_eq!(
            replayed.stopped.first(),
            Some(&(2 * SEG + 3 * BLOCK, NoBatch::OtherTag(TAG + 1))),
            "{replayed:?}"
        );
    }

    #[test]
    fn a_batch_whose_data_does_not_match_its_checksum_is_torn() {
        let dir = tempfile::tempdir().expect("a directory");
        let layer = "lyr_test";
        let mut second = batch(TAG, 10, &[vec![2u8; 8192]]);
        second[BLOCK as usize + 100] ^= 1;
        three_batches(dir.path(), layer, second);
        let replayed = Layer::open(dir.path(), layer, MapFrom::Checkpoint(0))
            .expect("opened")
            .replay()
            .expect("replayed");
        assert_eq!(replayed.batches, 1);
        assert_eq!(
            replayed.stopped.first(),
            Some(&(2 * SEG + 3 * BLOCK, NoBatch::Torn { entry: 0 })),
            "{replayed:?}"
        );
    }
}
