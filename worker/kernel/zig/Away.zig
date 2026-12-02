const std = @import("std");
const abi = @import("abi.zig");
const kernel = @import("kernel.zig");
const Chain = @import("Chain.zig");
const Layer = @import("Layer.zig");
const Region = @import("Region.zig");

const E = kernel.E;
const page_size = kernel.page_size;
const no_limit = std.math.maxInt(u64);

var file: ?*kernel.File = null;
var reader: ?*kernel.File = null;
var path: abi.Path = std.mem.zeroes(abi.Path);
var slots: u64 = 0;
var states: ?[*]u64 = null;
var used: u64 = 0;
var flushing: u64 = 0;
var pending: [batch]u64 = undefined;
var pending_len: u64 = 0;
var draining: [batch]u64 = undefined;
var draining_len: u64 = 0;
var first_slots: [batch]u64 = undefined;
var last_slots: [batch]u64 = undefined;
var ranges: u64 = 0;
var drain_active = false;
var hint: u64 = 0;
var begun: u64 = 0;
var last_evicted: u64 = 0;
var ended: u64 = 0;
var keep: u64 = no_limit;

var cursor: ?*Layer = null;
var hand: u64 = 0;
var pass_began: u64 = 0;

const settle_ms = 500;

const Evicted = enum { one, none, later, full };

const most_sharing = 256;
const bound = 2048;
const batch = bound / 2;

fn keeping() u64 {
    return @atomicLoad(u64, &keep, .acquire);
}

pub fn limited() bool {
    return keeping() != no_limit;
}

fn margin(limit: u64) u64 {
    return @max(limit / 64, 2048);
}

pub fn usedPages() u64 {
    return @atomicLoad(u64, &used, .acquire);
}

fn flushingPages() u64 {
    return @atomicLoad(u64, &flushing, .acquire);
}

pub fn roomPages() u64 {
    return slots -| (usedPages() + flushingPages());
}

fn inMemory() u64 {
    return kernel.away.held() + flushingPages();
}

const State = enum(u2) {
    free = 0,
    used = 1,
    unflushed = 2,
    abandoned = 3,
};

const per_word = 32;
const evens: u64 = 0x5555_5555_5555_5555;

fn stateWords(count: u64) u64 {
    return @max(1, (count + per_word - 1) / per_word);
}

fn shiftOf(slot: u64) u6 {
    return @intCast((slot % per_word) * 2);
}

fn stateOf(slot: u64) State {
    const map = states orelse return .free;
    return @fromBackingInt(@intCast(@as(u2, @truncate(@atomicLoad(u64, &map[slot / per_word], .acquire) >> shiftOf(slot)))));
}

fn change(slot: u64, from: State, to: State) bool {
    const map = states orelse return false;
    const shift = shiftOf(slot);
    const field = @as(u64, 3) << shift;
    var word = @atomicLoad(u64, &map[slot / per_word], .acquire);
    while (true) {
        if ((word & field) >> shift != @backingInt(from)) return false;
        const changed = (word & ~field) | (@as(u64, @backingInt(to)) << shift);
        word = @cmpxchgWeak(u64, &map[slot / per_word], word, changed, .acq_rel, .acquire) orelse return true;
    }
}

fn takeSlot() ?u64 {
    const words = (slots + per_word - 1) / per_word;
    const map = states orelse return null;
    if (words == 0) return null;
    var visited: u64 = 0;
    var word = @atomicLoad(u64, &hint, .monotonic) % words;
    while (visited < words) : (visited += 1) {
        var fields = @atomicLoad(u64, &map[word], .monotonic);
        while (true) {
            const empty = ~(fields | (fields >> 1)) & evens;
            if (empty == 0) break;
            const shift: u6 = @intCast(@ctz(empty));
            const taken = fields | (@as(u64, @backingInt(State.unflushed)) << shift);
            if (@cmpxchgWeak(u64, &map[word], fields, taken, .acq_rel, .monotonic)) |now| {
                fields = now;
                continue;
            }
            _ = @atomicRmw(u64, &flushing, .Add, 1, .acq_rel);
            @atomicStore(u64, &hint, word, .monotonic);
            return word * per_word + shift / 2;
        }
        word = (word + 1) % words;
    }
    return null;
}

export fn virtax_away_free_slot(slot: u64) callconv(.c) void {
    if (slot >= slots) return;
    if (change(slot, .used, .free)) {
        _ = @atomicRmw(u64, &used, .Sub, 1, .acq_rel);
        kernel.away.freed();
        return;
    }
    _ = change(slot, .unflushed, .abandoned);
}

fn drained(slot: u64) bool {
    if (change(slot, .unflushed, .used)) {
        _ = @atomicRmw(u64, &used, .Add, 1, .acq_rel);
        _ = @atomicRmw(u64, &flushing, .Sub, 1, .acq_rel);
        return false;
    }
    if (change(slot, .abandoned, .free)) {
        _ = @atomicRmw(u64, &flushing, .Sub, 1, .acq_rel);
        return true;
    }
    return false;
}

fn lessSlot(_: void, a: u64, b: u64) bool {
    return a < b;
}

fn launch() void {
    const target = file orelse return;
    kernel.lock.hold();
    const count = pending_len;
    @memcpy(draining[0..count], pending[0..count]);
    pending_len = 0;
    draining_len = count;
    drain_active = count != 0;
    kernel.lock.release();
    ranges = 0;
    if (count == 0) return;
    const launched = draining[0..count];
    std.mem.sort(u64, launched, {}, lessSlot);
    var first = launched[0];
    var last = first;
    for (launched[1..]) |slot| {
        if (slot <= last + 1) {
            last = @max(last, slot);
            continue;
        }
        first_slots[ranges] = first;
        last_slots[ranges] = last;
        ranges += 1;
        first = slot;
        last = slot;
    }
    first_slots[ranges] = first;
    last_slots[ranges] = last;
    ranges += 1;
    for (first_slots[0..ranges], last_slots[0..ranges]) |from, to| _ = kernel.file.start(target, from, to);
}

fn finish() void {
    const target = file orelse return;
    if (draining_len == 0) return;
    for (first_slots[0..ranges], last_slots[0..ranges]) |from, to| _ = kernel.file.finish(target, from, to);
    kernel.lock.hold();
    for (draining[0..draining_len]) |slot| _ = drained(slot);
    draining_len = 0;
    kernel.file.tidy(target, pending_len);
    ranges = 0;
    drain_active = false;
    kernel.lock.release();
    kernel.away.freed();
}

fn drain() void {
    finish();
    launch();
    finish();
}

export fn virtax_away_flush() callconv(.c) void {
    drain();
}

export fn virtax_away_listed() callconv(.c) bool {
    return @atomicLoad(u64, &pending_len, .acquire) != 0 or @atomicLoad(u64, &draining_len, .acquire) != 0;
}

export fn virtax_away_read(slot: u64, into: *kernel.Page) callconv(.c) c_int {
    const cached = switch (stateOf(slot)) {
        .unflushed, .abandoned => true,
        .free, .used => false,
    };
    const from = (if (cached) file else reader orelse file) orelse return -E.IO;
    return kernel.file.readAt(from, slot, into);
}

fn bringOne(layer: *Layer, index: u64, slot: u64) Layer.Error!?*kernel.Page {
    const page = kernel.page.new() orelse return error.OutOfMemory;
    if (virtax_away_read(slot, page) != 0) {
        kernel.page.put(page);
        return error.Unreadable;
    }
    var brought = false;
    beginBringing();
    const found = kernel.store.bring(layer.store, index, slot, page, &brought);
    if (brought) virtax_away_free_slot(slot);
    endBringing();
    if (found != page) kernel.page.put(page);
    return found;
}

pub const run_pages = kernel.file.run_pages;

fn headroom() u64 {
    const limit = keeping();
    if (limit == no_limit) return run_pages;
    return limit -| inMemory();
}

fn slotFor(slot: u64, index: u64, at: u64) ?u64 {
    if (at >= index) return slot + (at - index);
    if (slot < index - at) return null;
    return slot - (index - at);
}

fn inRun(layer: *Layer, index: u64, slot: u64, at: u64) bool {
    const wanted = slotFor(slot, index, at) orelse return false;
    if (wanted >= slots) return false;
    return kernel.store.slot(layer.store, at) == wanted + 1 and stateOf(wanted) == .used;
}

pub fn bring(layer: *Layer, index: u64, slot: u64) Layer.Error!?*kernel.Page {
    if (stateOf(slot) != .used) return bringOne(layer, index, slot);
    const group = index & ~@as(u64, run_pages - 1);
    const most = @min(run_pages, 1 + headroom());
    var first = index;
    var last = index;
    while (last + 1 < group + run_pages and last - first + 1 < most and inRun(layer, index, slot, last + 1)) last += 1;
    while (first > group and last - first + 1 < most and inRun(layer, index, slot, first - 1)) first -= 1;
    if (first == last) return bringOne(layer, index, slot);
    const count: u32 = @intCast(last - first + 1);
    var pages: [run_pages]*kernel.Page = undefined;
    var made: u32 = 0;
    while (made < count) : (made += 1) {
        pages[made] = kernel.page.new() orelse break;
    }
    if (made < count) {
        for (pages[0..made]) |page| kernel.page.put(page);
        return bringOne(layer, index, slot);
    }
    const from = reader orelse file orelse {
        for (pages[0..count]) |page| kernel.page.put(page);
        return error.Unreadable;
    };
    if (kernel.file.readRun(from, slotFor(slot, index, first).?, &pages, count) != 0) {
        for (pages[0..count]) |page| kernel.page.put(page);
        return error.Unreadable;
    }
    var result: ?*kernel.Page = null;
    for (pages[0..count], 0..) |page, offset| {
        const at = first + offset;
        const at_slot = slotFor(slot, index, at).?;
        var brought = false;
        beginBringing();
        const found = kernel.store.bring(layer.store, at, at_slot, page, &brought);
        if (brought) virtax_away_free_slot(at_slot);
        endBringing();
        if (at == index) result = found;
        if (found != page) kernel.page.put(page);
    }
    return result;
}

fn over(need: u64) bool {
    const limit = keeping();
    return limit != no_limit and inMemory() + need > limit;
}

fn nudge() void {
    const limit = keeping();
    if (limit == no_limit) return;
    if (inMemory() + margin(limit) / 2 > limit) kernel.away.kick();
}

fn heldOver(need: u64) bool {
    const limit = keeping();
    return limit != no_limit and kernel.away.held() + need > limit;
}

fn makeRoom(need: u64) bool {
    nudge();
    if (!over(need)) return true;
    kernel.lock.hold();
    defer kernel.lock.release();
    var evicted: u64 = 0;
    while (over(need) and (evicted < need or heldOver(need))) {
        switch (evictOne(false, need - @min(evicted, need - 1))) {
            .one => evicted += last_evicted,
            .full => {
                kernel.away.flush();
                return false;
            },
            .none, .later => {
                kernel.away.kick();
                return false;
            },
        }
    }
    return true;
}

pub fn room(need: u64) c_int {
    while (true) {
        if (kernel.away.dying()) return -E.INTR;
        const seen = kernel.away.seen();
        if (makeRoom(need)) return 0;
        if (kernel.away.wait(seen) != 0) return -E.INTR;
    }
}

export fn virtax_away_work() callconv(.c) u64 {
    while (true) {
        const limit = keeping();
        const low = limit -| margin(limit);
        if (limit == no_limit or inMemory() <= low) {
            drain();
            return 0;
        }
        var last: Evicted = .one;
        while (inMemory() > low) {
            kernel.lock.hold();
            last = evictOne(true, inMemory() -| low);
            kernel.lock.release();
            if (last != .one) break;
        }
        finish();
        launch();
        switch (last) {
            .later => {
                finish();
                return settle_ms;
            },
            .none => {
                finish();
                return 0;
            },
            .one => {},
            .full => if (pending_len == 0 and draining_len == 0 and cacheLeft() == 0) {
                if (file) |target| kernel.file.tidy(target, 0);
                if (cacheLeft() == 0) return settle_ms;
            },
        }
    }
}

pub fn unlisted(layer: *Layer) void {
    if (cursor != layer) return;
    cursor = null;
    hand = 0;
    layer.put();
}

fn advance() ?*Layer {
    const previous = cursor;
    const next = if (previous) |was| (if (was.isListed()) was.next else Layer.all) else Layer.all;
    if (next == null) pass_began = kernel.away.now();
    if (next) |layer| layer.hold();
    if (previous) |was| was.put();
    cursor = next;
    hand = 0;
    return next;
}

fn cacheLeft() u64 {
    const target = file orelse return bound;
    return bound -| @max(kernel.file.cached(target), pending_len + draining_len);
}

fn evictOne(patient: bool, want: u64) Evicted {
    if (pending_len >= batch or cacheLeft() == 0) return .full;
    var visits: u64 = 0;
    const limit = 2 * (kernel.away.held() + 1) + 64;
    var wrapped: u32 = 0;
    while (visits < limit) : (visits += 1) {
        const layer = blk: {
            if (cursor) |current| {
                if (current.isListed()) break :blk current;
            }
            break :blk advance() orelse return .none;
        };
        var index = hand;
        if (@atomicLoad(bool, &layer.filling, .acquire) or !kernel.store.nextPage(layer.store, &index)) {
            if (advance() == null) {
                wrapped += 1;
                if (wrapped > 2) return .none;
            }
            continue;
        }
        if (layer.isTouched(index)) {
            hand = index + spare(layer, index);
            continue;
        }
        if (patient and kernel.away.now() -% pass_began < settle_ms) return .later;
        const most = @min(@max(want, 1), batch - pending_len, groupEnd(index) - index, cacheLeft());
        if (most == 0) return .full;
        const evicted = evict(layer, index, most) catch {
            hand = index + 1;
            return .none;
        };
        hand = index + @max(evicted, 1);
        last_evicted = evicted;
        if (evicted != 0) return .one;
    }
    return .none;
}

fn groupEnd(index: u64) u64 {
    return (index | (run_pages - 1)) + 1;
}

fn spare(layer: *Layer, index: u64) u64 {
    const end = groupEnd(index);
    var last = index;
    _ = layer.untouch(index);
    while (last + 1 < end and kernel.store.get(layer.store, last + 1) != null and layer.untouch(last + 1)) last += 1;
    unmap(layer, index, last - index + 1);
    return last - index + 1;
}

fn sharing(layer: *Layer, into: *[most_sharing]*Region) u32 {
    var count: u32 = 0;
    var region = Region.all;
    while (region) |found| : (region = found.next) {
        const chain = @atomicLoad(*Chain, &found.chain, .acquire);
        for (chain.layers[0..chain.depth]) |under| {
            if (under != layer) continue;
            if (count < most_sharing) into[count] = found;
            count += 1;
            break;
        }
    }
    std.mem.sort(*Region, into[0..@min(count, most_sharing)], {}, struct {
        fn less(_: void, a: *Region, b: *Region) bool {
            return @intFromPtr(a) < @intFromPtr(b);
        }
    }.less);
    return count;
}

fn unmap(layer: *Layer, index: u64, pages: u64) void {
    var regions: [most_sharing]*Region = undefined;
    const count = @min(sharing(layer, &regions), most_sharing);
    for (regions[0..count]) |region| region.zap(index, pages);
}

fn takeRun(most: u64, got: *u64) ?u64 {
    const first = takeSlot() orelse return null;
    var count: u64 = 1;
    while (count < most and first + count < slots and change(first + count, .free, .unflushed)) : (count += 1) {
        _ = @atomicRmw(u64, &flushing, .Add, 1, .acq_rel);
    }
    got.* = count;
    return first;
}

fn evict(layer: *Layer, index: u64, most: u64) error{Unwritten}!u64 {
    var regions: [most_sharing]*Region = undefined;
    const count = sharing(layer, &regions);
    if (count > most_sharing) return 0;
    const bucket = Region.bucketOf(index);
    for (regions[0..count]) |region| kernel.lock.holdBucket(region.table, bucket);
    defer for (regions[0..count]) |region| kernel.lock.releaseBucket(region.table, bucket);
    var pages: [run_pages]*kernel.Page = undefined;
    var found: u64 = 0;
    while (found < most) : (found += 1) {
        const at = index + found;
        if (found != 0 and layer.isTouched(at)) break;
        pages[found] = kernel.store.get(layer.store, at) orelse break;
    }
    if (found == 0) return 0;
    if (layer.origin == .file) {
        for (regions[0..count]) |region| region.zap(index, found);
        var dropped: u64 = 0;
        for (pages[0..found], 0..) |page, offset| {
            if (kernel.store.drop(layer.store, index + offset, page)) dropped += 1;
        }
        return dropped;
    }
    const target = file orelse return 0;
    var taken: u64 = 0;
    const first = takeRun(found, &taken) orelse return 0;
    for (0..taken) |offset| {
        pending[pending_len] = first + offset;
        pending_len += 1;
    }
    for (regions[0..count]) |region| region.zap(index, taken);
    if (kernel.file.writeRun(target, first, &pages, @intCast(taken)) != 0) {
        for (0..taken) |offset| _ = change(first + offset, .unflushed, .abandoned);
        return error.Unwritten;
    }
    var evicted: u64 = 0;
    for (pages[0..taken], 0..) |page, offset| {
        if (kernel.store.putAway(layer.store, index + offset, page, first + offset)) {
            evicted += 1;
        } else {
            _ = change(first + offset, .unflushed, .abandoned);
        }
    }
    return evicted;
}

pub fn order(argument: *abi.PutAway) c_int {
    const limit = if (argument.keep == no_limit) no_limit else argument.keep / page_size;
    const empty = argument.into[0] == 0;
    const same = !empty and file != null and std.mem.eql(u8, std.mem.sliceTo(&argument.into, 0), std.mem.sliceTo(&path, 0));
    if (!same) {
        if (flushingPages() != 0 or drain_active) {
            kernel.away.flush();
            return -E.BUSY;
        }
        if (usedPages() != 0) return -E.BUSY;
        pending_len = 0;
        if (!empty) {
            var size: u64 = 0;
            const opened = kernel.file.openAway(@ptrCast(&argument.into), &size) orelse return -E.NOENT;
            const count = size / page_size;
            const map = kernel.heap.words(stateWords(count)) orelse {
                kernel.file.close(opened);
                return -E.NOMEM;
            };
            var beyond = count;
            while (beyond < stateWords(count) * per_word) : (beyond += 1) {
                map[beyond / per_word] |= @as(u64, @backingInt(State.used)) << shiftOf(beyond);
            }
            close();
            file = opened;
            reader = kernel.file.openDirect(@ptrCast(&argument.into));
            states = map;
            slots = count;
            path = argument.into;
        } else {
            close();
        }
    }
    @atomicStore(u64, &keep, limit, .release);
    kernel.away.kick();
    argument.keeping = if (limit == no_limit) no_limit else limit * page_size;
    argument.room = roomPages() * page_size;
    return 0;
}

fn beginBringing() void {
    _ = @atomicRmw(u64, &begun, .Add, 1, .acq_rel);
}

fn endBringing() void {
    _ = @atomicRmw(u64, &ended, .Add, 1, .acq_rel);
}

pub fn held(argument: *abi.Held) c_int {
    var tries: u32 = 0;
    while (true) : (tries += 1) {
        const before = @atomicLoad(u64, &ended, .acquire);
        argument.in_memory = inMemory() * page_size;
        argument.put_away = usedPages() * page_size;
        argument.room = roomPages() * page_size;
        if (@atomicLoad(u64, &begun, .acquire) == before and @atomicLoad(u64, &ended, .acquire) == before) break;
        if (tries == 100_000) break;
        kernel.away.pause();
    }
    argument.layers = 0;
    var layer = Layer.all;
    while (layer) |found| : (layer = found.next) argument.layers += 1;
    argument.regions = 0;
    var region = Region.all;
    while (region) |found| : (region = found.next) argument.regions += 1;
    return 0;
}

pub fn close() void {
    if (cursor) |layer| layer.put();
    cursor = null;
    hand = 0;
    if (reader) |opened| kernel.file.close(opened);
    reader = null;
    if (file) |opened| kernel.file.close(opened);
    file = null;
    if (states) |map| kernel.heap.free(map);
    states = null;
    pending_len = 0;
    draining_len = 0;
    slots = 0;
    @atomicStore(u64, &used, 0, .release);
    @atomicStore(u64, &flushing, 0, .release);
    path = std.mem.zeroes(abi.Path);
}
