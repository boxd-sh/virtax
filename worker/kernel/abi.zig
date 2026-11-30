pub const name_size = 64;
pub const path_size = 4096;
pub const most_layers = 16;

pub const Name = [name_size]u8;
pub const Path = [path_size]u8;

pub const Failure = enum(u32) {
    none = 0,
    no_such_layer = 1,
    no_such_region = 2,
    layer_exists = 3,
    not_shared = 4,
    no_such_memory = 5,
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
    region: Region,
};

pub const Written = extern struct {
    region: Name,
    runs: u64,
    capacity: u64,
    count: u64,
    failure: Failure,
    reserved: u32,
};

pub const Take = extern struct {
    memory: Name,
    size: u64,
    failure: Failure,
    reserved: u32,
};

const kind = 'x';

fn readWrite(comptime number: u8, comptime T: type) u32 {
    return (3 << 30) | (@as(u32, @sizeOf(T)) << 16) | (@as(u32, kind) << 8) | number;
}

pub const control = struct {
    pub const import = readWrite(1, Import);
    pub const create = readWrite(2, Create);
    pub const @"export" = readWrite(3, Export);
    pub const map = readWrite(4, Map);
    pub const freeze = readWrite(5, Freeze);
    pub const written = readWrite(6, Written);
};

pub const memory = struct {
    pub const take = readWrite(1, Take);
};

comptime {
    for (.{ Import, Create, Export, Map, Freeze, Written, Take }) |T| {
        if (@sizeOf(T) >= 1 << 14) @compileError("an ioctl argument must stay under 16 KiB");
    }
}
