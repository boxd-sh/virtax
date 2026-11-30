const kernel = @import("kernel.zig");
const Chain = @import("Chain.zig");
const Layer = @import("Layer.zig");
const Memory = @import("Memory.zig");
const Region = @import("Region.zig");

const E = kernel.E;

fn served(region: *Region, index: u64, fault: *kernel.VmFault, write: bool, current: ?*kernel.Page) Layer.Error!u32 {
    const chain = @atomicLoad(*Chain, &region.chain, .acquire);
    if (!write) {
        const page = (try chain.below(index, chain.depth)) orelse kernel.page.zero();
        return kernel.page.insert(fault, page, false);
    }
    const own = try chain.owned(index);
    region.markWritten(index);
    const stale = if (current) |mapped|
        mapped != own.page
    else if (own.displaced) |displaced|
        kernel.page.isMapped(displaced)
    else
        false;
    if (stale) region.zap(index, 1);
    return kernel.page.insert(fault, own.page, true);
}

export fn virtax_fault(memory: *Memory, offset: u64, fault: *kernel.VmFault, write: bool, current: ?*kernel.Page) callconv(.c) c_int {
    var index: u64 = 0;
    const region = memory.locate(offset, &index) orelse return -E.FAULT;
    const bucket = Region.bucketOf(index);
    kernel.lock.holdBucket(region.table, bucket);
    defer kernel.lock.releaseBucket(region.table, bucket);
    const answer = served(region, index, fault, write, current) catch |failure| return switch (failure) {
        error.OutOfMemory => -E.NOMEM,
        error.Unreadable => -E.IO,
    };
    return @intCast(answer);
}
