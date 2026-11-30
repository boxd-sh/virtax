pub const page_size = 4096;

pub const E = struct {
    pub const PERM = 1;
    pub const NOENT = 2;
    pub const IO = 5;
    pub const NOMEM = 12;
    pub const FAULT = 14;
    pub const BUSY = 16;
    pub const INVAL = 22;
    pub const NOTTY = 25;
    pub const NOSPC = 28;
};

pub const Page = opaque {};
pub const Store = opaque {};
pub const File = opaque {};
pub const Inode = opaque {};
pub const Buckets = opaque {};
pub const VmFault = opaque {};

pub const parallel = struct {
    pub const Part = *const fn (*anyopaque, u32, u32) callconv(.c) void;
    extern fn virtax_parallel(work: Part, context: *anyopaque, parts: u32) void;
    pub const run = virtax_parallel;
};

pub const heap = struct {
    extern fn virtax_alloc(size: usize) ?*anyopaque;
    extern fn virtax_free(pointer: ?*anyopaque) void;
    extern fn virtax_copy_to_user(to: u64, from: *const anyopaque, size: usize) c_int;
    pub const free = virtax_free;
    pub const copyToUser = virtax_copy_to_user;

    pub fn make(comptime T: type) ?*T {
        return @ptrCast(@alignCast(virtax_alloc(@sizeOf(T)) orelse return null));
    }

    pub fn words(count: u64) ?[*]u64 {
        return @ptrCast(@alignCast(virtax_alloc(count * 8) orelse return null));
    }
};

pub const lock = struct {
    extern fn virtax_lock() void;
    extern fn virtax_unlock() void;
    extern fn virtax_buckets_new(count: u32) ?*Buckets;
    extern fn virtax_buckets_free(table: *Buckets) void;
    extern fn virtax_bucket_lock(table: *Buckets, bucket: u32) void;
    extern fn virtax_bucket_unlock(table: *Buckets, bucket: u32) void;
    pub const hold = virtax_lock;
    pub const release = virtax_unlock;
    pub const newBuckets = virtax_buckets_new;
    pub const freeBuckets = virtax_buckets_free;
    pub const holdBucket = virtax_bucket_lock;
    pub const releaseBucket = virtax_bucket_unlock;
};

pub const store = struct {
    extern fn virtax_store_new() ?*Store;
    extern fn virtax_store_free(of: *Store) void;
    extern fn virtax_store_get(of: *Store, index: u64) ?*Page;
    extern fn virtax_store_absent(of: *Store, index: u64) bool;
    extern fn virtax_store_offer(of: *Store, index: u64, offered: *Page, failed: *c_int) ?*Page;
    extern fn virtax_store_mark_absent(of: *Store, index: u64) void;
    extern fn virtax_store_next(of: *Store, index: *u64) bool;
    extern fn virtax_store_export(of: *Store, to: *File) c_int;
    pub const new = virtax_store_new;
    pub const free = virtax_store_free;
    pub const get = virtax_store_get;
    pub const isAbsent = virtax_store_absent;
    pub const offer = virtax_store_offer;
    pub const markAbsent = virtax_store_mark_absent;
    pub const next = virtax_store_next;
    pub const writeTo = virtax_store_export;
};

pub const page = struct {
    extern fn virtax_page_new() ?*Page;
    extern fn virtax_page_copy(to: *Page, from: *Page) void;
    extern fn virtax_page_put(put: *Page) void;
    extern fn virtax_page_mapped(which: *Page) bool;
    extern fn virtax_zero_page() *Page;
    extern fn virtax_insert(fault: *VmFault, inserted: *Page, write: bool) u32;
    pub const new = virtax_page_new;
    pub const copy = virtax_page_copy;
    pub const put = virtax_page_put;
    pub const isMapped = virtax_page_mapped;
    pub const zero = virtax_zero_page;
    pub const insert = virtax_insert;
};

pub const file = struct {
    extern fn virtax_file_open(path: [*:0]const u8, write: bool, size: *u64) ?*File;
    extern fn virtax_file_close(which: *File) void;
    extern fn virtax_file_page(from: *File, index: u64, into: *Page) c_int;
    extern fn virtax_file_data(of: *File, from: u64, data: *u64, hole: *u64) bool;
    pub const open = virtax_file_open;
    pub const close = virtax_file_close;
    pub const readPage = virtax_file_page;
    pub const data = virtax_file_data;
};

pub const inode = struct {
    extern fn virtax_inode_new() ?*Inode;
    extern fn virtax_inode_free(which: *Inode) void;
    extern fn virtax_zap(of: *Inode, first: u64, count: u64) void;
    pub const new = virtax_inode_new;
    pub const free = virtax_inode_free;
    pub const zap = virtax_zap;
};
