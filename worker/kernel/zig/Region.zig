const std = @import("std");
const abi = @import("abi.zig");
const kernel = @import("kernel.zig");
const list = @import("list.zig");
const names = @import("names.zig");
const Chain = @import("Chain.zig");
const Layer = @import("Layer.zig");
const Memory = @import("Memory.zig");

const Region = @This();

name: abi.Name,
pages: u64,
chain: *Chain,
written: [*]u64,
writable: [*]u64,
/// The pages that may be held pinned to be written: each page found pinned,
/// and, while a process that has mapped the region's memory has ever pinned
/// pages, each page protected while it was writable, looked at again at the
/// next freeze. A write pin is taken only through a writable mapping, and a
/// page keeps its `writable` bit until the next protect, so every such pin is
/// in here by the protect after it was taken.
pinned: [*]u64,
words: u64,
table: *kernel.Buckets,
memory: ?*Memory,
pins: u32,
/// 1 while a written() call tells the region's pages: one at a time, since
/// one call clears a page's writable bit only for marks no other call took
/// meanwhile, and a second call taking them in between left a writable PTE
/// unmarked, for a freeze to pass over.
listing: u32,
/// The write() calls laying into the region now: counted under the module's
/// lock, so that a map, under that lock too, never makes the region part of a
/// memory while one of them lays.
writing: u32,
at: u64,
next: ?*Region,
sibling: ?*Region,

pub var all: ?*Region = null;

const bucket_bits = 8;
pub const buckets = 1 << bucket_bits;

pub fn bucketOfWord(word: u64) u32 {
    return @intCast((word *% 0x9e3779b97f4a7c15) >> (64 - bucket_bits));
}

pub fn bucketOf(index: u64) u32 {
    return bucketOfWord(index / 64);
}

pub fn find(wanted: *const abi.Name) ?*Region {
    return list.find(Region, all, wanted);
}

pub fn create(under: []const *Layer, name: abi.Name, pages: u64) error{OutOfMemory}!*Region {
    const words = (pages + 63) / 64;
    const chain = kernel.heap.make(Chain) orelse return error.OutOfMemory;
    errdefer kernel.heap.free(chain);
    const written = kernel.heap.words(3 * words) orelse return error.OutOfMemory;
    errdefer kernel.heap.free(written);
    const table = kernel.lock.newBuckets(buckets) orelse return error.OutOfMemory;
    errdefer kernel.lock.freeBuckets(table);
    const region = kernel.heap.make(Region) orelse return error.OutOfMemory;
    errdefer kernel.heap.free(region);
    const own = Layer.create(name, .own, .kept, pages) orelse return error.OutOfMemory;
    chain.depth = @intCast(under.len + 1);
    @memcpy(chain.layers[0..under.len], under);
    chain.layers[under.len] = own;
    for (chain.layers[0..chain.depth]) |layer| {
        layer.under += 1;
        layer.hold();
    }
    region.* = .{
        .name = names.freshRegion(),
        .pages = pages,
        .chain = chain,
        .written = written,
        .writable = written + words,
        .pinned = written + 2 * words,
        .words = words,
        .table = table,
        .memory = null,
        .pins = 0,
        .listing = 0,
        .writing = 0,
        .at = 0,
        .next = all,
        .sibling = null,
    };
    all = region;
    return region;
}

pub fn destroy(region: *Region) void {
    const chain = region.chain;
    const own = chain.top();
    for (chain.layers[0..chain.depth]) |layer| {
        layer.under -= 1;
        layer.putLater();
    }
    own.unlistLater();
    kernel.heap.free(chain);
    kernel.lock.freeBuckets(region.table);
    kernel.heap.free(region.written);
    kernel.heap.free(region);
}

pub fn unlist(region: *Region) void {
    list.unlink(Region, "next", &all, region);
}

pub fn firstPage(region: *const Region) u64 {
    return region.at / kernel.page_size;
}

pub fn describe(region: *const Region, into: *abi.Region) void {
    const chain = region.chain;
    @memset(std.mem.asBytes(into), 0);
    into.name = region.name;
    into.size = region.pages * kernel.page_size;
    into.depth = chain.depth;
    for (chain.layers[0..chain.depth], 0..) |layer, index| {
        into.chain[index] = .{ .name = layer.name, .is = layer.is, .reserved = 0 };
    }
}

/// Unmaps pages of the region everywhere. Called with the bucket of every
/// page it unmaps held: a fault that copies a page up asks, under that bucket,
/// whether the page below is still mapped, and the kernel counts a page
/// unmapped before the processors are told to let go of it.
pub fn zap(region: *const Region, first: u64, count: u64) void {
    if (region.memory) |memory| kernel.inode.zap(memory.inode, region.firstPage() + first, count);
}

/// Held while pages are laid into the region without the module's lock: a
/// pinned region is not removed.
pub fn pin(region: *Region) void {
    _ = @atomicRmw(u32, &region.pins, .Add, 1, .acq_rel);
}

pub fn unpin(region: *Region) void {
    _ = @atomicRmw(u32, &region.pins, .Sub, 1, .acq_rel);
}

/// Waits until no other written() call tells the region's pages, with no
/// lock held: a fault never waits for it.
pub fn beginListing(region: *Region) void {
    while (@cmpxchgWeak(u32, &region.listing, 0, 1, .acquire, .monotonic) != null) kernel.nap();
}

pub fn endListing(region: *Region) void {
    @atomicStore(u32, &region.listing, 0, .release);
}

pub fn beginWriting(region: *Region) void {
    _ = @atomicRmw(u32, &region.writing, .Add, 1, .acq_rel);
}

pub fn endWriting(region: *Region) void {
    _ = @atomicRmw(u32, &region.writing, .Sub, 1, .acq_rel);
}

pub fn isWritten(region: *Region) bool {
    return @atomicLoad(u32, &region.writing, .acquire) != 0;
}

pub fn isPinned(region: *Region) bool {
    return @atomicLoad(u32, &region.pins, .acquire) != 0;
}

/// Whether a process that has mapped the region's memory to be written has
/// ever pinned pages: only then can a page of it be held pinned to be
/// written.
pub fn isPinning(region: *const Region) bool {
    const memory = region.memory orelse return false;
    return kernel.inode.pinning(memory.inode);
}

/// Write-protects and cleans pages of the region, with no bucket held.
/// Without memory to clean them with, it unmaps them instead, a group of 64
/// at a time under its bucket, as every unmap is.
pub fn protect(region: *const Region, first: u64, count: u64) void {
    const memory = region.memory orelse return;
    if (kernel.inode.protect(memory.inode, region.firstPage() + first, count)) return;
    var at = first;
    while (at < first + count) {
        const end = @min(first + count, (at | 63) + 1);
        const bucket = bucketOf(at);
        kernel.lock.holdBucket(region.table, bucket);
        region.zap(at, end - at);
        kernel.lock.releaseBucket(region.table, bucket);
        at = end;
    }
}

pub fn markPinned(region: *Region, word: u64, bits: u64) void {
    _ = @atomicRmw(u64, &region.pinned[word], .Or, bits, .monotonic);
}

/// The pages of `word` the region has as pinned, each to be told written:
/// written through a pin since it was last looked at, which no mapping sees.
/// Those whose page in its own layer is no longer pinned, the last write
/// through the pin told now, are had so no longer. Under the word's bucket.
pub fn wasPinned(region: *Region, word: u64) u64 {
    const bits = @atomicLoad(u64, &region.pinned[word], .monotonic);
    if (bits == 0) return 0;
    const own = @atomicLoad(*Chain, &region.chain, .acquire).top();
    var gone: u64 = 0;
    var left = bits;
    while (left != 0) : (left &= left - 1) {
        const at: u6 = @intCast(@ctz(left));
        const page = kernel.store.get(own.store, word * 64 + at);
        if (page == null or !kernel.page.isPinned(page.?)) gone |= @as(u64, 1) << at;
    }
    if (gone != 0) _ = @atomicRmw(u64, &region.pinned[word], .And, ~gone, .monotonic);
    return bits;
}

/// Of the pages `taken` of `word`, just protected, has those whose page in
/// the own layer is pinned as pinned. Under the word's bucket.
pub fn markPinnedOf(region: *Region, word: u64, taken: u64) void {
    const own = @atomicLoad(*Chain, &region.chain, .acquire).top();
    var found: u64 = 0;
    var left = taken;
    while (left != 0) : (left &= left - 1) {
        const at: u6 = @intCast(@ctz(left));
        const page = kernel.store.get(own.store, word * 64 + at) orelse continue;
        if (kernel.page.isPinned(page)) found |= @as(u64, 1) << at;
    }
    if (found != 0) region.markPinned(word, found);
}

/// Marks a page given back as written, so that `written` tells it: what the
/// machine sees there changed to what the layers below have, or zeros, and
/// whoever reads the region in rounds must read it again. It is mapped
/// nowhere afterwards, so it is not writable.
pub fn markReleased(region: *Region, index: u64) void {
    const bit = @as(u64, 1) << @intCast(index % 64);
    _ = @atomicRmw(u64, &region.written[index / 64], .Or, bit, .monotonic);
    _ = @atomicRmw(u64, &region.writable[index / 64], .And, ~bit, .monotonic);
}

pub fn markWritten(region: *Region, index: u64) void {
    const bit = @as(u64, 1) << @intCast(index % 64);
    _ = @atomicRmw(u64, &region.written[index / 64], .Or, bit, .monotonic);
    _ = @atomicRmw(u64, &region.writable[index / 64], .Or, bit, .monotonic);
}
