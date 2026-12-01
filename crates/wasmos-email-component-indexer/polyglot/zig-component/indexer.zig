// E8 polyglot Zig leg (fifth polyglot component beyond R/Py/JS/Go).
const std = @import("std");

pub fn main() !void {
    var arena = std.heap.ArenaAllocator.init(std.heap.page_allocator);
    defer arena.deinit();
    const a = arena.allocator();

    const stdin_handle = std.fs.File{ .handle = 0 };
    const stdout_handle = std.fs.File{ .handle = 1 };

    const buf = try stdin_handle.readToEndAlloc(a, 1024 * 1024);
    if (buf.len == 0) return;

    var parsed = try std.json.parseFromSlice(std.json.Value, a, buf, .{});
    defer parsed.deinit();
    const arr = parsed.value.array;

    var out_buf: [256]u8 = undefined;
    for (arr.items) |ev| {
        const obj = ev.object;
        const seq = obj.get("seq").?.integer;
        const payload = obj.get("payload").?.object;
        var id: []const u8 = "";
        var kind: []const u8 = "";
        const keys = [_][]const u8{ "MessageIngested", "FlagChanged", "Deleted", "MessageMoved", "DraftSaved", "SubmissionStateChanged" };
        const kinds = [_][]const u8{ "ingested", "flag-changed", "deleted", "moved", "draft-saved", "submission-state" };
        var found = false;
        for (keys, kinds) |k, kk| {
            if (payload.get(k)) |v| {
                id = v.object.get("id").?.string;
                kind = kk;
                found = true;
                break;
            }
        }
        if (!found) return error.UnknownPayload;
        const line = try std.fmt.bufPrint(&out_buf, "{{\"message_id\":\"{s}\",\"seq\":{d},\"kind\":\"{s}\"}}\n", .{ id, @as(u64, @intCast(seq)), kind });
        _ = try stdout_handle.write(line);
    }
}
