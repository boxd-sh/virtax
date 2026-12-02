const kernel = @import("kernel.zig");
const Chain = @import("Chain.zig");
const Region = @import("Region.zig");

const E = kernel.E;
const page_size = kernel.page_size;

/// Puts the pages from `first` on, `count` of them, into the region's own
/// layer in place of whatever it had there: each one copied from `buffer`,
/// or, when `buffer` is 0, the zero page, so that the run reads as zeros
/// from then on whatever the layers below hold. Each page is marked written.
/// Each 64 pages are laid under their bucket's lock, so several writers may
/// lay disjoint runs at once.
pub fn pages(region: *Region, first: u64, count: u64, buffer: u64, written: *u64) c_int {
    if (first > region.pages or count > region.pages - first) return -E.INVAL;
    var index = first;
    const end = first + count;
    var failed: c_int = 0;
    while (index < end and failed == 0) {
        const group_end = @min(end, (index | 63) + 1);
        const bucket = Region.bucketOf(index);
        kernel.lock.holdBucket(region.table, bucket);
        const own = @atomicLoad(*Chain, &region.chain, .acquire).top();
        while (index < group_end) : (index += 1) {
            failed = lay(own.store, index, if (buffer == 0) 0 else buffer + (index - first) * page_size);
            if (failed != 0) break;
            region.markWritten(index);
        }
        kernel.lock.releaseBucket(region.table, bucket);
        kernel.page.resched();
    }
    written.* = (index - first) * page_size;
    return failed;
}

fn lay(store: *kernel.Store, index: u64, from: u64) c_int {
    if (from == 0) return kernel.store.set(store, index, kernel.page.zero());
    const page = kernel.page.new() orelse return -E.NOMEM;
    const copied = kernel.page.fromUser(page, from);
    const set = if (copied == 0) kernel.store.set(store, index, page) else copied;
    if (set != 0) kernel.page.put(page);
    return set;
}
