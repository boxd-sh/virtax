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
    if (region.memory != null) return -E.BUSY;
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

fn writtenPages(argument: *abi.Written) c_int {
    const region = Region.find(&argument.region) orelse return failed(argument, .no_such_region);
    const answer = written.list(region, argument.from, argument.runs, argument.capacity, &argument.count, &argument.next);
    if (answer != 0) return answer;
    return done(argument);
}

fn holdsLayer(argument: *abi.Holds) c_int {
    const layer = Layer.find(&argument.layer) orelse return failed(argument, .no_such_layer);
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
    layer.unlist();
    return done(argument);
}

fn readPages(argument: *abi.Read) c_int {
    kernel.lock.hold();
    const region = Region.find(&argument.region) orelse {
        kernel.lock.release();
        return failed(argument, .no_such_region);
    };
    const taken: ?*Memory = if (region.memory) |memory| (if (memory.isTaken()) memory else null) else null;
    if (taken) |memory| {
        memory.pin();
        kernel.lock.release();
    }
    defer if (taken) |memory| memory.unpin() else kernel.lock.release();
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
    if (region.memory) |memory| {
        if (memory.isTaken()) {
            kernel.lock.release();
            return failed(argument, .region_in_use);
        }
    }
    region.pin();
    kernel.lock.release();
    defer region.unpin();
    const answer = write.pages(region, argument.from / kernel.page_size, argument.size / kernel.page_size, argument.buffer, &argument.written);
    if (answer != 0) return answer;
    return done(argument);
}

export fn virtax_control_ioctl(command: u32, argument: [*]u8) callconv(.c) c_int {
    if (command == abi.control.read) return readPages(@ptrCast(@alignCast(argument)));
    if (command == abi.control.write) return writePages(@ptrCast(@alignCast(argument)));
    kernel.lock.hold();
    defer kernel.lock.release();
    return switch (command) {
        abi.control.import => importLayer(@ptrCast(@alignCast(argument))),
        abi.control.create => createRegion(@ptrCast(@alignCast(argument))),
        abi.control.@"export" => exportLayer(@ptrCast(@alignCast(argument))),
        abi.control.map => mapRegion(@ptrCast(@alignCast(argument))),
        abi.control.freeze => freezeRegion(@ptrCast(@alignCast(argument))),
        abi.control.written => writtenPages(@ptrCast(@alignCast(argument))),
        abi.control.receive => receiveLayer(@ptrCast(@alignCast(argument))),
        abi.control.holds => holdsLayer(@ptrCast(@alignCast(argument))),
        abi.control.remove => removeRegion(@ptrCast(@alignCast(argument))),
        abi.control.forget => forgetLayer(@ptrCast(@alignCast(argument))),
        abi.control.put_away => putAway(@ptrCast(@alignCast(argument))),
        abi.control.held => Away.held(@ptrCast(@alignCast(argument))),
        abi.control.merge => mergeLayers(@ptrCast(@alignCast(argument))),
        else => -E.NOTTY,
    };
}
