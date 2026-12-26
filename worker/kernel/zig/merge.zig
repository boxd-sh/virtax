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
/// layer named `name` that takes their place: of each page of the region it
/// has the one of the highest of them that has it, the very page, not a
/// copy. A page one of them has put away is brought back first (most of them
/// already were, by [`bringBack`], before the module's lock was taken). The
/// machine runs on: faults go on through the old chain until the new one is
/// in place, and both give the same bytes.
pub fn region(merging: *Region, at: u32, count: u32, name: abi.Name) Layer.Error!void {
    const old = merging.chain;
    const merged = Layer.create(name, .shared, .kept, merging.pages) orelse return error.OutOfMemory;
    errdefer merged.unlistLater();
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

/// Brings back the pages put away that a merge of `layers` (lowest first)
/// in a region of `pages` will take, as a fault would, with the module's
/// lock not held, while eviction and the module's other calls go on: the
/// highest layer's first, then each lower one's at an index no higher one
/// has, a page or a page put away, as gather takes them. Eviction leaves the
/// layers' pages meanwhile (Layer.merging) and is nudged to make room
/// elsewhere. So a merge holds no more in memory than the merged layer, as
/// it always did; what changes is that no one waits on the module's lock
/// while they are read. Stops, leaving the rest to the merge itself, when a
/// page cannot be read.
pub fn bringBack(layers: []const *Layer, pages: u64) void {
    var level = layers.len;
    while (level > 0) {
        level -= 1;
        const layer = layers[level];
        const higher = layers[level + 1 ..];
        var index: u64 = 0;
        while (kernel.store.next(layer.store, &index)) : (index += 1) {
            if (index >= pages) break;
            if (kernel.store.get(layer.store, index) != null or hidden(higher, index)) continue;
            // The run read with it goes only as far as gather takes.
            var span: u64 = 1;
            while (span < Away.run_pages and (index + span) % Away.run_pages != 0 and index + span < pages and !hidden(higher, index + span)) span += 1;
            // Looked for again while the entry changes, as storePage does.
            while (true) {
                var entry: u64 = 0;
                if (kernel.store.look(layer.store, index, &entry) != null) break;
                if (Away.slotOf(entry) == 0) break;
                if ((Away.bringRun(layer, index, entry, span) catch return) != null) break;
            }
            Away.nudge();
        }
    }
}

/// Whether one of `higher` has page `index`, in memory or put away: gather
/// then takes that one, not a lower layer's.
fn hidden(higher: []const *Layer, index: u64) bool {
    for (higher) |layer| {
        var entry: u64 = 0;
        if (kernel.store.look(layer.store, index, &entry) != null) return true;
        if (Away.slotOf(entry) != 0) return true;
    }
    return false;
}

fn gather(into: *Layer, from: *Layer) Layer.Error!void {
    var index: u64 = 0;
    while (kernel.store.next(from.store, &index)) : (index += 1) {
        // A layer below may be larger than the region: what lies past the
        // region's pages is no page of the merged layer.
        if (index >= into.pages) break;
        if (kernel.store.get(into.store, index) != null) continue;
        const page = (try from.storePage(index)) orelse continue;
        kernel.page.get(page);
        _ = (try into.keep(index, page)) orelse return error.OutOfMemory;
    }
}
