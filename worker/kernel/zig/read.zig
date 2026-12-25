const abi = @import("abi.zig");
const kernel = @import("kernel.zig");
const Away = @import("Away.zig");
const Chain = @import("Chain.zig");
const Region = @import("Region.zig");
const runs = @import("runs.zig");

const E = kernel.E;
const page_size = kernel.page_size;

const group = 64;

const Error = error{ OutOfMemory, Unreadable };

fn spare(bounce: *?*kernel.Page) Error!*kernel.Page {
    if (bounce.*) |page| return page;
    const page = kernel.page.new() orelse return error.OutOfMemory;
    bounce.* = page;
    return page;
}

/// The page the region's machine sees at `index`, whichever layer holds it,
/// or null where every layer has nothing there, which reads as zeros. A page
/// a layer keeps in memory is given as it is, with a reference taken on it;
/// one put away or in a file is read into `bounce`, made when first needed.
/// Under the index's bucket lock.
fn seen(chain: *const Chain, index: u64, bounce: *?*kernel.Page, away: *?Away_) Error!?*kernel.Page {
    var level = chain.depth;
    while (level > 0) {
        level -= 1;
        const layer = chain.layers[level];
        if (index >= layer.pages) continue;
        if (kernel.store.get(layer.store, index)) |page| {
            kernel.page.get(page);
            return page;
        }
        const entry = kernel.store.entry(layer.store, index);
        if (Away.slotOf(entry) != 0) {
            // Read later with the group's other pages put away, by runs.
            away.* = .{ .store = layer.store, .entry = entry };
            _ = try spare(bounce);
            return null;
        }
        if (layer.origin != .file or kernel.store.isAbsent(layer.store, index)) continue;
        const into = try spare(bounce);
        const read = kernel.file.readPage(layer.file.?, index, into);
        if (read < 0) return error.Unreadable;
        if (read > 0) return into;
    }
    return null;
}

/// What one read keeps while it reads, about 3 KiB: on the heap, since the
/// copy to the caller may fault, and the fault may put pages away and write
/// a file, all on the same kernel stack.
/// A page of a group that is put away: the store it is put away from and
/// its entry there (kernel.store.entry: its slot and its writing).
const Away_ = struct {
    store: *kernel.Store,
    entry: u64,
};

const Scratch = struct {
    bounces: [group]?*kernel.Page,
    held: [group]?*kernel.Page,
    aways: [group]?Away_,
    indices: [group]u64,
    slots: [group]u64,
    into: [group]*kernel.Page,
    done: [group]bool,
    writer: runs.Writer,
    gathered: [runs.Writer.gathered]abi.Pages,
};

/// Reads the group's pages put away, each run of them from one store in
/// one read where it can (Away.readAway), the rest one by one; each lands
/// in its bounce and is held. Under the group's bucket lock.
fn readAways(scratch: *Scratch, first: u64, looked: u64) Error!void {
    var at: u64 = 0;
    while (at < looked) {
        const store = (scratch.aways[at] orelse {
            at += 1;
            continue;
        }).store;
        var count: usize = 0;
        var next = at;
        while (next < looked) : (next += 1) {
            const away = scratch.aways[next] orelse continue;
            if (away.store != store) break;
            scratch.indices[count] = first + next;
            scratch.slots[count] = away.entry;
            scratch.into[count] = scratch.bounces[next].?;
            scratch.done[count] = false;
            count += 1;
        }
        kernel.away.holdListed();
        Away.readAway(store, scratch.indices[0..count], scratch.slots[0..count], scratch.into[0..count], scratch.done[0..count]);
        for (scratch.indices[0..count], scratch.done[0..count]) |index, done| {
            const offset = index - first;
            const bounce = scratch.bounces[offset].?;
            scratch.held[offset] = if (done) bounce else kernel.store.read(store, index, bounce) orelse return error.Unreadable;
            scratch.aways[offset] = null;
        }
        at = next;
    }
}

/// Copies the pages from `first` on, `count` of them, as the region's
/// machine sees them, each to its place in `buffer`; the runs that are all
/// zeros are only named, in `zeros`. Each 64 pages are looked up under their
/// bucket's lock, as a fault holds it, so a freeze or a merge waits for
/// them; the caller's memory is written only once that lock is released,
/// since writing it may fault, and a fault of this process on the region
/// waits for the lock while holding what the fault on the caller's memory
/// waits for. A page kept in memory is held by a reference meanwhile: it
/// leaves its layer only under the same lock, and its bytes stay as they
/// are, but for a page of the region's own layer the machine writes through
/// its mapping, which a read never kept out.
pub fn pages(region: *Region, first: u64, count: u64, buffer: u64, zeros: u64, capacity: u64, told: *u64) c_int {
    if (first > region.pages or count > region.pages - first) return -E.INVAL;
    const scratch = kernel.heap.make(Scratch) orelse return -E.NOMEM;
    defer kernel.heap.free(scratch);
    scratch.* = .{ .bounces = @splat(null), .held = undefined, .aways = @splat(null), .indices = undefined, .slots = undefined, .into = undefined, .done = undefined, .writer = .{ .to = zeros, .capacity = capacity, .held = &.{} }, .gathered = undefined };
    scratch.writer.held = &scratch.gathered;
    defer for (scratch.bounces) |bounce| {
        if (bounce) |page| kernel.page.put(page);
    };
    const bounces = &scratch.bounces;
    const held = &scratch.held;
    const writer = &scratch.writer;
    var index = first;
    const end = first + count;
    var failed: c_int = 0;
    while (index < end and failed == 0) {
        const group_end = @min(end, (index | (group - 1)) + 1);
        const bucket = Region.bucketOf(index);
        var looked: u64 = 0;
        kernel.lock.holdBucket(region.table, bucket);
        const chain = @atomicLoad(*Chain, &region.chain, .acquire);
        while (index + looked < group_end) : (looked += 1) {
            scratch.aways[looked] = null;
            held[looked] = seen(chain, index + looked, &bounces[looked], &scratch.aways[looked]) catch |failure| {
                failed = switch (failure) {
                    error.OutOfMemory => -E.NOMEM,
                    error.Unreadable => -E.IO,
                };
                break;
            };
        }
        if (failed == 0) readAways(scratch, index, looked) catch |failure| {
            failed = switch (failure) {
                error.OutOfMemory => -E.NOMEM,
                error.Unreadable => -E.IO,
            };
        };
        kernel.lock.releaseBucket(region.table, bucket);
        for (held[0..looked], bounces[0..looked], index..) |found, bounce, at| {
            const page = found orelse {
                if (failed == 0) writer.add(at, 1);
                continue;
            };
            if (failed == 0) {
                if (kernel.page.isZero(page))
                    writer.add(at, 1)
                else
                    failed = kernel.page.toUser(buffer + (at - first) * page_size, page);
            }
            if (page != bounce) kernel.page.put(page);
        }
        if (failed == 0) failed = writer.drain();
        index += looked;
        kernel.page.resched();
    }
    if (failed == 0) failed = writer.finish();
    told.* = writer.count;
    return failed;
}
