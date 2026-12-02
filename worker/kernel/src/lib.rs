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
    OutgoingFailure, RegionInUse, RemoveFailure, Unencodable, WriteFailure,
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
    fn every_control_command_is_in_the_module_that_was_built() {
        let module = std::fs::read(concat!(env!("OUT_DIR"), "/module/virtax_host.ko")).unwrap();
        let commands = [
            (
                "import",
                nix::request_code_readwrite!(b'x', 1, size_of::<abi::Import>()),
            ),
            (
                "create",
                nix::request_code_readwrite!(b'x', 2, size_of::<abi::Create>()),
            ),
            (
                "export",
                nix::request_code_readwrite!(b'x', 3, size_of::<abi::Export>()),
            ),
            (
                "map",
                nix::request_code_readwrite!(b'x', 4, size_of::<abi::Map>()),
            ),
            (
                "freeze",
                nix::request_code_readwrite!(b'x', 5, size_of::<abi::Freeze>()),
            ),
            (
                "written",
                nix::request_code_readwrite!(b'x', 6, size_of::<abi::Written>()),
            ),
            (
                "receive",
                nix::request_code_readwrite!(b'x', 7, size_of::<abi::Receive>()),
            ),
            (
                "holds",
                nix::request_code_readwrite!(b'x', 8, size_of::<abi::Holds>()),
            ),
            (
                "remove",
                nix::request_code_readwrite!(b'x', 9, size_of::<abi::Remove>()),
            ),
            (
                "forget",
                nix::request_code_readwrite!(b'x', 10, size_of::<abi::Forget>()),
            ),
            (
                "put away",
                nix::request_code_readwrite!(b'x', 11, size_of::<abi::PutAway>()),
            ),
            (
                "held",
                nix::request_code_readwrite!(b'x', 12, size_of::<abi::Held>()),
            ),
            (
                "merge",
                nix::request_code_readwrite!(b'x', 13, size_of::<abi::Merge>()),
            ),
            (
                "read",
                nix::request_code_readwrite!(b'x', 14, size_of::<abi::Read>()),
            ),
            (
                "write",
                nix::request_code_readwrite!(b'x', 15, size_of::<abi::Write>()),
            ),
        ];
        let missing: Vec<_> = commands
            .iter()
            .filter(|(_, code)| {
                let bytes = u32::try_from(*code).unwrap().to_le_bytes();
                !module.windows(4).any(|window| window == bytes)
            })
            .map(|(name, code)| format!("{name} ({code:#x})"))
            .collect();
        assert!(
            missing.is_empty(),
            "the module was built without these commands, as this crate sends them: {missing:?}"
        );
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
        assert_eq!(size_of::<abi::Write>(), 64 + 32 + 8);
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
