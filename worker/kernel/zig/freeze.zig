const abi = @import("abi.zig");
const kernel = @import("kernel.zig");
const Chain = @import("Chain.zig");
const Layer = @import("Layer.zig");
const Region = @import("Region.zig");

pub const Error = error{ TooDeep, OutOfMemory };

pub fn region(frozen: *Region, name: abi.Name) Error!void {
    const old = frozen.chain;
    if (old.depth >= abi.most_layers) return error.TooDeep;
    const chain = kernel.heap.make(Chain) orelse return error.OutOfMemory;
    errdefer kernel.heap.free(chain);
    const own = Layer.create(name, .own, .kept, frozen.pages) orelse return error.OutOfMemory;
    own.under += 1;
    own.hold();
    chain.* = old.*;
    chain.layers[chain.depth] = own;
    chain.depth += 1;
    old.top().is = .shared;
    @atomicStore(*Chain, &frozen.chain, chain, .release);
    waitForFaults(frozen);
    retire(old);
    kernel.hooks.holdFreezeProtect();
    @call(.never_inline, protectFrozen, .{frozen});
}

/// Protects the region frozen. Where a process that has mapped its memory
/// has ever pinned pages, a page the kernel holds pinned to be written (KVM's
/// own for a guest that runs a hypervisor of its own, an O_DIRECT read on its
/// way) is written through the pin, never through a mapping: write-protecting
/// it does not stop that write, which would land in the layer frozen. So such
/// a page is copied down rather than up: the layer frozen gets a copy of it as
/// it is, and the pinned page itself becomes the new own layer's, where the
/// machine and the pin go on writing it. The pages found pinned before are
/// copied down before the protect; those protected while writable are looked
/// at after it, when every pin taken through a writable mapping is counted.
/// A copy-up of a pinned page in between moves it up (fault.zig). A function
/// of its own, so that the control call it is reached from keeps its frame.
fn protectFrozen(frozen: *Region) void {
    const pinning = frozen.isPinning();
    if (pinning) copyDownPinned(frozen, true);
    protectAll(frozen, pinning);
    if (pinning) copyDownPinned(frozen, false);
}

const CopyingDown = struct { frozen: *Region, found_before: bool };

/// `found_before`: the pages had as pinned were found so by an earlier look,
/// and one found let go is told written by the next written() call, for what
/// the pin wrote last. After the protect, the others are only those taken.
fn copyDownPinned(frozen: *Region, found_before: bool) void {
    var copying = CopyingDown{ .frozen = frozen, .found_before = found_before };
    const parts = partsOf(frozen);
    if (parts > 1) {
        kernel.parallel.run(&copyDownPart, &copying, parts);
    } else {
        copyDownWords(frozen, 0, frozen.words, found_before);
    }
}

fn copyDownPart(context: *anyopaque, part: u32, parts: u32) callconv(.c) void {
    const copying: *const CopyingDown = @ptrCast(@alignCast(context));
    const frozen = copying.frozen;
    copyDownWords(frozen, frozen.words * part / parts, frozen.words * (part + 1) / parts, copying.found_before);
}

/// Each page the region has as maybe pinned, under its word's bucket: one
/// pinned still in the layer frozen is copied down, one pinned in the own
/// layer stays had so, and the others are no longer.
fn copyDownWords(frozen: *Region, from: u64, to: u64, found_before: bool) void {
    const chain = frozen.chain;
    const own = chain.top();
    const below = chain.layers[chain.depth - 2];
    var word = from;
    while (word < to) : (word += 1) {
        const bits = @atomicLoad(u64, &frozen.pinned[word], .monotonic);
        if (bits == 0) continue;
        const bucket = Region.bucketOfWord(word);
        kernel.lock.holdBucket(frozen.table, bucket);
        var held: u64 = 0;
        var left = bits;
        while (left != 0) : (left &= left - 1) {
            const at: u6 = @intCast(@ctz(left));
            const index = word * 64 + at;
            if (kernel.store.get(below.store, index)) |page| {
                if (kernel.page.isPinned(page) and copyDown(frozen, below, own, index)) held |= @as(u64, 1) << at;
            } else if (kernel.store.get(own.store, index)) |page| {
                if (kernel.page.isPinned(page)) held |= @as(u64, 1) << at;
            }
        }
        if (held != bits) {
            _ = @atomicRmw(u64, &frozen.pinned[word], .And, ~(bits & ~held), .monotonic);
            if (found_before) _ = @atomicRmw(u64, &frozen.written[word], .Or, bits & ~held, .monotonic);
        }
        kernel.lock.releaseBucket(frozen.table, bucket);
    }
}

/// Under the page's bucket: the pinned page is the own layer's before its
/// copy takes its place below, so that no moment leaves it in neither. Says
/// whether the own layer has the pinned page. Where the own layer has
/// another page there, a fault copied it up meanwhile, and it is left so.
fn copyDown(frozen: *Region, below: *Layer, own: *Layer, index: u64) bool {
    const pinned = kernel.store.get(below.store, index) orelse return false;
    if (kernel.store.get(own.store, index)) |page| return page == pinned;
    const copy = kernel.page.new() orelse return false;
    kernel.page.copy(copy, pinned);
    kernel.page.get(pinned);
    const kept = own.keep(index, pinned) catch {
        kernel.page.put(copy);
        return false;
    };
    if (kept != pinned) {
        kernel.page.put(copy);
        return false;
    }
    if (kernel.store.set(below.store, index, copy) != 0) {
        if (kernel.store.take(own.store, index)) |taken| kernel.page.put(taken);
        kernel.page.put(copy);
        return false;
    }
    frozen.markWritten(index);
    return true;
}

pub fn retire(chain: *Chain) void {
    chain.depth = abi.most_layers;
    for (&chain.layers) |*layer| layer.* = @ptrFromInt(0xdead_0000_0000_0000);
    kernel.heap.free(chain);
}

pub fn waitForFaults(frozen: *Region) void {
    var bucket: u32 = 0;
    while (bucket < Region.buckets) : (bucket += 1) {
        kernel.lock.holdBucket(frozen.table, bucket);
        kernel.lock.releaseBucket(frozen.table, bucket);
    }
}

const slice_words = 64;
const most_parts = 16;

fn partsOf(frozen: *const Region) u32 {
    return @intCast(@max(1, @min(most_parts, frozen.words / slice_words)));
}

const Protecting = struct { frozen: *Region, pinning: bool };

fn protectAll(frozen: *Region, pinning: bool) void {
    var protecting = Protecting{ .frozen = frozen, .pinning = pinning };
    const parts = partsOf(frozen);
    if (parts > 1) {
        kernel.parallel.run(&protectPart, &protecting, parts);
    } else {
        protect(frozen, 0, frozen.words, pinning);
    }
}

fn protectPart(context: *anyopaque, part: u32, parts: u32) callconv(.c) void {
    const protecting: *const Protecting = @ptrCast(@alignCast(context));
    const frozen = protecting.frozen;
    const first = frozen.words * part / parts;
    const last = frozen.words * (part + 1) / parts;
    protect(frozen, first, last, protecting.pinning);
}

/// Pages between two writable runs that are protected with them rather than
/// apart: one walk over a stretch costs less than one call per run.
const bridged_pages = 64;

/// Takes the `writable` bits of the words from `from` to `to` and
/// write-protects and cleans those pages, a stretch at a time: a write then
/// faults and copies up into the new own layer, while a read keeps its PTE
/// on the page now frozen. Pages between runs of a stretch are read only and
/// clean already, so protecting them changes nothing but the walk. Where
/// `pinning`, the pages taken are had as maybe pinned, for a look after.
fn protect(frozen: *Region, from: u64, to: u64, pinning: bool) void {
    var start: u64 = 0;
    var end: u64 = 0;
    var word: u64 = from;
    while (word < to) : (word += 1) {
        if (@atomicLoad(u64, &frozen.writable[word], .monotonic) == 0) continue;
        const bucket = Region.bucketOfWord(word);
        kernel.lock.holdBucket(frozen.table, bucket);
        const bits = @atomicRmw(u64, &frozen.writable[word], .Xchg, 0, .monotonic);
        if (pinning and bits != 0) frozen.markPinned(word, bits);
        kernel.lock.releaseBucket(frozen.table, bucket);
        if (bits == 0) continue;
        const first = word * 64 + @ctz(bits);
        const last = word * 64 + 64 - @clz(bits);
        if (end != start and first <= end + bridged_pages) {
            end = last;
            continue;
        }
        if (end != start) frozen.protect(start, end - start);
        start = first;
        end = last;
    }
    if (end != start) frozen.protect(start, end - start);
}
