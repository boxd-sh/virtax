const abi = @import("abi.zig");
const kernel = @import("kernel.zig");
const Layer = @import("Layer.zig");

const Chain = @This();

depth: u32,
layers: [abi.most_layers]*Layer,

pub fn top(chain: *const Chain) *Layer {
    return chain.layers[chain.depth - 1];
}

pub fn below(chain: *const Chain, index: u64, depth: u32) Layer.Error!?*kernel.Page {
    var level = depth;
    while (level > 0) {
        level -= 1;
        if (try chain.layers[level].lookup(index)) |page| return page;
    }
    return null;
}

pub const Owned = struct { page: *kernel.Page, displaced: ?*kernel.Page };

/// The own layer's page at `index`, copied up from the layers below when it
/// has none: `copying.before(original)` is called with the page below just
/// before it is copied, so that what may still write it lets go of it first.
pub fn owned(chain: *const Chain, index: u64, copying: anytype) Layer.Error!Owned {
    const top_layer = chain.top();
    if (try top_layer.lookup(index)) |page| {
        if (page != kernel.page.zero()) return .{ .page = page, .displaced = null };
        const fresh = kernel.page.new() orelse return error.OutOfMemory;
        const found = kernel.store.unzero(top_layer.store, index, fresh);
        if (found != fresh) kernel.page.put(fresh);
        return .{ .page = found orelse return error.OutOfMemory, .displaced = page };
    }
    const page = kernel.page.new() orelse return error.OutOfMemory;
    const from = chain.below(index, chain.depth - 1) catch |failure| {
        kernel.page.put(page);
        return failure;
    };
    if (from) |original| {
        copying.before(original);
        kernel.page.copy(page, original);
    }
    const found = (try top_layer.keep(index, page)) orelse return error.OutOfMemory;
    return .{ .page = found, .displaced = if (found == page) from orelse kernel.page.zero() else null };
}
