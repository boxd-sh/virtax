const kernel = @import("kernel.zig");
const runs = @import("runs.zig");
const Region = @import("Region.zig");

const E = kernel.E;

pub fn list(region: *Region, to: u64, capacity: u64, count: *u64) c_int {
    const taken = kernel.heap.words(region.words) orelse return -E.NOMEM;
    defer kernel.heap.free(taken);
    take(region, taken);
    var writer = runs.Writer{ .to = to, .capacity = capacity };
    var failed = write(&writer, taken, region.words);
    if (failed == 0) failed = writer.finish();
    count.* = writer.count;
    if (failed != 0) {
        giveBack(region, taken);
        return if (failed == -E.NOSPC) -E.NOSPC else -E.FAULT;
    }
    return 0;
}

fn take(region: *Region, taken: [*]u64) void {
    var word: u64 = 0;
    while (word < region.words) : (word += 1) {
        if (@atomicLoad(u64, &region.written[word], .monotonic) == 0) continue;
        const bucket = Region.bucketOfWord(word);
        kernel.lock.holdBucket(region.table, bucket);
        const bits = @atomicRmw(u64, &region.written[word], .Xchg, 0, .monotonic);
        taken[word] = bits;
        if (bits != 0) protect(region, word, bits);
        kernel.lock.releaseBucket(region.table, bucket);
    }
}

fn protect(region: *Region, word: u64, bits: u64) void {
    const low: u64 = @ctz(bits);
    const high: u64 = 63 - @as(u64, @clz(bits));
    region.zap(word * 64 + low, high - low + 1);
    const span = if (high - low == 63) ~@as(u64, 0) else ((@as(u64, 1) << @intCast(high - low + 1)) - 1) << @intCast(low);
    _ = @atomicRmw(u64, &region.writable[word], .And, ~span, .monotonic);
}

fn write(writer: *runs.Writer, taken: [*]const u64, words: u64) c_int {
    var failed: c_int = 0;
    var word: u64 = 0;
    while (word < words and failed == 0) : (word += 1) {
        var bits = taken[word];
        while (bits != 0 and failed == 0) {
            const bit: u64 = @ctz(bits);
            bits &= bits - 1;
            failed = writer.add(word * 64 + bit, 1);
        }
    }
    return failed;
}

fn giveBack(region: *Region, taken: [*]const u64) void {
    var word: u64 = 0;
    while (word < region.words) : (word += 1) {
        if (taken[word] != 0) _ = @atomicRmw(u64, &region.written[word], .Or, taken[word], .monotonic);
    }
}
