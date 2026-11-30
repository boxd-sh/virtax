const abi = @import("abi.zig");
const kernel = @import("kernel.zig");
const Layer = @import("Layer.zig");

const E = kernel.E;

pub const Writer = struct {
    to: u64,
    capacity: u64,
    count: u64 = 0,
    start: u64 = 0,
    end: u64 = 0,

    pub fn add(writer: *Writer, first: u64, count: u64) c_int {
        if (writer.end != writer.start and first == writer.end) {
            writer.end += count;
            return 0;
        }
        const flushed = writer.flush();
        writer.start = first;
        writer.end = first + count;
        return flushed;
    }

    fn flush(writer: *Writer) c_int {
        if (writer.end == writer.start) return 0;
        defer writer.count += 1;
        if (writer.count >= writer.capacity) return 0;
        const pages = abi.Pages{ .from = writer.start * kernel.page_size, .size = (writer.end - writer.start) * kernel.page_size };
        return kernel.heap.copyToUser(writer.to + writer.count * @sizeOf(abi.Pages), &pages, @sizeOf(abi.Pages));
    }

    pub fn finish(writer: *Writer) c_int {
        const flushed = writer.flush();
        writer.start = 0;
        writer.end = 0;
        if (flushed != 0) return flushed;
        return if (writer.count > writer.capacity) -E.NOSPC else 0;
    }
};

pub fn ofLayer(layer: *Layer, to: u64, capacity: u64, count: *u64) c_int {
    var writer = Writer{ .to = to, .capacity = capacity };
    var failed = switch (layer.origin) {
        .file => inFile(&writer, layer),
        .received, .kept => inStore(&writer, layer),
    };
    if (failed == 0) failed = writer.finish();
    count.* = writer.count;
    return failed;
}

fn inFile(writer: *Writer, layer: *Layer) c_int {
    var failed: c_int = 0;
    var from: u64 = 0;
    var data: u64 = 0;
    var hole: u64 = 0;
    while (failed == 0 and from < layer.pages and kernel.file.data(layer.file.?, from, &data, &hole)) {
        if (data >= layer.pages) break;
        const end = @min(hole, layer.pages);
        failed = writer.add(data, end - data);
        from = end;
    }
    return failed;
}

fn inStore(writer: *Writer, layer: *Layer) c_int {
    var failed: c_int = 0;
    var index: u64 = 0;
    while (failed == 0 and kernel.store.next(layer.store, &index)) {
        failed = writer.add(index, 1);
        index += 1;
    }
    return failed;
}
