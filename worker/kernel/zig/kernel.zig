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
    pub const INTR = 4;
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
    extern fn virtax_store_take(of: *Store, index: u64) ?*Page;
    extern fn virtax_store_next(of: *Store, index: *u64) bool;
    extern fn virtax_store_export(of: *Store, to: *File) c_int;
    extern fn virtax_store_slot(of: *Store, index: u64) u64;
    extern fn virtax_store_put_away(of: *Store, index: u64, page: *Page, slot: u64) bool;
    extern fn virtax_store_bring(of: *Store, index: u64, slot: u64, page: *Page, brought: *bool) ?*Page;
    extern fn virtax_store_drop(of: *Store, index: u64, page: *Page) bool;
    extern fn virtax_store_next_page(of: *Store, index: *u64) bool;
    extern fn virtax_store_read(of: *Store, index: u64, bounce: *Page) ?*Page;
    pub const new = virtax_store_new;
    pub const free = virtax_store_free;
    pub const get = virtax_store_get;
    pub const isAbsent = virtax_store_absent;
    pub const offer = virtax_store_offer;
    pub const markAbsent = virtax_store_mark_absent;
    pub const take = virtax_store_take;
    pub const next = virtax_store_next;
    pub const writeTo = virtax_store_export;
    pub const slot = virtax_store_slot;
    pub const putAway = virtax_store_put_away;
    pub const bring = virtax_store_bring;
    pub const drop = virtax_store_drop;
    pub const nextPage = virtax_store_next_page;
    pub const read = virtax_store_read;
};

pub const page = struct {
    extern fn virtax_page_new() ?*Page;
    extern fn virtax_page_copy(to: *Page, from: *Page) void;
    extern fn virtax_page_put(put: *Page) void;
    extern fn virtax_page_get(held: *Page) void;
    extern fn virtax_page_mapped(which: *Page) bool;
    extern fn virtax_zero_page() *Page;
    extern fn virtax_insert(fault: *VmFault, inserted: *Page, write: bool) u32;
    extern fn virtax_insert_near(fault: *VmFault, offset: i64, inserted: *Page) bool;
    pub const new = virtax_page_new;
    pub const copy = virtax_page_copy;
    pub const put = virtax_page_put;
    pub const get = virtax_page_get;
    pub const isMapped = virtax_page_mapped;
    pub const zero = virtax_zero_page;
    pub const insert = virtax_insert;
    pub const insertNear = virtax_insert_near;
};

pub const file = struct {
    extern fn virtax_file_open(path: [*:0]const u8, write: bool, size: *u64) ?*File;
    extern fn virtax_file_close(which: *File) void;
    extern fn virtax_file_page(from: *File, index: u64, into: *Page) c_int;
    extern fn virtax_file_data(of: *File, from: u64, data: *u64, hole: *u64) bool;
    extern fn virtax_file_open_away(path: [*:0]const u8, size: *u64) ?*File;
    extern fn virtax_file_write_at(to: *File, index: u64, page: *Page) c_int;
    extern fn virtax_file_read_at(from: *File, index: u64, page: *Page) c_int;
    extern fn virtax_file_read_run(from: *File, first: u64, pages: [*]*Page, count: u32) c_int;
    extern fn virtax_file_write_run(to: *File, first: u64, pages: [*]*Page, count: u32) c_int;
    extern fn virtax_file_start(of: *File, first: u64, last: u64) c_int;
    extern fn virtax_file_finish(of: *File, first: u64, last: u64) c_int;
    extern fn virtax_file_open_direct(path: [*:0]const u8) ?*File;
    extern fn virtax_file_tidy(of: *File, listed: u64) void;
    extern fn virtax_file_cached(of: *File) u64;
    pub const open = virtax_file_open;
    pub const close = virtax_file_close;
    pub const readPage = virtax_file_page;
    pub const data = virtax_file_data;
    pub const openAway = virtax_file_open_away;
    pub const writeAt = virtax_file_write_at;
    pub const readAt = virtax_file_read_at;
    pub const readRun = virtax_file_read_run;
    pub const writeRun = virtax_file_write_run;
    pub const run_pages = 64;
    pub const start = virtax_file_start;
    pub const finish = virtax_file_finish;
    pub const openDirect = virtax_file_open_direct;
    pub const tidy = virtax_file_tidy;
    pub const cached = virtax_file_cached;
};

pub const inode = struct {
    extern fn virtax_inode_new() ?*Inode;
    extern fn virtax_inode_free(which: *Inode) void;
    extern fn virtax_zap(of: *Inode, first: u64, count: u64) void;
    pub const new = virtax_inode_new;
    pub const free = virtax_inode_free;
    pub const zap = virtax_zap;
};

pub const away = struct {
    extern fn virtax_held_pages() u64;
    extern fn virtax_away_kick() void;
    extern fn virtax_away_flush_soon() void;
    extern fn virtax_away_freed() void;
    extern fn virtax_away_seen() u64;
    extern fn virtax_away_wait(seen: u64) c_int;
    extern fn virtax_away_now() u64;
    extern fn virtax_away_pause() void;
    extern fn virtax_away_dying() bool;
    pub const held = virtax_held_pages;
    pub const kick = virtax_away_kick;
    pub const flush = virtax_away_flush_soon;
    pub const freed = virtax_away_freed;
    pub const seen = virtax_away_seen;
    pub const wait = virtax_away_wait;
    pub const now = virtax_away_now;
    pub const pause = virtax_away_pause;
    pub const dying = virtax_away_dying;
};
