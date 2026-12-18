const magic = "virtaxcb".*;
const version: u32 = 1;
const random_length = 64;

const Page = extern struct {
    magic: [8]u8,
    version: u32,
    why: u32,
    sequence: u64,
    time: u64,
    random: [random_length]u8,
    knows: u32,
    reserved: u32,
    resumes: u64,
    resumed: u64,
    processors: [4]u64,
};

const knows_resumes: u32 = 1;

const Taken = extern struct {
    sequence: u64,
    time: u64,
    why: u32,
    random: [random_length]u8,
    resumes: u64,
    resumed: u64,
};

const Why = enum(u32) {
    booted = 0,
    carried = 1,
    _,
};

export fn virtax_guest_ready(page: *const volatile Page) callconv(.c) c_int {
    for (magic, 0..) |byte, at| {
        if (page.magic[at] != byte) return 0;
    }
    return @intFromBool(page.version == version);
}

export fn virtax_guest_sequence(page: *const volatile Page) callconv(.c) u64 {
    return page.sequence;
}

export fn virtax_guest_resumes(page: *const volatile Page) callconv(.c) u64 {
    return page.resumes;
}

export fn virtax_guest_know_resumes(page: *volatile Page) callconv(.c) void {
    page.knows |= knows_resumes;
}

export fn virtax_guest_take(page: *volatile Page, taken: *Taken) callconv(.c) void {
    taken.sequence = page.sequence;
    taken.time = page.time;
    taken.why = page.why;
    taken.resumes = page.resumes;
    taken.resumed = page.resumed;
    for (&taken.random, 0..) |*byte, at| {
        byte.* = page.random[at];
        page.random[at] = 0;
    }
}

export fn virtax_guest_why(why: u32) callconv(.c) [*:0]const u8 {
    return switch (@as(Why, @fromBackingInt(@intCast(why)))) {
        .booted => "booted",
        .carried => "carried",
        _ => "unknown",
    };
}

export fn virtax_guest_forget(taken: *volatile Taken) callconv(.c) void {
    for (&taken.random) |*byte| byte.* = 0;
}

// The processors the machine is to run, one bit each (the device tree's cpu n
// is bit n), as the vmm keeps them at this offset of the page (its
// comeback.rs): read on arm64 alone, where no ACPI tells the guest of them.
fn virtax_guest_processors(page: *const volatile Page, set: *[4]u64) callconv(.c) void {
    for (set, 0..) |*word, at| word.* = page.processors[at];
}

comptime {
    if (@offsetOf(Page, "processors") != 120) @compileError("the vmm keeps the processors at offset 120 of the page");
    if (@import("builtin").cpu.arch == .aarch64) @export(&virtax_guest_processors, .{ .name = "virtax_guest_processors" });
}
