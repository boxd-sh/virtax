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
        if (copying.movesUp(chain, index, original)) return moveUp(chain, index, original, page);
        copying.before(original);
        kernel.page.copy(page, original);
    }
    const found = (try top_layer.keep(index, page)) orelse return error.OutOfMemory;
    return .{ .page = found, .displaced = if (found == page) from orelse kernel.page.zero() else null };
}

/// A page pinned to be written that a fault would copy up from the layer
/// just under the own one, which only this region is over (a freeze that
/// looks for pins has not reached it yet): the pinned page itself goes up,
/// still mapped wherever it is, and `copy`, a copy of it as it is, takes its
/// place below, as a freeze copies such a page down. A copy taken up would
/// leave the pin writing the layer below.
fn moveUp(chain: *const Chain, index: u64, pinned: *kernel.Page, copy: *kernel.Page) Layer.Error!Owned {
    const top_layer = chain.top();
    const under = chain.layers[chain.depth - 2];
    kernel.page.copy(copy, pinned);
    kernel.page.get(pinned);
    const found = top_layer.keep(index, pinned) catch |failure| {
        kernel.page.put(copy);
        return failure;
    };
    const kept = found orelse {
        kernel.page.put(copy);
        return error.OutOfMemory;
    };
    if (kept != pinned) {
        kernel.page.put(copy);
        return .{ .page = kept, .displaced = null };
    }
    if (kernel.store.set(under.store, index, copy) != 0) {
        if (kernel.store.take(top_layer.store, index)) |taken| kernel.page.put(taken);
        kernel.page.put(copy);
        return error.OutOfMemory;
    }
    return .{ .page = pinned, .displaced = null };
}

