pub const NAME_SIZE: usize = 64;
pub const PATH_SIZE: usize = 4096;
pub const MOST_LAYERS: usize = 16;

pub type Name = [u8; NAME_SIZE];
pub type Path = [u8; PATH_SIZE];

pub const NONE: u32 = 0;
pub const NO_SUCH_LAYER: u32 = 1;
pub const NO_SUCH_REGION: u32 = 2;
pub const LAYER_EXISTS: u32 = 3;
pub const NOT_SHARED: u32 = 4;
pub const NO_SUCH_MEMORY: u32 = 5;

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
    pub region: Region,
}

#[repr(C)]
pub struct Written {
    pub region: Name,
    pub runs: u64,
    pub capacity: u64,
    pub count: u64,
    pub failure: u32,
    pub reserved: u32,
}

#[repr(C)]
pub struct Take {
    pub memory: Name,
    pub size: u64,
    pub failure: u32,
    pub reserved: u32,
}

nix::ioctl_readwrite!(import, b'x', 1, Import);
nix::ioctl_readwrite!(create, b'x', 2, Create);
nix::ioctl_readwrite!(export, b'x', 3, Export);
nix::ioctl_readwrite!(map, b'x', 4, Map);
nix::ioctl_readwrite!(freeze, b'x', 5, Freeze);
nix::ioctl_readwrite!(written, b'x', 6, Written);
nix::ioctl_readwrite!(take, b'x', 1, Take);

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

plain!(Import, Create, Export, Map, Freeze, Written, Take);
