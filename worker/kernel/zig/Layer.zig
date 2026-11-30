const abi = @import("abi.zig");
const kernel = @import("kernel.zig");
const list = @import("list.zig");

const Layer = @This();

pub const Origin = enum { file, received, kept };
pub const Error = error{ OutOfMemory, Unreadable };

name: abi.Name,
is: abi.Is,
origin: Origin,
store: *kernel.Store,
file: ?*kernel.File,
pages: u64,
whole: bool,
filling: bool,
under: u32,
refs: u32,
next: ?*Layer,

pub var all: ?*Layer = null;

pub fn find(wanted: *const abi.Name) ?*Layer {
    return list.find(Layer, all, wanted);
}

pub fn create(name: abi.Name, is: abi.Is, origin: Origin, pages: u64) ?*Layer {
    const layer = kernel.heap.make(Layer) orelse return null;
    layer.* = .{
        .name = name,
        .is = is,
        .origin = origin,
        .store = kernel.store.new() orelse {
            kernel.heap.free(layer);
            return null;
        },
        .file = null,
        .pages = pages,
        .whole = origin != .received,
        .filling = false,
        .under = 0,
        .refs = 1,
        .next = all,
    };
    all = layer;
    return layer;
}

pub fn hold(layer: *Layer) void {
    _ = @atomicRmw(u32, &layer.refs, .Add, 1, .monotonic);
}

pub fn put(layer: *Layer) void {
    if (@atomicRmw(u32, &layer.refs, .Sub, 1, .acq_rel) != 1) return;
    kernel.store.free(layer.store);
    if (layer.file) |file| kernel.file.close(file);
    kernel.heap.free(layer);
}

pub fn unlist(layer: *Layer) void {
    list.unlink(Layer, "next", &all, layer);
    layer.put();
}

pub fn isWhole(layer: *const Layer) bool {
    return @atomicLoad(bool, &layer.whole, .acquire);
}

pub fn markWhole(layer: *Layer) void {
    @atomicStore(bool, &layer.whole, true, .release);
}

pub fn keep(layer: *Layer, index: u64, page: *kernel.Page) Error!?*kernel.Page {
    var failed: c_int = 0;
    const found = kernel.store.offer(layer.store, index, page, &failed);
    if (found != page) kernel.page.put(page);
    if (failed != 0) return error.OutOfMemory;
    return found;
}

pub fn lookup(layer: *Layer, index: u64) Error!?*kernel.Page {
    return switch (layer.origin) {
        .file => layer.fromFile(index),
        .received, .kept => kernel.store.get(layer.store, index),
    };
}

fn fromFile(layer: *Layer, index: u64) Error!?*kernel.Page {
    if (index >= layer.pages) return null;
    if (kernel.store.get(layer.store, index)) |page| return page;
    if (kernel.store.isAbsent(layer.store, index)) return null;
    const page = kernel.page.new() orelse return error.OutOfMemory;
    const read = kernel.file.readPage(layer.file.?, index, page);
    if (read <= 0) {
        kernel.page.put(page);
        if (read < 0) return error.Unreadable;
        kernel.store.markAbsent(layer.store, index);
        return null;
    }
    return layer.keep(index, page);
}
