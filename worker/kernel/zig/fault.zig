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

    /// The page below needs unmapping only where this region may map it:
    /// the fault's own mapping has it, or a read fault of the region mapped
    /// it, or a freeze left it there. Other regions that map it (machines
    /// started from the same point) have it in mappings of their own.
    pub fn before(copying: *Copying) void {
        if (copying.zapped) return;
        if (copying.current == null and !copying.region.mayMapBelow(copying.index)) return;
        copying.region.zap(copying.index, 1);
        copying.zapped = true;
    }
};

/// The pages of a run a write copies up together, aligned: a quarter of a
/// bucket's word, so the run's pages are all under the fault's bucket.
const run_pages = 16;

/// How many of a run's pages must be the own layer's already before a write
/// that must unmap its page below copies up the rest of the run with it. A
/// machine writing fewer than this a run (sparse) copies up only what it
/// writes, and keeps all its sharing; one writing densely unmaps about
/// `copy_run_after + 1` times a run instead of `run_pages`, for at most
/// `run_pages - copy_run_after - 1` pages a run more than it writes, all of
/// them pages it maps from below: a run taken whole holds at most 16 / 6,
/// under three times, the pages written in it.
const copy_run_after = 5;

/// The page of the not yet own page `at` of a run, copied up with a write
/// to its run: mapped from below by this region, so unmapped by the write's
/// zap of the run, and in memory in a layer below (none is brought back or
/// read from a file for a page not written).
fn runCopyable(region: *const Region, chain: *const Chain, at: u64) ?*kernel.Page {
    if (!region.mayMapBelow(at)) return null;
    var entry: u64 = 0;
    if (kernel.store.look(chain.top().store, at, &entry) != null or Away.slotOf(entry) != 0) return null;
    return resident(chain, at);
}

/// Under the fault's bucket, before `index` is copied up for a write that
/// must unmap its page below: when at least `copy_run_after` pages of its
/// run are the own layer's already, the run's other pages this region maps
/// from below and holds in memory are unmapped with it, a zap a stretch (an
/// own page between stretches stays mapped). Answers the pages to take, one
/// bit each from the run's first, for `takeRun` once the write's own page is
/// made: 0 when the run is not taken.
///
/// Taken only as far as keep has room for them as it stands, since making
/// room would need other buckets. That is read under the fault's bucket, not
/// the module's lock, so faults taking runs at once may each pass it: at most
/// `run_pages - 1` pages over room for each such fault, so 15 times the
/// host's processors (7.5 MiB on 128), which eviction then makes up.
fn planRun(region: *Region, chain: *const Chain, index: u64) u16 {
    const first = index & ~@as(u64, run_pages - 1);
    const end = @min(first + run_pages, region.pages);
    var own: u64 = 0;
    var copyable: u64 = 0;
    var taken: u16 = 0;
    var at = first;
    while (at < end) : (at += 1) {
        var entry: u64 = 0;
        if (kernel.store.look(chain.top().store, at, &entry) != null or Away.slotOf(entry) != 0) {
            own += 1;
        } else if (at != index and runCopyable(region, chain, at) != null) {
            copyable += 1;
            taken |= @as(u16, 1) << @intCast(at - first);
        }
    }
    if (own < copy_run_after or copyable == 0) return 0;
    if (Away.limited() and !Away.fits(copyable + 1)) return 0;
    const unmapped = taken | (@as(u16, 1) << @intCast(index - first));
    at = first;
    while (at < end) {
        if (unmapped & (@as(u16, 1) << @intCast(at - first)) == 0) {
            at += 1;
            continue;
        }
        const from = at;
        while (at < end and unmapped & (@as(u16, 1) << @intCast(at - first)) != 0) at += 1;
        region.zap(from, at - from);
    }
    return taken;
}

/// Under the fault's bucket, once the write's own page is made: copies up
/// the pages `planRun` took, each into a page free at once, never one that
/// would wait. The run is a favour, so it never takes what a write needs:
/// it stops at the first page the host cannot give at once, and the pages
/// not taken stay below, unmapped, to fault in as any page does. Their bits
/// in `copied` say which were taken, for `mapRun` to map them writable and
/// mark them written once the fault is served.
fn takeRun(region: *Region, chain: *const Chain, index: u64, taken: u16, copied: *u16) void {
    const first = index & ~@as(u64, run_pages - 1);
    var bits = taken;
    while (bits != 0) : (bits &= bits - 1) {
        const at = first + @ctz(bits);
        const below = runCopyable(region, chain, at) orelse continue;
        const page = kernel.page.newAtOnce() orelse return;
        kernel.page.copy(page, below);
        // keep() lets go of a page it does not keep.
        const found = (chain.top().keep(at, page) catch return) orelse return;
        if (found == page) {
            region.clearMappedBelow(at);
            copied.* |= @as(u16, 1) << @intCast(at - first);
        }
    }
}

fn served(region: *Region, index: u64, fault: *kernel.VmFault, write: bool, current: ?*kernel.Page, copied: *u16) Layer.Error!u32 {
    const chain = @atomicLoad(*Chain, &region.chain, .acquire);
    if (!write) {
        if (try chain.top().lookup(index)) |page| return kernel.page.insert(fault, page, false);
        const page = (try chain.below(index, chain.depth - 1)) orelse kernel.page.zero();
        region.markMappedBelow(index);
        return kernel.page.insert(fault, page, false);
    }
    var copying = Copying{ .region = region, .index = index, .current = current };
    var entry: u64 = 0;
    const none_own = kernel.store.look(chain.top().store, index, &entry) == null and Away.slotOf(entry) == 0;
    const taken: u16 = if (none_own and (current != null or region.mayMapBelow(index))) planRun(region, chain, index) else 0;
    if (taken != 0) copying.zapped = true;
    // The write's own page first: the run's pages are taken only once it is made.
    const own = try chain.owned(index, &copying);
    if (taken != 0) takeRun(region, chain, index, taken, copied);
    if (own.displaced != null) kernel.hooks.holdCopied();
    region.markWritten(index);
    // The page displaced is mapped in this region only where the region may
    // map it from below, or, for the zero page its own layer held, wherever
    // the zero page is: a page below that only other regions map is mapped
    // in none of this region's mappings.
    const stale = !copying.zapped and if (current) |mapped|
        mapped != own.page
    else if (own.displaced) |displaced|
        region.mayMapBelow(index) or (displaced == kernel.page.zero() and kernel.page.isMapped(displaced))
    else
        false;
    if (own.displaced != null) region.clearMappedBelow(index);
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

/// Maps writable, in the fault's own mapping, the pages a write copied up
/// with its run (`copied`, one bit a page of the run from its first), and
/// marks them written and writable as their own write would: a move sends
/// them, and a freeze protects them. Each is the own layer's page, mapped
/// nowhere since the run's zap.
fn mapRun(memory: *Memory, region: *Region, offset: u64, index: u64, fault: *kernel.VmFault, copied: u16) void {
    const chain = @atomicLoad(*Chain, &region.chain, .acquire);
    const first = index & ~@as(u64, run_pages - 1);
    var bits = copied;
    while (bits != 0) : (bits &= bits - 1) {
        const at = first + @ctz(bits);
        const near = offset - index + at;
        var located: u64 = 0;
        if (memory.locate(near, &located) != region or located != at) continue;
        const page = kernel.store.get(chain.top().store, at) orelse continue;
        if (page == kernel.page.zero()) continue;
        region.markWritten(at);
        _ = kernel.page.insertNearWritable(fault, @as(i64, @intCast(at)) - @as(i64, @intCast(index)), page);
    }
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
        if (kernel.store.get(chain.top().store, at) != page) region.markMappedBelow(at);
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
    var copied: u16 = 0;
    const answer = served(region, index, fault, write, current, &copied) catch |failure| return switch (failure) {
        error.OutOfMemory => -E.NOMEM,
        error.Unreadable => -E.IO,
    };
    if (copied != 0) mapRun(memory, region, offset, index, fault, copied);
    if (brought) around(memory, region, offset, index, fault);
    return @intCast(answer);
}
