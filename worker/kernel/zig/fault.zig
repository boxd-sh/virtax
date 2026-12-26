const kernel = @import("kernel.zig");
const Away = @import("Away.zig");
const Chain = @import("Chain.zig");
const Layer = @import("Layer.zig");
const Memory = @import("Memory.zig");
const Region = @import("Region.zig");

const E = kernel.E;

/// A page copied up is unmapped everywhere before it is copied, not after:
/// every write to it from then on faults, waits for the bucket, and goes to
/// the own layer's copy.
const Copying = struct {
    region: *Region,
    index: u64,
    current: ?*kernel.Page,
    zapped: bool = false,

    /// Whether the page below, which a write would copy up, is to move up
    /// instead: held pinned to be written, and in the layer just under the
    /// own one, which only this region is over. One read of its count.
    /// One it moves is had by the region as pinned.
    pub fn movesUp(copying: *const Copying, chain: *const Chain, index: u64, original: *kernel.Page) bool {
        if (chain.depth < 2 or !kernel.page.isPinned(original)) return false;
        const below = chain.layers[chain.depth - 2];
        if (@atomicLoad(u32, &below.under, .monotonic) != 1 or kernel.store.get(below.store, index) != original) return false;
        copying.region.markPinned(index / 64, @as(u64, 1) << @intCast(index % 64));
        return true;
    }

    pub fn before(copying: *Copying, original: *kernel.Page) void {
        if (copying.current == null and !kernel.page.isMapped(original)) return;
        copying.region.zap(copying.index, 1);
        copying.zapped = true;
    }
};

fn served(region: *Region, index: u64, fault: *kernel.VmFault, write: bool, current: ?*kernel.Page) Layer.Error!u32 {
    const chain = @atomicLoad(*Chain, &region.chain, .acquire);
    if (!write) {
        const page = (try chain.below(index, chain.depth)) orelse kernel.page.zero();
        return kernel.page.insert(fault, page, false);
    }
    var copying = Copying{ .region = region, .index = index, .current = current };
    const own = try chain.owned(index, &copying);
    if (own.displaced != null) kernel.hooks.holdCopied();
    region.markWritten(index);
    const stale = !copying.zapped and if (current) |mapped|
        mapped != own.page
    else if (own.displaced) |displaced|
        kernel.page.isMapped(displaced)
    else
        false;
    if (stale) region.zap(index, 1);
    return kernel.page.insert(fault, own.page, true);
}

/// How many pages of memory serving the fault takes, as `served` takes them:
/// one brought back from where it is put away, one read from a layer's
/// file, and for a write the one made in the own layer, unless the own layer
/// has the page already. A page held as zeros is made anew for a write; a
/// read of a page no layer has maps the zero page, which takes none.
fn needed(region: *Region, index: u64, write: bool) u64 {
    const chain = @atomicLoad(*Chain, &region.chain, .acquire);
    var level = chain.depth;
    var first = true;
    while (level > 0) {
        level -= 1;
        const layer = chain.layers[level];
        var entry: u64 = 0;
        if (kernel.store.look(layer.store, index, &entry)) |page| {
            if (!write) return 0;
            if (first) return if (page == kernel.page.zero()) 1 else 0;
            return 1;
        }
        if (Away.slotOf(entry) != 0) return if (write and !first) 2 else 1;
        if (layer.origin == .file and index < layer.pages and !kernel.store.isAbsent(layer.store, index)) return if (write) 2 else 1;
        first = false;
    }
    return if (write) 1 else 0;
}

fn resident(chain: *const Chain, index: u64) ?*kernel.Page {
    var level = chain.depth;
    while (level > 0) {
        level -= 1;
        const layer = chain.layers[level];
        var entry: u64 = 0;
        if (kernel.store.look(layer.store, index, &entry)) |page| return page;
        if (Away.slotOf(entry) != 0) return null;
        if (layer.origin == .file and !kernel.store.isAbsent(layer.store, index)) return null;
    }
    return null;
}

fn bringing(region: *Region, index: u64) bool {
    const chain = @atomicLoad(*Chain, &region.chain, .acquire);
    var level = chain.depth;
    while (level > 0) {
        level -= 1;
        const layer = chain.layers[level];
        var entry: u64 = 0;
        if (kernel.store.look(layer.store, index, &entry) != null) return false;
        if (Away.slotOf(entry) != 0) return true;
    }
    return false;
}

fn around(memory: *Memory, region: *Region, offset: u64, index: u64, fault: *kernel.VmFault) void {
    const chain = @atomicLoad(*Chain, &region.chain, .acquire);
    const first = index & ~@as(u64, Away.run_pages - 1);
    var at = first;
    while (at < first + Away.run_pages and at < region.pages) : (at += 1) {
        if (at == index) continue;
        const near = offset - index + at;
        var located: u64 = 0;
        if (memory.locate(near, &located) != region or located != at) continue;
        const page = resident(chain, at) orelse continue;
        _ = kernel.page.insertNear(fault, @as(i64, @intCast(at)) - @as(i64, @intCast(index)), page);
    }
}

export fn virtax_fault(memory: *Memory, offset: u64, fault: *kernel.VmFault, write: bool, current: ?*kernel.Page) callconv(.c) c_int {
    var index: u64 = 0;
    const region = memory.locate(offset, &index) orelse return -E.FAULT;
    const bucket = Region.bucketOf(index);
    kernel.lock.holdBucket(region.table, bucket);
    if (Away.limited()) {
        const need = needed(region, index, write);
        if (need != 0) {
            kernel.lock.releaseBucket(region.table, bucket);
            if (!Away.roomNow(need)) {
                // page_mkwrite can neither drop its lock nor be retried: the
                // page is unmapped, so that the access faults again as not
                // present, through ->fault, which can.
                if (current != null) {
                    kernel.lock.holdBucket(region.table, bucket);
                    region.zap(index, 1);
                    kernel.lock.releaseBucket(region.table, bucket);
                    return @intCast(kernel.fault.nopage());
                }
                switch (kernel.fault.waiting(fault)) {
                    .not_at_all => return @intCast(kernel.fault.retry()),
                    // Nothing of the VMA, the memory or the region is touched
                    // once the lock is dropped: they may be gone.
                    .after_release => {
                        kernel.fault.release(fault);
                        _ = Away.room(need);
                        return @intCast(kernel.fault.retry());
                    },
                    .in_place => if (Away.room(need) != 0) return @intCast(kernel.fault.nopage()),
                }
            }
            kernel.lock.holdBucket(region.table, bucket);
        }
    }
    defer kernel.lock.releaseBucket(region.table, bucket);
    const brought = bringing(region, index);
    const answer = served(region, index, fault, write, current) catch |failure| return switch (failure) {
        error.OutOfMemory => -E.NOMEM,
        error.Unreadable => -E.IO,
    };
    if (brought) around(memory, region, offset, index, fault);
    return @intCast(answer);
}
