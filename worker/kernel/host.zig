const std = @import("std");
const abi = @import("abi.zig");

pub const panic = std.debug.no_panic;

const page_size = 4096;
const ENOENT = 2;
const ENOMEM = 12;
const EBUSY = 16;
const EINVAL = 22;
const ENOSPC = 28;
const ENOTTY = 25;

extern fn virtax_alloc(size: usize) ?*anyopaque;
extern fn virtax_free(pointer: ?*anyopaque) void;
extern fn virtax_lock() void;
extern fn virtax_unlock() void;
extern fn virtax_store_new() ?*anyopaque;
extern fn virtax_store_free(store: *anyopaque) void;
extern fn virtax_store_get(store: *anyopaque, index: u64) ?*anyopaque;
extern fn virtax_store_put(store: *anyopaque, index: u64, page: *anyopaque) c_int;
extern fn virtax_store_absent(store: *anyopaque, index: u64) bool;
extern fn virtax_store_mark_absent(store: *anyopaque, index: u64) c_int;
extern fn virtax_store_export(store: *anyopaque, file: *anyopaque) c_int;
extern fn virtax_page_new() ?*anyopaque;
extern fn virtax_page_copy(to: *anyopaque, from: *anyopaque) void;
extern fn virtax_page_put(page: *anyopaque) void;
extern fn virtax_page_get(page: *anyopaque) void;
extern fn virtax_zero_page() *anyopaque;
extern fn virtax_file_open(path: [*:0]const u8, write: bool, size: *u64) ?*anyopaque;
extern fn virtax_file_close(file: *anyopaque) void;
extern fn virtax_file_page(file: *anyopaque, index: u64, page: *anyopaque) c_int;
extern fn virtax_inode_new() ?*anyopaque;
extern fn virtax_inode_free(inode: *anyopaque) void;
extern fn virtax_zap(inode: *anyopaque, first: u64, count: u64) void;
extern fn virtax_copy_to_user(to: u64, from: *const anyopaque, size: usize) c_int;

const Layer = struct {
    name: abi.Name,
    is: abi.Is,
    store: *anyopaque,
    file: ?*anyopaque,
    pages: u64,
    next: ?*Layer,
};

const Region = struct {
    name: abi.Name,
    pages: u64,
    depth: u32,
    chain: [abi.most_layers]*Layer,
    written: [*]u64,
    memory: ?*Memory,
    at: u64,
    next: ?*Region,
    sibling: ?*Region,
};

const Memory = struct {
    name: abi.Name,
    inode: *anyopaque,
    pages: u64,
    regions: ?*Region,
    next: ?*Memory,
};

var layers: ?*Layer = null;
var regions: ?*Region = null;
var memories: ?*Memory = null;
var made: u64 = 0;

fn make(comptime T: type) ?*T {
    return @ptrCast(@alignCast(virtax_alloc(@sizeOf(T)) orelse return null));
}

fn valid(name: *const abi.Name) bool {
    return name[0] != 0 and name[abi.name_size - 1] == 0;
}

fn same(a: *const abi.Name, b: *const abi.Name) bool {
    return std.mem.eql(u8, a, b);
}

fn findLayer(name: *const abi.Name) ?*Layer {
    var layer = layers;
    while (layer) |found| : (layer = found.next) {
        if (same(&found.name, name)) return found;
    }
    return null;
}

fn findRegion(name: *const abi.Name) ?*Region {
    var region = regions;
    while (region) |found| : (region = found.next) {
        if (same(&found.name, name)) return found;
    }
    return null;
}

fn findMemory(name: *const abi.Name) ?*Memory {
    var memory = memories;
    while (memory) |found| : (memory = found.next) {
        if (same(&found.name, name)) return found;
    }
    return null;
}

fn named(prefix: []const u8) abi.Name {
    var name = std.mem.zeroes(abi.Name);
    while (true) {
        made += 1;
        @memcpy(name[0..prefix.len], prefix);
        var digits: [20]u8 = undefined;
        var count: usize = 0;
        var value = made;
        while (true) {
            digits[count] = @intCast('0' + value % 10);
            count += 1;
            value /= 10;
            if (value == 0) break;
        }
        for (0..count) |index| name[prefix.len + index] = digits[count - 1 - index];
        @memset(name[prefix.len + count ..], 0);
        if (findLayer(&name) == null and findRegion(&name) == null) return name;
    }
}

fn newLayer(name: abi.Name, is: abi.Is) ?*Layer {
    const layer = make(Layer) orelse return null;
    layer.* = .{
        .name = name,
        .is = is,
        .store = virtax_store_new() orelse {
            virtax_free(layer);
            return null;
        },
        .file = null,
        .pages = 0,
        .next = layers,
    };
    layers = layer;
    return layer;
}

fn describe(region: *const Region, into: *abi.Region) void {
    into.* = std.mem.zeroes(abi.Region);
    into.name = region.name;
    into.size = region.pages * page_size;
    into.depth = region.depth;
    for (region.chain[0..region.depth], 0..) |layer, index| {
        into.chain[index] = .{ .name = layer.name, .is = layer.is, .reserved = 0 };
    }
}

fn zapRegion(region: *const Region, first: u64, count: u64) void {
    if (region.memory) |memory| virtax_zap(memory.inode, region.at / page_size + first, count);
}

fn importLayer(argument: *abi.Import) c_int {
    if (!valid(&argument.layer) or argument.from[0] == 0 or argument.from[abi.path_size - 1] != 0) return -EINVAL;
    if (findLayer(&argument.layer) != null) {
        argument.failure = .layer_exists;
        return 0;
    }
    var size: u64 = 0;
    const file = virtax_file_open(@ptrCast(&argument.from), false, &size) orelse return -ENOENT;
    const layer = newLayer(argument.layer, .provided) orelse {
        virtax_file_close(file);
        return -ENOMEM;
    };
    layer.file = file;
    layer.pages = (size + page_size - 1) / page_size;
    argument.failure = .none;
    return 0;
}

fn createRegion(argument: *abi.Create) c_int {
    if (argument.size == 0 or argument.size % page_size != 0 or argument.depth >= abi.most_layers) return -EINVAL;
    var chain: [abi.most_layers]*Layer = undefined;
    for (argument.over[0..argument.depth], 0..) |*name, index| {
        const layer = findLayer(name) orelse {
            argument.failure = .no_such_layer;
            argument.missing = name.*;
            return 0;
        };
        if (layer.is == .own) return -EINVAL;
        chain[index] = layer;
    }
    const pages = argument.size / page_size;
    const words = (pages + 63) / 64;
    const written: [*]u64 = @ptrCast(@alignCast(virtax_alloc(words * 8) orelse return -ENOMEM));
    const region = make(Region) orelse {
        virtax_free(written);
        return -ENOMEM;
    };
    const own = newLayer(named("own-"), .own) orelse {
        virtax_free(region);
        virtax_free(written);
        return -ENOMEM;
    };
    chain[argument.depth] = own;
    region.* = .{
        .name = named("region-"),
        .pages = pages,
        .depth = argument.depth + 1,
        .chain = chain,
        .written = written,
        .memory = null,
        .at = 0,
        .next = regions,
        .sibling = null,
    };
    regions = region;
    describe(region, &argument.region);
    argument.failure = .none;
    return 0;
}

fn mapRegion(argument: *abi.Map) c_int {
    if (!valid(&argument.into) or argument.at % page_size != 0) return -EINVAL;
    const region = findRegion(&argument.region) orelse {
        argument.failure = .no_such_region;
        return 0;
    };
    if (region.memory != null) return -EBUSY;
    const first = argument.at / page_size;
    const memory = findMemory(&argument.into) orelse made: {
        const memory = make(Memory) orelse return -ENOMEM;
        memory.* = .{
            .name = argument.into,
            .inode = virtax_inode_new() orelse {
                virtax_free(memory);
                return -ENOMEM;
            },
            .pages = 0,
            .regions = null,
            .next = memories,
        };
        memories = memory;
        break :made memory;
    };
    var other = memory.regions;
    while (other) |mapped| : (other = mapped.sibling) {
        const start = mapped.at / page_size;
        if (first < start + mapped.pages and start < first + region.pages) return -EINVAL;
    }
    region.memory = memory;
    region.at = argument.at;
    region.sibling = memory.regions;
    memory.regions = region;
    memory.pages = @max(memory.pages, first + region.pages);
    argument.failure = .none;
    return 0;
}

fn freezeRegion(argument: *abi.Freeze) c_int {
    const region = findRegion(&argument.region.name) orelse {
        argument.failure = .no_such_region;
        return 0;
    };
    if (region.depth >= abi.most_layers) return -ENOSPC;
    const own = newLayer(named("own-"), .own) orelse return -ENOMEM;
    region.chain[region.depth - 1].is = .shared;
    region.chain[region.depth] = own;
    region.depth += 1;
    zapRegion(region, 0, region.pages);
    describe(region, &argument.region);
    argument.failure = .none;
    return 0;
}

fn isWritten(region: *const Region, index: u64) bool {
    return region.written[index / 64] & (@as(u64, 1) << @intCast(index % 64)) != 0;
}

fn writtenPages(argument: *abi.Written) c_int {
    const region = findRegion(&argument.region) orelse {
        argument.failure = .no_such_region;
        return 0;
    };
    var count: u64 = 0;
    var index: u64 = 0;
    while (index < region.pages) {
        if (!isWritten(region, index)) {
            index += 1;
            continue;
        }
        const start = index;
        while (index < region.pages and isWritten(region, index)) index += 1;
        if (count < argument.capacity) {
            const run = abi.Pages{ .from = start * page_size, .size = (index - start) * page_size };
            if (virtax_copy_to_user(argument.runs + count * @sizeOf(abi.Pages), &run, @sizeOf(abi.Pages)) != 0) return -EINVAL;
        }
        count += 1;
    }
    argument.count = count;
    if (count > argument.capacity) return -ENOSPC;
    index = 0;
    while (index < region.pages) : (index += 1) {
        if (isWritten(region, index)) {
            region.written[index / 64] &= ~(@as(u64, 1) << @intCast(index % 64));
            zapRegion(region, index, 1);
        }
    }
    argument.failure = .none;
    return 0;
}

fn exportLayer(argument: *abi.Export) c_int {
    if (argument.to[0] == 0 or argument.to[abi.path_size - 1] != 0) return -EINVAL;
    const layer = findLayer(&argument.layer) orelse {
        argument.failure = .no_such_layer;
        return 0;
    };
    if (layer.is != .shared) {
        argument.failure = .not_shared;
        return 0;
    }
    var size: u64 = 0;
    const file = virtax_file_open(@ptrCast(&argument.to), true, &size) orelse return -ENOENT;
    defer virtax_file_close(file);
    const written = virtax_store_export(layer.store, file);
    if (written < 0) return written;
    argument.failure = .none;
    return 0;
}

fn provided(layer: *Layer, index: u64) ?*anyopaque {
    if (index >= layer.pages or virtax_store_absent(layer.store, index)) return null;
    if (virtax_store_get(layer.store, index)) |page| return page;
    const page = virtax_page_new() orelse return null;
    const read = virtax_file_page(layer.file.?, index, page);
    if (read <= 0) {
        virtax_page_put(page);
        if (read == 0) _ = virtax_store_mark_absent(layer.store, index);
        return null;
    }
    if (virtax_store_put(layer.store, index, page) != 0) {
        virtax_page_put(page);
        return null;
    }
    return page;
}

fn below(region: *const Region, index: u64, depth: u32) ?*anyopaque {
    var level = depth;
    while (level > 0) {
        level -= 1;
        const layer = region.chain[level];
        const page = switch (layer.is) {
            .provided => provided(layer, index),
            .shared, .own => virtax_store_get(layer.store, index),
        };
        if (page) |found| return found;
    }
    return null;
}

fn locate(memory: *const Memory, offset: u64, index: *u64) ?*Region {
    var region = memory.regions;
    while (region) |mapped| : (region = mapped.sibling) {
        const first = mapped.at / page_size;
        if (offset >= first and offset < first + mapped.pages) {
            index.* = offset - first;
            return mapped;
        }
    }
    return null;
}

fn owned(region: *Region, index: u64, from: ?*anyopaque) ?*anyopaque {
    const own = region.chain[region.depth - 1];
    region.written[index / 64] |= @as(u64, 1) << @intCast(index % 64);
    if (virtax_store_get(own.store, index)) |page| return page;
    const page = virtax_page_new() orelse return null;
    const source = from orelse below(region, index, region.depth - 1);
    if (source) |original| virtax_page_copy(page, original);
    if (virtax_store_put(own.store, index, page) != 0) {
        virtax_page_put(page);
        return null;
    }
    return page;
}

export fn virtax_page_for(memory: *Memory, offset: u64, write: bool) callconv(.c) ?*anyopaque {
    virtax_lock();
    defer virtax_unlock();
    var index: u64 = 0;
    const region = locate(memory, offset, &index) orelse return null;
    const page = if (write) owned(region, index, null) else below(region, index, region.depth) orelse virtax_zero_page();
    if (page) |found| virtax_page_get(found);
    return page;
}

export fn virtax_page_write(memory: *Memory, offset: u64, current: *anyopaque) callconv(.c) c_int {
    virtax_lock();
    defer virtax_unlock();
    var index: u64 = 0;
    const region = locate(memory, offset, &index) orelse return -EINVAL;
    const own = region.chain[region.depth - 1];
    if (virtax_store_get(own.store, index)) |page| {
        if (page == current) {
            region.written[index / 64] |= @as(u64, 1) << @intCast(index % 64);
            return 0;
        }
    }
    const source = if (current == virtax_zero_page()) null else current;
    _ = owned(region, index, source) orelse return -ENOMEM;
    return 1;
}

export fn virtax_memory_take(name: *const abi.Name, size: *u64, inode: **anyopaque) callconv(.c) ?*Memory {
    virtax_lock();
    defer virtax_unlock();
    if (!valid(name)) return null;
    const memory = findMemory(name) orelse return null;
    size.* = memory.pages * page_size;
    inode.* = memory.inode;
    return memory;
}

export fn virtax_host_ready() callconv(.c) c_int {
    return 1;
}

export fn virtax_control_ioctl(command: u32, argument: [*]u8) callconv(.c) c_int {
    virtax_lock();
    defer virtax_unlock();
    return switch (command) {
        abi.control.import => importLayer(@ptrCast(@alignCast(argument))),
        abi.control.create => createRegion(@ptrCast(@alignCast(argument))),
        abi.control.@"export" => exportLayer(@ptrCast(@alignCast(argument))),
        abi.control.map => mapRegion(@ptrCast(@alignCast(argument))),
        abi.control.freeze => freezeRegion(@ptrCast(@alignCast(argument))),
        abi.control.written => writtenPages(@ptrCast(@alignCast(argument))),
        else => -ENOTTY,
    };
}

export fn virtax_host_forget() callconv(.c) void {
    virtax_lock();
    defer virtax_unlock();
    while (memories) |memory| {
        memories = memory.next;
        virtax_inode_free(memory.inode);
        virtax_free(memory);
    }
    while (regions) |region| {
        regions = region.next;
        virtax_free(region.written);
        virtax_free(region);
    }
    while (layers) |layer| {
        layers = layer.next;
        virtax_store_free(layer.store);
        if (layer.file) |file| virtax_file_close(file);
        virtax_free(layer);
    }
}
