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
var bitmap: ?[*]u64 = null;
var unflushed: ?[*]u64 = null;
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
var keep: u64 = no_limit;

var cursor: ?*Layer = null;
var hand: u64 = 0;
var pass_began: u64 = 0;

const settle_ms = 500;

const Evicted = enum { one, none, later, full };

const most_sharing = 256;
const bound = 2048;
const batch = bound / 2;
const folio_pages: u64 = 511;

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

fn clearBit(map: [*]u64, slot: u64) bool {
    const bit = @as(u64, 1) << @intCast(slot % 64);
    return @atomicRmw(u64, &map[slot / 64], .And, ~bit, .acq_rel) & bit != 0;
}

fn setBit(map: [*]u64, slot: u64) void {
    const bit = @as(u64, 1) << @intCast(slot % 64);
    _ = @atomicRmw(u64, &map[slot / 64], .Or, bit, .acq_rel);
}

fn takeSlot() ?u64 {
    const words = (slots + 63) / 64;
    const map = bitmap orelse return null;
    if (words == 0) return null;
    var visited: u64 = 0;
    var word = @atomicLoad(u64, &hint, .monotonic) % words;
    while (visited < words) : (visited += 1) {
        var bits = @atomicLoad(u64, &map[word], .monotonic);
        while (bits != ~@as(u64, 0)) {
            const bit: u64 = @ctz(~bits);
            const slot = word * 64 + bit;
            if (slot >= slots) break;
            const taken = bits | (@as(u64, 1) << @intCast(bit));
            if (@cmpxchgWeak(u64, &map[word], bits, taken, .acq_rel, .monotonic)) |now| {
                bits = now;
                continue;
            }
            @atomicStore(u64, &hint, word, .monotonic);
            return slot;
        }
        word = (word + 1) % words;
    }
    return null;
}

export fn virtax_away_free_slot(slot: u64) callconv(.c) void {
    const map = bitmap orelse return;
    const written = unflushed orelse return;
    if (!clearBit(map, slot)) return;
    if (clearBit(written, slot)) {
        _ = @atomicRmw(u64, &flushing, .Sub, 1, .acq_rel);
    } else {
        _ = @atomicRmw(u64, &used, .Sub, 1, .acq_rel);
    }
    kernel.away.freed();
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
    const written = unflushed orelse return;
    if (draining_len == 0) return;
    for (first_slots[0..ranges], last_slots[0..ranges]) |from, to| _ = kernel.file.finish(target, from & ~folio_pages, to | folio_pages);
    for (draining[0..draining_len]) |slot| {
        if (!clearBit(written, slot)) continue;
        _ = @atomicRmw(u64, &used, .Add, 1, .acq_rel);
        _ = @atomicRmw(u64, &flushing, .Sub, 1, .acq_rel);
    }
    kernel.lock.hold();
    draining_len = 0;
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

export fn virtax_away_read(slot: u64, into: *kernel.Page) callconv(.c) c_int {
    const from = reader orelse file orelse return -E.IO;
    return kernel.file.readAt(from, slot, into);
}

pub fn bring(layer: *Layer, index: u64, slot: u64) Layer.Error!?*kernel.Page {
    const page = kernel.page.new() orelse return error.OutOfMemory;
    if (virtax_away_read(slot, page) != 0) {
        kernel.page.put(page);
        return error.Unreadable;
    }
    var brought = false;
    const found = kernel.store.bring(layer.store, index, slot, page, &brought);
    if (found != page) kernel.page.put(page);
    if (brought) virtax_away_free_slot(slot);
    return found;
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

fn makeRoom(need: u64) bool {
    nudge();
    if (!over(need)) return true;
    kernel.lock.hold();
    defer kernel.lock.release();
    while (over(need)) {
        if (evictOne(false) != .one) {
            kernel.away.kick();
            return false;
        }
    }
    return true;
}

pub fn room(need: u64) c_int {
    while (true) {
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
        kernel.lock.hold();
        var last: Evicted = .one;
        while (inMemory() > low) {
            last = evictOne(true);
            if (last != .one) break;
        }
        kernel.lock.release();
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
            .one, .full => {},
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

fn evictOne(patient: bool) Evicted {
    if (pending_len >= batch) return .full;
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
        if (layer.untouch(index)) {
            hand = index + 1;
            unmap(layer, index);
            continue;
        }
        if (patient and kernel.away.now() -% pass_began < settle_ms) return .later;
        hand = index + 1;
        if (evict(layer, index)) return .one;
    }
    return .none;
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

fn unmap(layer: *Layer, index: u64) void {
    var regions: [most_sharing]*Region = undefined;
    const count = @min(sharing(layer, &regions), most_sharing);
    for (regions[0..count]) |region| region.zap(index, 1);
}

fn evict(layer: *Layer, index: u64) bool {
    var regions: [most_sharing]*Region = undefined;
    const count = sharing(layer, &regions);
    if (count > most_sharing) return false;
    const bucket = Region.bucketOf(index);
    for (regions[0..count]) |region| kernel.lock.holdBucket(region.table, bucket);
    defer for (regions[0..count]) |region| kernel.lock.releaseBucket(region.table, bucket);
    const page = kernel.store.get(layer.store, index) orelse return false;
    if (layer.origin == .file) {
        for (regions[0..count]) |region| region.zap(index, 1);
        return kernel.store.drop(layer.store, index, page);
    }
    const target = file orelse return false;
    const written = unflushed orelse return false;
    const slot = takeSlot() orelse return false;
    setBit(written, slot);
    _ = @atomicRmw(u64, &flushing, .Add, 1, .acq_rel);
    for (regions[0..count]) |region| region.zap(index, 1);
    if (kernel.file.writeAt(target, slot, page) != 0 or !kernel.store.putAway(layer.store, index, page, slot)) {
        virtax_away_free_slot(slot);
        return false;
    }
    pending[pending_len] = slot;
    pending_len += 1;
    return true;
}

pub fn order(argument: *abi.PutAway) c_int {
    const limit = if (argument.keep == no_limit) no_limit else argument.keep / page_size;
    const empty = argument.into[0] == 0;
    const same = !empty and file != null and std.mem.eql(u8, std.mem.sliceTo(&argument.into, 0), std.mem.sliceTo(&path, 0));
    if (!same) {
        if (usedPages() != 0 or flushingPages() != 0 or drain_active) return -E.BUSY;
        pending_len = 0;
        if (!empty) {
            var size: u64 = 0;
            const opened = kernel.file.openAway(@ptrCast(&argument.into), &size) orelse return -E.NOENT;
            const count = size / page_size;
            const map = kernel.heap.words(@max(1, (count + 63) / 64)) orelse {
                kernel.file.close(opened);
                return -E.NOMEM;
            };
            const written = kernel.heap.words(@max(1, (count + 63) / 64)) orelse {
                kernel.heap.free(map);
                kernel.file.close(opened);
                return -E.NOMEM;
            };
            close();
            file = opened;
            reader = kernel.file.openDirect(@ptrCast(&argument.into));
            bitmap = map;
            unflushed = written;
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

pub fn held(argument: *abi.Held) c_int {
    argument.in_memory = inMemory() * page_size;
    argument.put_away = usedPages() * page_size;
    argument.room = roomPages() * page_size;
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
    if (bitmap) |map| kernel.heap.free(map);
    bitmap = null;
    if (unflushed) |map| kernel.heap.free(map);
    unflushed = null;
    pending_len = 0;
    slots = 0;
    @atomicStore(u64, &used, 0, .release);
    @atomicStore(u64, &flushing, 0, .release);
    path = std.mem.zeroes(abi.Path);
}
