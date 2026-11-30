const std = @import("std");
const abi = @import("abi.zig");

pub const panic = std.debug.no_panic;

const ENOTTY = 25;
const EOPNOTSUPP = 95;

export fn virtax_host_ready() callconv(.c) c_int {
    return 1;
}

export fn virtax_control_ioctl(command: u32, argument: [*]u8) callconv(.c) c_int {
    _ = argument;
    return switch (command) {
        abi.control.import,
        abi.control.create,
        abi.control.@"export",
        abi.control.map,
        abi.control.freeze,
        abi.control.written,
        => -EOPNOTSUPP,
        else => -ENOTTY,
    };
}

export fn virtax_memory_ioctl(command: u32, argument: [*]u8) callconv(.c) c_int {
    _ = argument;
    return switch (command) {
        abi.memory.take => -EOPNOTSUPP,
        else => -ENOTTY,
    };
}
