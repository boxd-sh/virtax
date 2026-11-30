const abi = @import("abi.zig");
const kernel = @import("kernel.zig");
const names = @import("names.zig");
const runs = @import("runs.zig");
const Layer = @import("Layer.zig");

const E = kernel.E;

export fn virtax_storage_open(name: *const abi.Name, incoming: bool, layer: **Layer, size: *u64) callconv(.c) c_int {
    kernel.lock.hold();
    defer kernel.lock.release();
    if (!names.isValid(name)) return -E.INVAL;
    const found = Layer.find(name) orelse return @backingInt(abi.Failure.no_such_layer);
    if (incoming) {
        if (found.origin != .received or found.isWhole()) return -E.PERM;
        if (@cmpxchgStrong(bool, &found.filling, false, true, .acq_rel, .monotonic) != null) return -E.BUSY;
    } else {
        if (found.is == .own) return @backingInt(abi.Failure.not_shared);
        if (!found.isWhole()) return -E.BUSY;
    }
    found.hold();
    layer.* = found;
    size.* = found.pages * kernel.page_size;
    return 0;
}

export fn virtax_storage_close(layer: *Layer, incoming: bool) callconv(.c) void {
    if (incoming) @atomicStore(bool, &layer.filling, false, .release);
    layer.put();
}

export fn virtax_storage_runs(layer: *Layer, to: u64, capacity: u64, count: *u64) callconv(.c) c_int {
    return runs.ofLayer(layer, to, capacity, count);
}

export fn virtax_storage_page(layer: *Layer, index: u64, bounce: *kernel.Page) callconv(.c) ?*kernel.Page {
    if (index >= layer.pages) return null;
    if (kernel.store.get(layer.store, index)) |page| return page;
    const file = layer.file orelse return null;
    if (kernel.store.isAbsent(layer.store, index)) return null;
    return if (kernel.file.readPage(file, index, bounce) > 0) bounce else null;
}

export fn virtax_storage_fill(layer: *Layer, index: u64, page: *?*kernel.Page) callconv(.c) c_int {
    if (index >= layer.pages) return -E.NOSPC;
    if (kernel.store.get(layer.store, index)) |found| {
        page.* = found;
        return 0;
    }
    const fresh = kernel.page.new() orelse return -E.NOMEM;
    page.* = (layer.keep(index, fresh) catch return -E.NOMEM) orelse return -E.NOMEM;
    return 0;
}

export fn virtax_storage_finish(layer: *Layer) callconv(.c) void {
    layer.markWhole();
}
