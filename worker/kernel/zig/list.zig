const abi = @import("abi.zig");
const names = @import("names.zig");

pub fn find(comptime T: type, first: ?*T, wanted: *const abi.Name) ?*T {
    var item = first;
    while (item) |found| : (item = found.next) {
        if (names.same(&found.name, wanted)) return found;
    }
    return null;
}

pub fn unlink(comptime T: type, comptime next: []const u8, head: *?*T, item: *T) void {
    var link = head;
    while (link.*) |found| : (link = &@field(found, next)) {
        if (found == item) {
            link.* = @field(found, next);
            return;
        }
    }
}
