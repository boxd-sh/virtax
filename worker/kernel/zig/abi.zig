pub const name_size = 64;
pub const path_size = 4096;
pub const most_layers = 64;
/// The number of this ABI, as abi.h and src/abi.rs say it.
pub const version: u32 = 3;

pub const Name = [name_size]u8;
pub const Path = [path_size]u8;

pub const Failure = enum(u32) {
    none = 0,
    no_such_layer = 1,
    no_such_region = 2,
    layer_exists = 3,
    not_shared = 4,
    no_such_memory = 5,
    layer_in_use = 6,
    region_in_use = 7,
    layer_incomplete = 8,
    not_together = 9,
    no_room = 10,
};

pub const Is = enum(u32) {
    provided = 0,
    shared = 1,
    own = 2,
};

pub const Layer = extern struct {
    name: Name,
    is: Is,
    reserved: u32,
};

pub const Region = extern struct {
    name: Name,
    size: u64,
    depth: u32,
    reserved: u32,
    chain: [most_layers]Layer,
};

pub const Pages = extern struct {
    from: u64,
    size: u64,
};

pub const Import = extern struct {
    layer: Name,
    from: Path,
    failure: Failure,
    reserved: u32,
};

pub const Create = extern struct {
    size: u64,
    depth: u32,
    failure: Failure,
    over: [most_layers]Name,
    own: Name,
    missing: Name,
    region: Region,
};

pub const Export = extern struct {
    layer: Name,
    to: Path,
    failure: Failure,
    reserved: u32,
};

pub const Map = extern struct {
    region: Name,
    into: Name,
    at: u64,
    failure: Failure,
    reserved: u32,
};

pub const Freeze = extern struct {
    failure: Failure,
    reserved: u32,
    own: Name,
    region: Region,
};

pub const Merge = extern struct {
    failure: Failure,
    count: u32,
    layers: [most_layers]Name,
    as: Name,
    missing: Name,
    region: Region,
};

pub const Read = extern struct {
    region: Name,
    from: u64,
    size: u64,
    buffer: u64,
    zeros: u64,
    capacity: u64,
    count: u64,
    failure: Failure,
    reserved: u32,
};

pub const Write = extern struct {
    region: Name,
    from: u64,
    size: u64,
    buffer: u64,
    written: u64,
    failure: Failure,
    reserved: u32,
};

pub const Written = extern struct {
    region: Name,
    runs: u64,
    capacity: u64,
    count: u64,
    from: u64,
    next: u64,
    failure: Failure,
    reserved: u32,
};

pub const Receive = extern struct {
    layer: Name,
    size: u64,
    failure: Failure,
    reserved: u32,
};

pub const Holds = extern struct {
    layer: Name,
    runs: u64,
    capacity: u64,
    count: u64,
    failure: Failure,
    reserved: u32,
};

pub const Remove = extern struct {
    region: Name,
    failure: Failure,
    reserved: u32,
};

pub const Forget = extern struct {
    layer: Name,
    failure: Failure,
    reserved: u32,
};

pub const PutAway = extern struct {
    into: Path,
    keep: u64,
    keeping: u64,
    room: u64,
    failure: Failure,
    reserved: u32,
};

pub const Held = extern struct {
    in_memory: u64,
    put_away: u64,
    room: u64,
    layers: u64,
    regions: u64,
};

/// One region, as the regions listing tells it: its own layer's pages in
/// memory and put away, whether its memory is taken (by a vmm or the
/// worker) and whether any mapping of that memory exists.
pub const Listed = extern struct {
    region: Name,
    own: Name,
    memory: Name,
    size: u64,
    held: u64,
    away: u64,
    taken: u32,
    mapped: u32,
};

/// One layer, as the layers listing tells it: its name, what it is (own,
/// shared or provided) and where its pages come from (a file, received, or
/// kept in memory), whether it is whole, how many regions lie on it, and its
/// pages: in all, in memory and put away.
pub const LayerListed = extern struct {
    name: Name,
    is: Is,
    origin: u32,
    whole: u32,
    under: u32,
    pages: u64,
    held: u64,
    away: u64,
};

pub const Layers = extern struct {
    entries: u64,
    capacity: u64,
    from: u64,
    count: u64,
    total: u64,
};

pub const Regions = extern struct {
    entries: u64,
    capacity: u64,
    from: u64,
    count: u64,
    total: u64,
};

pub const Open = extern struct {
    layer: Name,
    size: u64,
    failure: Failure,
    reserved: u32,
};

pub const Runs = extern struct {
    runs: u64,
    capacity: u64,
    count: u64,
};

pub const Take = extern struct {
    memory: Name,
    size: u64,
    failure: Failure,
    mode: u32,
};

const kind = 'x';

fn readWrite(comptime number: u8, comptime T: type) u32 {
    return (3 << 30) | (@as(u32, @sizeOf(T)) << 16) | (@as(u32, kind) << 8) | number;
}

fn plain(comptime number: u8) u32 {
    return (@as(u32, kind) << 8) | number;
}

pub const control = struct {
    pub const import = readWrite(1, Import);
    pub const create = readWrite(2, Create);
    pub const @"export" = readWrite(3, Export);
    pub const map = readWrite(4, Map);
    pub const freeze = readWrite(5, Freeze);
    pub const written = readWrite(6, Written);
    pub const receive = readWrite(7, Receive);
    pub const holds = readWrite(8, Holds);
    pub const remove = readWrite(9, Remove);
    pub const forget = readWrite(10, Forget);
    pub const put_away = readWrite(11, PutAway);
    pub const held = readWrite(12, Held);
    pub const merge = readWrite(13, Merge);
    pub const read = readWrite(14, Read);
    pub const write = readWrite(15, Write);
    pub const regions = readWrite(16, Regions);
    pub const layers = readWrite(17, Layers);
};

pub const memory = struct {
    pub const take = readWrite(1, Take);
};

pub const storage = struct {
    pub const outgoing = readWrite(1, Open);
    pub const incoming = readWrite(2, Open);
    pub const pages = readWrite(3, Runs);
    pub const finish = plain(4);
};

comptime {
    for (.{ Import, Create, Export, Map, Freeze, Merge, Read, Write, Written, Receive, Holds, Remove, Forget, PutAway, Held, Open, Runs, Take }) |T| {
        if (@sizeOf(T) >= 1 << 14) @compileError("an ioctl argument must stay under 16 KiB");
    }
}
