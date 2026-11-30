const std = @import("std");
const abi = @import("abi.zig");
const Layer = @import("Layer.zig");
const Region = @import("Region.zig");

pub fn isValid(name: *const abi.Name) bool {
    return name[0] != 0 and name[abi.name_size - 1] == 0;
}

pub fn isValidPath(path: *const abi.Path) bool {
    return path[0] != 0 and path[abi.path_size - 1] == 0;
}

pub fn same(a: *const abi.Name, b: *const abi.Name) bool {
    return std.mem.eql(u8, a, b);
}

var made: u64 = 0;

pub fn fresh(prefix: []const u8) abi.Name {
    var name = std.mem.zeroes(abi.Name);
    while (true) {
        made += 1;
        @memcpy(name[0..prefix.len], prefix);
        const digits = decimal(made, name[prefix.len..]);
        @memset(name[prefix.len + digits ..], 0);
        if (Layer.find(&name) == null and Region.find(&name) == null) return name;
    }
}

fn decimal(value: u64, into: []u8) usize {
    var digits: [20]u8 = undefined;
    var count: usize = 0;
    var left = value;
    while (true) {
        digits[count] = @intCast('0' + left % 10);
        count += 1;
        left /= 10;
        if (left == 0) break;
    }
    for (0..count) |index| into[index] = digits[count - 1 - index];
    return count;
}
