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
    protectAll(frozen);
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

fn protectAll(frozen: *Region) void {
    const parts: u32 = @intCast(@max(1, @min(most_parts, frozen.words / slice_words)));
    if (parts > 1) {
        kernel.parallel.run(&protectPart, frozen, parts);
    } else {
        protect(frozen, 0, frozen.words);
    }
}

fn protectPart(context: *anyopaque, part: u32, parts: u32) callconv(.c) void {
    const frozen: *Region = @ptrCast(@alignCast(context));
    const first = frozen.words * part / parts;
    const last = frozen.words * (part + 1) / parts;
    protect(frozen, first, last);
}

fn protect(frozen: *Region, from: u64, to: u64) void {
    var start: u64 = 0;
    var end: u64 = 0;
    var word: u64 = from;
    while (word < to) : (word += 1) {
        if (@atomicLoad(u64, &frozen.writable[word], .monotonic) == 0) continue;
        const bucket = Region.bucketOfWord(word);
        kernel.lock.holdBucket(frozen.table, bucket);
        var bits = @atomicRmw(u64, &frozen.writable[word], .Xchg, 0, .monotonic);
        kernel.lock.releaseBucket(frozen.table, bucket);
        while (bits != 0) {
            const at: u64 = @ctz(bits);
            const first = word * 64 + at;
            const ones: u64 = @ctz(~(bits >> @intCast(at)));
            bits = if (at + ones >= 64) 0 else bits & ~(((@as(u64, 1) << @intCast(ones)) - 1) << @intCast(at));
            if (end != start and first == end) {
                end = first + ones;
                continue;
            }
            if (end != start) frozen.zap(start, end - start);
            start = first;
            end = first + ones;
        }
    }
    if (end != start) frozen.zap(start, end - start);
}
