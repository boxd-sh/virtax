const std = @import("std");
const abi = @import("abi.zig");
const kernel = @import("kernel.zig");
const freeze = @import("freeze.zig");
const Away = @import("Away.zig");
const Chain = @import("Chain.zig");
const Layer = @import("Layer.zig");
const Region = @import("Region.zig");

/// Where the layers named lie one on the other in `chain`, bottom to top,
/// below its own layer; null when they do not.
pub fn find(chain: *const Chain, names: []const abi.Name) ?u32 {
    const below_own = chain.depth - 1;
    var at: u32 = 0;
    while (at + names.len <= below_own) : (at += 1) {
        for (names, 0..) |*name, offset| {
            if (!std.mem.eql(u8, &chain.layers[at + offset].name, name)) break;
        } else return at;
    }
    return null;
}

/// The `count` layers of `merging`'s chain from `at` up made into one shared
/// layer named `name` that takes their place: of each page it has the one of
/// the highest of them that has it, the very page, not a copy. A page one of
/// them has put away is brought back first. The machine runs on: faults go
/// on through the old chain until the new one is in place, and both give
/// the same bytes.
pub fn region(merging: *Region, at: u32, count: u32, name: abi.Name) Layer.Error!void {
    const old = merging.chain;
    const merged = Layer.create(name, .shared, .kept, merging.pages) orelse return error.OutOfMemory;
    errdefer merged.unlist();
    var level = at + count;
    while (level > at) {
        level -= 1;
        try gather(merged, old.layers[level]);
    }
    const chain = kernel.heap.make(Chain) orelse return error.OutOfMemory;
    chain.depth = old.depth - count + 1;
    @memcpy(chain.layers[0..at], old.layers[0..at]);
    chain.layers[at] = merged;
    @memcpy(chain.layers[at + 1 .. chain.depth], old.layers[at + count .. old.depth]);
    merged.under += 1;
    merged.hold();
    @atomicStore(*Chain, &merging.chain, chain, .release);
    freeze.waitForFaults(merging);
    for (old.layers[at .. at + count]) |layer| {
        layer.under -= 1;
        layer.put();
    }
    freeze.retire(old);
}

fn gather(into: *Layer, from: *Layer) Layer.Error!void {
    var index: u64 = 0;
    while (kernel.store.next(from.store, &index)) : (index += 1) {
        if (kernel.store.get(into.store, index) != null) continue;
        const page = kernel.store.get(from.store, index) orelse brought: {
            const slot = kernel.store.slot(from.store, index);
            if (slot == 0) continue;
            break :brought (try Away.bring(from, index, slot - 1)) orelse continue;
        };
        kernel.page.get(page);
        _ = (try into.keep(index, page)) orelse return error.OutOfMemory;
    }
}
