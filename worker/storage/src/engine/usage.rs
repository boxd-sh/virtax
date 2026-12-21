use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use super::cluster::DiskUsage;
use super::engine::Engine;
use super::store::escaped;

struct FileSystem {
    size: u64,
    used: u64,
}

fn file_system(path: &Path) -> Option<FileSystem> {
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: an all-zero statvfs is a valid value for the kernel to fill in.
    let mut seen: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: the path is a nul-terminated string and seen lives through the call.
    if unsafe { libc::statvfs(path.as_ptr(), &raw mut seen) } != 0 {
        return None;
    }
    let unit = seen.f_frsize;
    Some(FileSystem {
        size: seen.f_blocks.saturating_mul(unit),
        used: seen
            .f_blocks
            .saturating_sub(seen.f_bfree)
            .saturating_mul(unit),
    })
}

fn allocated(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| match entry.metadata() {
            Ok(metadata) if metadata.is_dir() => allocated(&entry.path()),
            Ok(metadata) => metadata.blocks().saturating_mul(512),
            Err(_) => 0,
        })
        .sum()
}

impl Engine {
    pub fn disk_usage(&self) -> DiskUsage {
        let shared = &self.shared;
        let disk = file_system(&shared.layers_root).unwrap_or(FileSystem { size: 0, used: 0 });
        let unpushed: u64 = self
            .open_layers()
            .iter()
            .map(|layer| layer.unpushed())
            .sum();
        let here = allocated(&shared.layers_root) + allocated(&shared.memory_root);
        let pushing = self.left_to_push();
        let pinned: u64 = self
            .pins
            .pinned()
            .iter()
            .filter(|name| !pushing.contains(name))
            .map(|name| allocated(&shared.layers_root.join(escaped(name.as_str()))))
            .sum();
        DiskUsage {
            size: disk.size,
            used: disk.used,
            unpushed,
            cached: here.saturating_sub(unpushed).saturating_sub(pinned) + self.unclaimed_bytes(),
        }
    }
}
