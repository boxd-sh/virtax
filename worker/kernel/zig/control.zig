const std = @import("std");
const abi = @import("abi.zig");
const Away = @import("Away.zig");
const freeze = @import("freeze.zig");
const merge = @import("merge.zig");
const kernel = @import("kernel.zig");
const names = @import("names.zig");
const runs = @import("runs.zig");
const written = @import("written.zig");
const read = @import("read.zig");
const write = @import("write.zig");
const Layer = @import("Layer.zig");
const Memory = @import("Memory.zig");
const Region = @import("Region.zig");

const E = kernel.E;
const page_size = kernel.page_size;

fn done(argument: anytype) c_int {
    argument.failure = .none;
    return 0;
}

fn failed(argument: anytype, failure: abi.Failure) c_int {
    argument.failure = failure;
    return 0;
}

fn importLayer(argument: *abi.Import) c_int {
    if (!names.isValid(&argument.layer) or !names.isValidPath(&argument.from)) return -E.INVAL;
    if (Layer.find(&argument.layer) != null) return failed(argument, .layer_exists);
    var size: u64 = 0;
    const file = kernel.file.open(@ptrCast(&argument.from), false, &size) orelse return -E.NOENT;
    const layer = Layer.create(argument.layer, .provided, .file, (size + page_size - 1) / page_size) orelse {
        kernel.file.close(file);
        return -E.NOMEM;
    };
    layer.file = file;
    return done(argument);
}

fn receiveLayer(argument: *abi.Receive) c_int {
    if (!names.isValid(&argument.layer) or argument.size == 0 or argument.size % page_size != 0) return -E.INVAL;
    if (Layer.find(&argument.layer) != null) return failed(argument, .layer_exists);
    _ = Layer.create(argument.layer, .provided, .received, argument.size / page_size) orelse return -E.NOMEM;
    return done(argument);
}

fn createRegion(argument: *abi.Create) c_int {
    if (argument.size == 0 or argument.size % page_size != 0 or argument.depth >= abi.most_layers) return -E.INVAL;
    if (!names.isValid(&argument.own)) return -E.INVAL;
    if (Layer.find(&argument.own) != null) return failed(argument, .layer_exists);
    var under: [abi.most_layers]*Layer = undefined;
    for (argument.over[0..argument.depth], 0..) |*name, index| {
        const layer = Layer.find(name) orelse {
            argument.missing = name.*;
            return failed(argument, .no_such_layer);
        };
        if (layer.is == .own) return -E.INVAL;
        if (!layer.isWhole()) {
            argument.missing = name.*;
            return failed(argument, .layer_incomplete);
        }
        under[index] = layer;
    }
    const region = Region.create(under[0..argument.depth], argument.own, argument.size / page_size) catch return -E.NOMEM;
    region.describe(&argument.region);
    return done(argument);
}

fn exportLayer(argument: *abi.Export) c_int {
    if (!names.isValidPath(&argument.to)) return -E.INVAL;
    const layer = Layer.find(&argument.layer) orelse return failed(argument, .no_such_layer);
    if (layer.is != .shared) return failed(argument, .not_shared);
    var size: u64 = 0;
    const file = kernel.file.open(@ptrCast(&argument.to), true, &size) orelse return -E.NOENT;
    defer kernel.file.close(file);
    const answer = kernel.store.writeTo(layer.store, file);
    if (answer < 0) return answer;
    return done(argument);
}

fn mapRegion(argument: *abi.Map) c_int {
    if (!names.isValid(&argument.into) or argument.at % page_size != 0) return -E.INVAL;
    const region = Region.find(&argument.region) orelse return failed(argument, .no_such_region);
    // A region a write() lays into now stays out of every memory until that
    // write has ended: it began laying into no memory, and lays past any seal.
    if (region.memory != null or region.isWritten()) return -E.BUSY;
    const existing = Memory.find(&argument.into);
    if (existing) |memory| {
        if (memory.overlaps(argument.at / page_size, region.pages)) return -E.INVAL;
    }
    const memory = existing orelse Memory.create(argument.into) orelse return -E.NOMEM;
    memory.add(region, argument.at);
    return done(argument);
}

fn freezeRegion(argument: *abi.Freeze) c_int {
    if (!names.isValid(&argument.own)) return -E.INVAL;
    const region = Region.find(&argument.region.name) orelse return failed(argument, .no_such_region);
    if (Layer.find(&argument.own) != null) return failed(argument, .layer_exists);
    freeze.region(region, argument.own) catch |failure| return switch (failure) {
        error.TooDeep => -E.NOSPC,
        error.OutOfMemory => -E.NOMEM,
    };
    region.describe(&argument.region);
    return done(argument);
}

/// The layers a merge holds while it brings their pages back.
const Merging = struct {
    layers: [abi.most_layers]*Layer = undefined,
    count: usize = 0,

    /// Lets the layers go once the merge is done: eviction may take their
    /// pages again.
    fn done(merging: *const Merging) void {
        for (merging.layers[0..merging.count]) |layer| {
            _ = @atomicRmw(u32, &layer.merging, .Sub, 1, .acq_rel);
            layer.put();
        }
    }
};

/// Before a merge takes the module's lock: the pages its layers have put away
/// are brought back with that lock not held ([`merge.bringBack`]), each
/// layer held and left by eviction until the merge is done, so that the
/// merge itself reads next to nothing from the file while every other call,
/// every fault that makes room and the away thread wait for it. Whatever
/// the merge refuses is left to it to refuse, under the lock.
fn bringBackForMerge(argument: *const abi.Merge, merging: *Merging) void {
    if (!Away.limited() and Away.usedPages() == 0) return;
    if (argument.count == 0 or argument.count > abi.most_layers) return;
    var pages: u64 = 0;
    kernel.lock.hold();
    if (Region.find(&argument.region.name)) |region| {
        pages = region.pages;
        if (merge.find(region.chain, argument.layers[0..argument.count])) |at| {
            for (region.chain.layers[at .. at + argument.count]) |layer| {
                layer.hold();
                _ = @atomicRmw(u32, &layer.merging, .Add, 1, .acq_rel);
                merging.layers[merging.count] = layer;
                merging.count += 1;
            }
        }
    }
    kernel.lock.release();
    @call(.never_inline, merge.bringBack, .{ merging.layers[0..merging.count], pages });
}

fn mergeLayers(argument: *abi.Merge) c_int {
    if (!names.isValid(&argument.as) or argument.count == 0 or argument.count > abi.most_layers) return -E.INVAL;
    const region = Region.find(&argument.region.name) orelse return failed(argument, .no_such_region);
    if (Layer.find(&argument.as) != null) return failed(argument, .layer_exists);
    const merged = argument.layers[0..argument.count];
    for (merged) |*name| {
        if (Layer.find(name) == null) {
            argument.missing = name.*;
            return failed(argument, .no_such_layer);
        }
    }
    const at = merge.find(region.chain, merged) orelse return failed(argument, .not_together);
    for (region.chain.layers[at .. at + argument.count]) |layer| {
        if (layer.is == .own or layer.origin == .file or !layer.isWhole()) return -E.INVAL;
    }
    merge.region(region, at, argument.count, argument.as) catch |failure| return switch (failure) {
        error.OutOfMemory => -E.NOMEM,
        error.Unreadable => -E.IO,
    };
    region.describe(&argument.region);
    return done(argument);
}

/// Finds the region under the module's lock and pins it, so that it is not
/// removed, then tells its written pages without that lock: the runs are
/// copied to the caller, which may fault on a region's mapping, and such a
/// fault takes the module's lock when pages are put away. One call at a
/// time tells a region's pages; another waits for it.
fn writtenPages(argument: *abi.Written) c_int {
    kernel.lock.hold();
    const region = Region.find(&argument.region) orelse {
        kernel.lock.release();
        return failed(argument, .no_such_region);
    };
    region.pin();
    kernel.lock.release();
    defer region.unpin();
    region.beginListing();
    defer region.endListing();
    const answer = written.list(region, argument.from, argument.runs, argument.capacity, &argument.count, &argument.next);
    if (answer != 0) return answer;
    return done(argument);
}

/// The most regions told in one call, so that the module's buffer for them
/// stays small (about 1.5 MiB): a caller asks again from where it got to.
const most_listed = 4096;

/// Lists the regions from `from` on, at most `capacity` of them, and says how
/// many there are in all: each one taken under the module's lock, so that no
/// region is removed nor frozen while it is read, and copied to the caller
/// once that lock is released, since the copy may fault.
fn listRegions(argument: *abi.Regions) c_int {
    const most = @min(argument.capacity, most_listed);
    const listed: ?[*]abi.Listed = if (most == 0) null else kernel.heap.many(abi.Listed, most) orelse return -E.NOMEM;
    defer if (listed) |made| kernel.heap.free(made);
    var total: u64 = 0;
    var count: u64 = 0;
    kernel.lock.hold();
    var at = Region.all;
    while (at) |region| : (at = region.next) {
        defer total += 1;
        if (total < argument.from or count >= most) continue;
        const entry = &listed.?[count];
        const own = region.chain.top();
        @memset(std.mem.asBytes(entry), 0);
        entry.region = region.name;
        entry.own = own.name;
        entry.size = region.pages * kernel.page_size;
        kernel.store.counts(own.store, &entry.held, &entry.away);
        if (region.memory) |memory| {
            entry.memory = memory.name;
            entry.taken = @intFromBool(memory.isTaken());
            entry.mapped = @intFromBool(kernel.inode.mapped(memory.inode));
        }
        count += 1;
    }
    kernel.lock.release();
    if (count != 0 and kernel.heap.copyToUser(argument.entries, listed.?, count * @sizeOf(abi.Listed)) != 0) return -E.FAULT;
    argument.count = count;
    argument.total = total;
    return 0;
}

/// Finds the layer under the module's lock and holds it, then tells its
/// runs without that lock, as `writtenPages` does.
fn holdsLayer(argument: *abi.Holds) c_int {
    kernel.lock.hold();
    const layer = Layer.find(&argument.layer) orelse {
        kernel.lock.release();
        return failed(argument, .no_such_layer);
    };
    layer.hold();
    kernel.lock.release();
    defer layer.put();
    argument.failure = .none;
    return runs.ofLayer(layer, argument.runs, argument.capacity, &argument.count);
}

fn removeRegion(argument: *abi.Remove) c_int {
    const region = Region.find(&argument.region) orelse return failed(argument, .no_such_region);
    if (region.memory) |memory| {
        if (memory.isTaken()) return failed(argument, .region_in_use);
    }
    if (region.isPinned()) return failed(argument, .region_in_use);
    region.unlist();
    if (region.memory) |memory| memory.drop(region);
    region.destroy();
    return done(argument);
}

fn putAway(argument: *abi.PutAway) c_int {
    if (argument.into[0] != 0 and !names.isValidPath(&argument.into)) return -E.INVAL;
    const answer = Away.order(argument);
    if (answer != 0) return answer;
    return done(argument);
}

fn forgetLayer(argument: *abi.Forget) c_int {
    const layer = Layer.find(&argument.layer) orelse return failed(argument, .no_such_layer);
    if (layer.under != 0) return failed(argument, .layer_in_use);
    layer.unlistLater();
    return done(argument);
}

/// Finds the region under the module's lock and pins it, so that it is not
/// removed, then reads it without that lock: the pages are copied to the
/// caller, which may fault on a region's mapping, and such a fault takes the
/// module's lock when pages are put away.
fn readPages(argument: *abi.Read) c_int {
    kernel.lock.hold();
    const region = Region.find(&argument.region) orelse {
        kernel.lock.release();
        return failed(argument, .no_such_region);
    };
    region.pin();
    kernel.lock.release();
    defer region.unpin();
    const answer = read.pages(region, argument.from / kernel.page_size, argument.size / kernel.page_size, argument.buffer, argument.zeros, argument.capacity, &argument.count);
    if (answer != 0) return answer;
    return done(argument);
}

fn writePages(argument: *abi.Write) c_int {
    kernel.lock.hold();
    const region = Region.find(&argument.region) orelse {
        kernel.lock.release();
        return failed(argument, .no_such_region);
    };
    // The memory the write lays into is the one it began laying into, kept
    // here: the region's own may be read again only under the module's lock.
    const laying = region.memory;
    if (laying) |memory| {
        if (memory.isSealed()) {
            kernel.lock.release();
            return failed(argument, .region_in_use);
        }
        memory.beginLaying();
    }
    region.pin();
    region.beginWriting();
    kernel.lock.release();
    defer region.unpin();
    defer region.endWriting();
    defer if (laying) |memory| memory.endLaying();
    kernel.hooks.holdWrite();
    var no_room = false;
    const answer = write.pages(region, argument.from / kernel.page_size, argument.size / kernel.page_size, argument.buffer, &argument.written, &no_room);
    if (answer != 0) return answer;
    if (no_room) return failed(argument, .no_room);
    return done(argument);
}

/// What abi.zig says the ABI's number is, for the module's C side to compare
/// with abi.h's before it loads.
export const virtax_abi_version: u32 = abi.version;

export fn virtax_control_ioctl(command: u32, argument: [*]u8) callconv(.c) c_int {
    if (command == abi.control.read) return readPages(@ptrCast(@alignCast(argument)));
    if (command == abi.control.write) return writePages(@ptrCast(@alignCast(argument)));
    if (command == abi.control.written) return writtenPages(@ptrCast(@alignCast(argument)));
    if (command == abi.control.holds) return holdsLayer(@ptrCast(@alignCast(argument)));
    if (command == abi.control.regions) return listRegions(@ptrCast(@alignCast(argument)));
    if (command == abi.control.merge) return @call(.never_inline, mergeBroughtBack, .{argument});
    return @call(.never_inline, locked, .{ command, argument });
}

/// A merge: its layers' pages brought back first with the module's lock not
/// held, then the merge under it. Its own frame keeps the layers it holds
/// off the ioctl's.
fn mergeBroughtBack(argument: [*]u8) c_int {
    var merging: Merging = .{};
    @call(.never_inline, bringBackForMerge, .{ @as(*const abi.Merge, @ptrCast(@alignCast(argument))), &merging });
    defer merging.done();
    return @call(.never_inline, locked, .{ abi.control.merge, argument });
}

/// The module's calls made under its lock.
fn locked(command: u32, argument: [*]u8) c_int {
    kernel.lock.hold();
    const answer = switch (command) {
        abi.control.import => importLayer(@ptrCast(@alignCast(argument))),
        abi.control.create => createRegion(@ptrCast(@alignCast(argument))),
        abi.control.@"export" => exportLayer(@ptrCast(@alignCast(argument))),
        abi.control.map => mapRegion(@ptrCast(@alignCast(argument))),
        abi.control.freeze => freezeRegion(@ptrCast(@alignCast(argument))),
        abi.control.receive => receiveLayer(@ptrCast(@alignCast(argument))),
        abi.control.remove => removeRegion(@ptrCast(@alignCast(argument))),
        abi.control.forget => forgetLayer(@ptrCast(@alignCast(argument))),
        abi.control.put_away => putAway(@ptrCast(@alignCast(argument))),
        abi.control.held => Away.held(@ptrCast(@alignCast(argument))),
        abi.control.merge => mergeLayers(@ptrCast(@alignCast(argument))),
        else => -E.NOTTY,
    };
    // What a forget, a region's removal or a failed merge gave up is freed with the
    // lock released: freeing a large layer's pages takes as long as the
    // layer is large, and no other machine's work waits for it.
    const gone = Layer.takeGone();
    kernel.lock.release();
    Layer.freeGone(gone);
    return answer;
}
