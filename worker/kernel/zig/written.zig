const kernel = @import("kernel.zig");
const abi = @import("abi.zig");
const Region = @import("Region.zig");

const E = kernel.E;

/// The runs of written pages told to the caller, gathered here and copied
/// to the caller only by `flush` and `finish`, with no lock held: a copy may
/// fault on the caller's memory, and a fault on the region's mapping takes
/// the bucket lock the pages are taken under.
const Runs = struct {
    to: u64,
    capacity: u64,
    count: u64 = 0,
    held: [128]abi.Pages = undefined,
    pending: u64 = 0,
    start: u64 = 0,
    end: u64 = 0,
    failed: c_int = 0,

    /// The most runs one word adds: 64 pages make at most 32 runs.
    const per_word = 32;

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
        if (runs.pending == runs.held.len) {
            runs.failed = -E.FAULT;
        } else {
            runs.held[runs.pending] = .{ .from = runs.start * kernel.page_size, .size = (runs.end - runs.start) * kernel.page_size };
            runs.pending += 1;
        }
        runs.start = 0;
        runs.end = 0;
    }

    fn nearlyFull(runs: *const Runs) bool {
        return runs.pending + per_word + 1 > runs.held.len;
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
const streak_words = 256;

/// Pages taken from the marks, protected together once the streak closes.
/// Their `writable` bits are cleared only then, after the protect, so that
/// a freeze in between, which zaps the pages whose `writable` bit is set,
/// never leaves a writable or dirty PTE on a page of the layer it freezes.
const Streak = struct {
    first: u64 = 0,
    last: u64 = 0,
    word: u64 = 0,
    words: u64 = 0,
    open: bool = false,
    taken: *[streak_words]u64,
    /// Whether a process that has mapped the region's memory has ever pinned
    /// pages: then the pages taken that are pinned are had so, once they are
    /// protected, when every pin taken through a writable mapping is counted.
    pinning: bool,

    fn include(streak: *Streak, region: *Region, word: u64, taken: u64) void {
        const first = word * 64 + @ctz(taken);
        if (streak.open and (first > streak.last + bridged_words * 64 or word >= streak.word + streak_words)) streak.close(region);
        if (!streak.open) {
            streak.first = first;
            streak.word = word;
            streak.words = 0;
            streak.open = true;
        }
        const at = word - streak.word;
        while (streak.words <= at) : (streak.words += 1) streak.taken[streak.words] = 0;
        streak.taken[at] |= taken;
        streak.last = word * 64 + 63 - @clz(taken);
    }

    /// Write-protects and cleans the streak's pages, then, under each word's
    /// bucket lock, clears the `writable` bits of the pages taken that no
    /// write has marked again meanwhile: such a write's fault set both bits
    /// and made its PTE writable after the protect.
    fn close(streak: *Streak, region: *Region) void {
        if (!streak.open) return;
        kernel.hooks.holdWrittenTaken();
        region.protect(streak.first, streak.last - streak.first + 1);
        kernel.hooks.holdWrittenProtected();
        for (streak.taken[0..streak.words], streak.word..) |taken, word| {
            if (taken == 0) continue;
            const bucket = Region.bucketOfWord(word);
            kernel.lock.holdBucket(region.table, bucket);
            const again = @atomicLoad(u64, &region.written[word], .monotonic);
            _ = @atomicRmw(u64, &region.writable[word], .And, ~(taken & ~again), .monotonic);
            if (streak.pinning) region.markPinnedOf(word, taken);
            kernel.lock.releaseBucket(region.table, bucket);
        }
        streak.open = false;
    }
};

/// Tells the runs of pages written since last asked, from `from` on, and
/// write-protects and cleans them in place, every page before the runs that
/// hold it are copied to the caller. With neither the module's lock nor a bucket
/// lock held, and the region pinned so that it stays.
pub fn list(region: *Region, from: u64, to: u64, capacity: u64, count: *u64, next: *u64) c_int {
    const runs = kernel.heap.make(Runs) orelse return -E.NOMEM;
    defer kernel.heap.free(runs);
    runs.* = .{ .to = to, .capacity = capacity };
    const taken_words = kernel.heap.make([streak_words]u64) orelse return -E.NOMEM;
    defer kernel.heap.free(taken_words);
    var streak = Streak{ .taken = taken_words, .pinning = region.isPinning() };
    var word: u64 = @min(from / 64, region.words);
    var full = false;
    while (word < region.words and !full) : (word += 1) {
        if (@atomicLoad(u64, &region.written[word], .monotonic) == 0 and @atomicLoad(u64, &region.pinned[word], .monotonic) == 0) continue;
        const bucket = Region.bucketOfWord(word);
        kernel.lock.holdBucket(region.table, bucket);
        // A page held pinned is written through the pin, which no mapping
        // sees: it is told written in every round while it stays pinned, and
        // in the round that finds it let go.
        const bits = @atomicRmw(u64, &region.written[word], .Xchg, 0, .monotonic) | region.wasPinned(word);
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
        kernel.lock.releaseBucket(region.table, bucket);
        const taken = bits & ~left;
        if (taken != 0) streak.include(region, word, taken);
        if (runs.nearlyFull()) {
            streak.close(region);
            runs.flush();
        }
    }
    if (!full) next.* = ~@as(u64, 0);
    streak.close(region);
    const failed = runs.finish();
    count.* = runs.count;
    return if (failed != 0) -E.FAULT else 0;
}
