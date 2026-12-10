pub const NAME_SIZE: usize = 64;
pub const PATH_SIZE: usize = 4096;
pub const MOST_LAYERS: usize = 64;
/// The number of this ABI, as abi.h and abi.zig say it.
pub const VERSION: u32 = 3;

pub type Name = [u8; NAME_SIZE];
pub type Path = [u8; PATH_SIZE];

pub const NONE: u32 = 0;
pub const NO_SUCH_LAYER: u32 = 1;
pub const NO_SUCH_REGION: u32 = 2;
pub const LAYER_EXISTS: u32 = 3;
pub const NOT_SHARED: u32 = 4;
pub const NO_SUCH_MEMORY: u32 = 5;
pub const LAYER_IN_USE: u32 = 6;
pub const REGION_IN_USE: u32 = 7;
pub const LAYER_INCOMPLETE: u32 = 8;
pub const NOT_TOGETHER: u32 = 9;
pub const NO_ROOM: u32 = 10;

pub const PROVIDED: u32 = 0;
pub const SHARED: u32 = 1;
pub const OWN: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Layer {
    pub name: Name,
    pub is: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Region {
    pub name: Name,
    pub size: u64,
    pub depth: u32,
    pub reserved: u32,
    pub chain: [Layer; MOST_LAYERS],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Pages {
    pub from: u64,
    pub size: u64,
}

#[repr(C)]
pub struct Import {
    pub layer: Name,
    pub from: Path,
    pub failure: u32,
    pub reserved: u32,
}

#[repr(C)]
pub struct Create {
    pub size: u64,
    pub depth: u32,
    pub failure: u32,
    pub over: [Name; MOST_LAYERS],
    pub own: Name,
    pub missing: Name,
    pub region: Region,
}

#[repr(C)]
pub struct Export {
    pub layer: Name,
    pub to: Path,
    pub failure: u32,
    pub reserved: u32,
}

#[repr(C)]
pub struct Map {
    pub region: Name,
    pub into: Name,
    pub at: u64,
    pub failure: u32,
    pub reserved: u32,
}

#[repr(C)]
pub struct Freeze {
    pub failure: u32,
    pub reserved: u32,
    pub own: Name,
    pub region: Region,
}

#[repr(C)]
pub struct Merge {
    pub failure: u32,
    pub count: u32,
    pub layers: [Name; MOST_LAYERS],
    pub as_: Name,
    pub missing: Name,
    pub region: Region,
}

#[repr(C)]
pub struct Written {
    pub region: Name,
    pub runs: u64,
    pub capacity: u64,
    pub count: u64,
    pub from: u64,
    pub next: u64,
    pub failure: u32,
    pub reserved: u32,
}

#[repr(C)]
pub struct Read {
    pub region: Name,
    pub from: u64,
    pub size: u64,
    pub buffer: u64,
    pub zeros: u64,
    pub capacity: u64,
    pub count: u64,
    pub failure: u32,
    pub reserved: u32,
}

#[repr(C)]
pub struct Write {
    pub region: Name,
    pub from: u64,
    pub size: u64,
    pub buffer: u64,
    pub written: u64,
    pub failure: u32,
    pub reserved: u32,
}

#[repr(C)]
pub struct Receive {
    pub layer: Name,
    pub size: u64,
    pub failure: u32,
    pub reserved: u32,
}

#[repr(C)]
pub struct Holds {
    pub layer: Name,
    pub runs: u64,
    pub capacity: u64,
    pub count: u64,
    pub failure: u32,
    pub reserved: u32,
}

#[repr(C)]
pub struct Remove {
    pub region: Name,
    pub failure: u32,
    pub reserved: u32,
}

#[repr(C)]
pub struct Forget {
    pub layer: Name,
    pub failure: u32,
    pub reserved: u32,
}

#[repr(C)]
pub struct Open {
    pub layer: Name,
    pub size: u64,
    pub failure: u32,
    pub reserved: u32,
}

#[repr(C)]
pub struct Runs {
    pub runs: u64,
    pub capacity: u64,
    pub count: u64,
}

#[repr(C)]
pub struct Release {
    pub first: u64,
    pub count: u64,
    pub released: u64,
}

#[repr(C)]
pub struct PutAway {
    pub into: Path,
    pub keep: u64,
    pub keeping: u64,
    pub room: u64,
    pub failure: u32,
    pub reserved: u32,
}

#[repr(C)]
pub struct Held {
    pub in_memory: u64,
    pub put_away: u64,
    pub room: u64,
    pub layers: u64,
    pub regions: u64,
}

#[repr(C)]
pub struct Listed {
    pub region: Name,
    pub own: Name,
    pub memory: Name,
    pub size: u64,
    pub held: u64,
    pub away: u64,
    pub taken: u32,
    pub mapped: u32,
}

#[repr(C)]
pub struct LayerListed {
    pub name: Name,
    pub is: u32,
    pub origin: u32,
    pub whole: u32,
    pub under: u32,
    pub pages: u64,
    pub held: u64,
    pub away: u64,
}

/// Where a listed layer's pages come from, as LayerListed.origin says.
pub const FROM_FILE: u32 = 0;
pub const RECEIVED: u32 = 1;
pub const KEPT: u32 = 2;

#[repr(C)]
pub struct Layers {
    pub entries: u64,
    pub capacity: u64,
    pub from: u64,
    pub count: u64,
    pub total: u64,
}

#[repr(C)]
pub struct Regions {
    pub entries: u64,
    pub capacity: u64,
    pub from: u64,
    pub count: u64,
    pub total: u64,
}

#[repr(C)]
pub struct Take {
    pub memory: Name,
    pub size: u64,
    pub failure: u32,
    pub mode: u32,
}

/// Takes a memory open: write() may lay into it until the taker seals it.
pub const TAKE_OPEN: u32 = 1;

nix::ioctl_readwrite!(import, b'x', 1, Import);
nix::ioctl_readwrite!(create, b'x', 2, Create);
nix::ioctl_readwrite!(export, b'x', 3, Export);
nix::ioctl_readwrite!(map, b'x', 4, Map);
nix::ioctl_readwrite!(freeze, b'x', 5, Freeze);
nix::ioctl_readwrite!(written, b'x', 6, Written);
nix::ioctl_readwrite!(receive, b'x', 7, Receive);
nix::ioctl_readwrite!(holds, b'x', 8, Holds);
nix::ioctl_readwrite!(remove, b'x', 9, Remove);
nix::ioctl_readwrite!(forget, b'x', 10, Forget);
nix::ioctl_readwrite!(put_away, b'x', 11, PutAway);
nix::ioctl_readwrite!(held, b'x', 12, Held);
nix::ioctl_readwrite!(merge, b'x', 13, Merge);
nix::ioctl_readwrite!(read, b'x', 14, Read);
nix::ioctl_readwrite!(write, b'x', 15, Write);
nix::ioctl_readwrite!(regions, b'x', 16, Regions);
nix::ioctl_readwrite!(layers, b'x', 17, Layers);
nix::ioctl_readwrite!(take, b'x', 1, Take);
nix::ioctl_readwrite!(release, b'x', 2, Release);
nix::ioctl_none!(seal, b'x', 3);
nix::ioctl_readwrite!(outgoing, b'x', 1, Open);
nix::ioctl_readwrite!(incoming, b'x', 2, Open);
nix::ioctl_readwrite!(pages, b'x', 3, Runs);
nix::ioctl_none!(finish, b'x', 4);

/// # Safety
/// The type is made only of integers and arrays of them, so that all zeroes is a valid value.
pub unsafe trait Plain: Sized {
    fn zeroed() -> Box<Self> {
        // SAFETY: the trait's contract says all zeroes is a valid value of Self.
        unsafe { Box::<Self>::new_zeroed().assume_init() }
    }
}

macro_rules! plain {
    ($($t:ty),*) => {$(
        // SAFETY: the struct holds only integers and arrays of them.
        unsafe impl Plain for $t {}
    )*};
}

plain!(
    Import,
    Create,
    Export,
    Map,
    Freeze,
    Merge,
    Read,
    Write,
    Written,
    Receive,
    Holds,
    Remove,
    Forget,
    PutAway,
    Held,
    Open,
    Runs,
    Take,
    Listed,
    Regions,
    LayerListed,
    Layers
);
