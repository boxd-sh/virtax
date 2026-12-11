//! Reads a dm-log-writes log (drivers/md/dm-log-writes.c, Linux 6.8) and
//! replays its entries onto an image file.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

pub const FLUSH: u64 = 1;
pub const FUA: u64 = 2;
pub const DISCARD: u64 = 4;
pub const MARK: u64 = 8;

const MAGIC: u64 = 0x6a73_6677_7368_72;
const ENTRY: usize = 32;

#[derive(Debug, Clone)]
pub struct Entry {
    /// Where the write goes on the device, in bytes.
    pub offset: u64,
    /// How many bytes it writes (or discards).
    pub length: u64,
    pub flags: u64,
    /// Where its data starts in the log file, in bytes.
    pub data: u64,
    pub mark: Option<String>,
}

impl Entry {
    pub fn is(&self, flag: u64) -> bool {
        self.flags & flag != 0
    }

    pub fn writes(&self) -> bool {
        self.length > 0 && !self.is(DISCARD) && !self.is(MARK)
    }
}

pub struct Log {
    pub file: File,
    pub sectorsize: u64,
    pub entries: Vec<Entry>,
}

fn le64(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("eight bytes"))
}

impl Log {
    pub fn read(path: &std::path::Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let mut head = [0u8; 4096];
        file.read_exact_at(&mut head[..512], 0)?;
        if le64(&head, 0) != MAGIC {
            return Err(io::Error::other("not a dm-log-writes log (bad magic)"));
        }
        let version = le64(&head, 8);
        if version != 1 {
            return Err(io::Error::other(format!("log version {version}, not 1")));
        }
        let count = le64(&head, 16);
        let sectorsize = u64::from(u32::from_le_bytes(head[24..28].try_into().expect("four")));
        let mut entries = Vec::with_capacity(count as usize);
        let mut at = sectorsize;
        let size = file.metadata()?.len();
        for index in 0..count {
            if at + sectorsize > size {
                return Err(io::Error::other(format!(
                    "the log ends inside entry {index} of {count}"
                )));
            }
            let mut block = vec![0u8; sectorsize as usize];
            file.read_exact_at(&mut block, at)?;
            let sector = le64(&block, 0);
            let sectors = le64(&block, 8);
            let flags = le64(&block, 16);
            let data_len = le64(&block, 24) as usize;
            let mark = (flags & MARK != 0).then(|| {
                let end = (ENTRY + data_len).min(block.len());
                String::from_utf8_lossy(&block[ENTRY..end])
                    .trim_end_matches('\0')
                    .to_owned()
            });
            at += sectorsize;
            let entry = Entry {
                offset: sector * sectorsize,
                length: sectors * sectorsize,
                flags,
                data: at,
                mark,
            };
            if flags & DISCARD == 0 {
                at += sectors * sectorsize;
            }
            entries.push(entry);
        }
        Ok(Self {
            file,
            sectorsize,
            entries,
        })
    }

    /// Writes entry `index` onto `image`, leaving out the bytes in `hole`
    /// (an offset range on the device), if any.
    pub fn apply(&self, index: usize, image: &File, hole: Option<(u64, u64)>) -> io::Result<()> {
        let entry = &self.entries[index];
        if entry.is(MARK) || entry.length == 0 {
            return Ok(());
        }
        if entry.is(DISCARD) {
            let zeros = vec![0u8; 1 << 20];
            let mut done = 0;
            while done < entry.length {
                let step = (entry.length - done).min(zeros.len() as u64);
                image.write_all_at(&zeros[..step as usize], entry.offset + done)?;
                done += step;
            }
            return Ok(());
        }
        let mut buffer = vec![0u8; 1 << 20];
        let mut done = 0;
        while done < entry.length {
            let step = (entry.length - done).min(buffer.len() as u64);
            let chunk = &mut buffer[..step as usize];
            self.file.read_exact_at(chunk, entry.data + done)?;
            let from = entry.offset + done;
            match hole {
                Some((start, end)) if start < from + step && end > from => {
                    let cut_start = start.saturating_sub(from).min(step) as usize;
                    let cut_end = (end - from).min(step) as usize;
                    if cut_start > 0 {
                        image.write_all_at(&chunk[..cut_start], from)?;
                    }
                    if cut_end < chunk.len() {
                        image.write_all_at(&chunk[cut_end..], from + cut_end as u64)?;
                    }
                }
                _ => image.write_all_at(chunk, from)?,
            }
            done += step;
        }
        Ok(())
    }
}
