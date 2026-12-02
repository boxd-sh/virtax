const kernel = @import("kernel.zig");
const abi = @import("abi.zig");
const Region = @import("Region.zig");

const E = kernel.E;

const Runs = struct {
    to: u64,
    capacity: u64,
    count: u64 = 0,
    held: [256]abi.Pages = undefined,
    pending: u64 = 0,
    start: u64 = 0,
    end: u64 = 0,
    failed: c_int = 0,

    fn add(runs: *Runs, first: u64, count: u64) bool {
        if (runs.end != runs.start and first == runs.end) {
            runs.end += count;
            return true;
        }
        if (runs.end != runs.start) {
            if (runs.count + runs.pending + 1 >= runs.capacity) return false;
            runs.keep();
        } else if (runs.count + runs.pending >= runs.capacity) {
            return false;
        }
        runs.start = first;
        runs.end = first + count;
        return true;
    }

    fn keep(runs: *Runs) void {
        runs.held[runs.pending] = .{ .from = runs.start * kernel.page_size, .size = (runs.end - runs.start) * kernel.page_size };
        runs.pending += 1;
        runs.start = 0;
        runs.end = 0;
        if (runs.pending == runs.held.len) runs.flush();
    }

    fn flush(runs: *Runs) void {
        if (runs.pending == 0) return;
        if (runs.failed == 0) runs.failed = kernel.heap.copyToUser(runs.to + runs.count * @sizeOf(abi.Pages), &runs.held, runs.pending * @sizeOf(abi.Pages));
        runs.count += runs.pending;
        runs.pending = 0;
    }

    fn finish(runs: *Runs) c_int {
        if (runs.end != runs.start) runs.keep();
        runs.flush();
        return runs.failed;
    }
};

const bridged_words = 2;

const Streak = struct {
    first: u64 = 0,
    last: u64 = 0,
    open: bool = false,

    fn include(streak: *Streak, region: *Region, first: u64, last: u64) void {
        if (streak.open and first > streak.last + bridged_words * 64) streak.close(region);
        if (!streak.open) streak.first = first;
        streak.last = last;
        streak.open = true;
    }

    fn close(streak: *Streak, region: *Region) void {
        if (!streak.open) return;
        region.protect(streak.first, streak.last - streak.first + 1);
        streak.open = false;
    }
};

pub fn list(region: *Region, from: u64, to: u64, capacity: u64, count: *u64, next: *u64) c_int {
    var runs = Runs{ .to = to, .capacity = capacity };
    var streak = Streak{};
    var word: u64 = @min(from / 64, region.words);
    var full = false;
    while (word < region.words and !full) : (word += 1) {
        if (@atomicLoad(u64, &region.written[word], .monotonic) == 0) continue;
        const bucket = Region.bucketOfWord(word);
        kernel.lock.holdBucket(region.table, bucket);
        const bits = @atomicRmw(u64, &region.written[word], .Xchg, 0, .monotonic);
        var left = bits;
        while (left != 0) {
            const low: u6 = @intCast(@ctz(left));
            const length: u7 = @intCast(@min(@ctz(~(left >> low)), 64 - @as(u7, low)));
            if (!runs.add(word * 64 + low, length)) {
                _ = @atomicRmw(u64, &region.written[word], .Or, left, .monotonic);
                full = true;
                next.* = word * 64;
                break;
            }
            left &= ~(if (length == 64) ~@as(u64, 0) else ((@as(u64, 1) << @intCast(length)) - 1) << low);
        }
        const taken = bits & ~left;
        if (taken != 0) {
            _ = @atomicRmw(u64, &region.writable[word], .And, ~taken, .monotonic);
            streak.include(region, word * 64 + @ctz(taken), word * 64 + 63 - @clz(taken));
        }
        kernel.lock.releaseBucket(region.table, bucket);
    }
    if (!full) next.* = ~@as(u64, 0);
    streak.close(region);
    const failed = runs.finish();
    count.* = runs.count;
    return if (failed != 0) -E.FAULT else 0;
}
