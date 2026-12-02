mod abi;
mod control;
mod failures;
mod memory;
mod names;
mod pages;
mod region;
mod storage;

use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

pub use control::{Control, Held, Keeping, Told};
pub use failures::{
    CreateFailure, Error, ExportFailure, ForgetFailure, FreezeFailure, LayerExists, LayerInUse,
    LayerIncomplete, MergeFailure, NoSuchLayer, NoSuchMemory, NoSuchRegion, NotShared, NotTogether,
    OutgoingFailure, RegionInUse, RemoveFailure, Unencodable,
};
pub use memory::Memory;
pub use names::{BadName, MemoryLayerName, MemoryName, RegionName};
pub use pages::Pages;
pub use region::{Chain, Region, Under};
pub use storage::{Incoming, Outgoing, Storage};

pub const CONTROL: &str = "/dev/virtax-control";
pub const MEMORY: &str = "/dev/virtax-memory";
pub const STORAGE: &str = "/dev/virtax-storage";
pub const PAGE: u64 = 4096;

fn open_device(device: &Path) -> io::Result<File> {
    OpenOptions::new().read(true).write(true).open(device)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_module_is_built_from_the_c_and_the_zig() {
        let module = std::fs::read(concat!(env!("OUT_DIR"), "/module/virtax_host.ko")).unwrap();
        assert!(module.starts_with(b"\x7fELF"));
        for wanted in [
            &b"license=GPL"[..],
            b"vermagic=",
            b"virtax-control",
            b"virtax-memory",
            b"virtax-storage",
        ] {
            assert!(module.windows(wanted.len()).any(|window| window == wanted));
        }
    }

    #[test]
    fn the_arguments_have_the_sizes_the_module_reads() {
        assert_eq!(size_of::<abi::Layer>(), 72);
        assert_eq!(size_of::<abi::Region>(), 80 + abi::MOST_LAYERS * 72);
        assert_eq!(size_of::<abi::Import>(), 64 + 4096 + 8);
        assert_eq!(
            size_of::<abi::Create>(),
            16 + abi::MOST_LAYERS * 64 + 64 + 64 + size_of::<abi::Region>()
        );
        assert_eq!(size_of::<abi::Freeze>(), 8 + 64 + size_of::<abi::Region>());
        assert_eq!(size_of::<abi::Map>(), 64 + 64 + 8 + 8);
        assert_eq!(size_of::<abi::Written>(), 64 + 40 + 8);
        assert_eq!(size_of::<abi::Read>(), 64 + 48 + 8);
        assert_eq!(size_of::<abi::Take>(), 64 + 16);
        assert_eq!(size_of::<abi::Release>(), 24);
        assert_eq!(size_of::<abi::Receive>(), 64 + 16);
        assert_eq!(size_of::<abi::Holds>(), 64 + 24 + 8);
        assert_eq!(size_of::<abi::Remove>(), 64 + 8);
        assert_eq!(size_of::<abi::Forget>(), 64 + 8);
        assert_eq!(size_of::<abi::PutAway>(), 4096 + 32);
        assert_eq!(size_of::<abi::Held>(), 40);
        assert_eq!(size_of::<abi::Open>(), 64 + 16);
        assert_eq!(size_of::<abi::Runs>(), 24);
    }
}
