const kernel = @import("kernel.zig");
const Chain = @import("Chain.zig");
const Region = @import("Region.zig");
const runs = @import("runs.zig");

const E = kernel.E;
const page_size = kernel.page_size;

/// The page the region's machine sees at `index`, whichever layer holds it,
/// or null where every layer has nothing there, which reads as zeros. A page
/// a layer keeps in memory is given as it is; one put away or in a file is
/// read into `bounce`.
fn seen(chain: *const Chain, index: u64, bounce: *kernel.Page) ?*kernel.Page {
    var level = chain.depth;
    while (level > 0) {
        level -= 1;
        const layer = chain.layers[level];
        if (index >= layer.pages) continue;
        if (kernel.store.get(layer.store, index)) |page| return page;
        if (kernel.store.slot(layer.store, index) != 0) return kernel.store.read(layer.store, index, bounce);
        if (layer.origin != .file or kernel.store.isAbsent(layer.store, index)) continue;
        if (kernel.file.readPage(layer.file.?, index, bounce) > 0) return bounce;
    }
    return null;
}

/// Copies the pages from `first` on, `count` of them, as the region's
/// machine sees them, each to its place in `buffer`; the runs that are all
/// zeros are only named, in `zeros`. Each 64 pages are read under their
/// bucket's lock, as a fault holds it, so a freeze or a merge waits for them.
pub fn pages(region: *Region, first: u64, count: u64, buffer: u64, zeros: u64, capacity: u64, told: *u64) c_int {
    if (first > region.pages or count > region.pages - first) return -E.INVAL;
    const bounce = kernel.page.new() orelse return -E.NOMEM;
    defer kernel.page.put(bounce);
    var writer = runs.Writer{ .to = zeros, .capacity = capacity };
    var index = first;
    const end = first + count;
    var failed: c_int = 0;
    while (index < end and failed == 0) {
        const group_end = @min(end, (index | 63) + 1);
        const bucket = Region.bucketOf(index);
        kernel.lock.holdBucket(region.table, bucket);
        const chain = @atomicLoad(*Chain, &region.chain, .acquire);
        while (index < group_end and failed == 0) : (index += 1) {
            const page = seen(chain, index, bounce);
            failed = if (page == null or kernel.page.isZero(page.?))
                writer.add(index, 1)
            else
                kernel.page.toUser(buffer + (index - first) * page_size, page.?);
        }
        kernel.lock.releaseBucket(region.table, bucket);
        kernel.page.resched();
    }
    if (failed == 0) failed = writer.finish();
    told.* = writer.count;
    return failed;
}
