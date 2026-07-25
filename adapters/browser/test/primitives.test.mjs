import test from "node:test";
import assert from "node:assert/strict";
import {
    createShim,
    HostError,
    FsError,
    IoError,
    ExitTrap,
    KNOWN_PRIMITIVES,
} from "../src/index.mjs";

function argsFromArray(list) {
    return { count: () => list.length, get: (i) => list[i] };
}

function envFromObject(obj) {
    const entries = Object.entries(obj);
    return {
        count: () => entries.length,
        getAt: (i) => entries[i],
        lookup: (name) => (Object.prototype.hasOwnProperty.call(obj, name) ? obj[name] : undefined),
    };
}

function preopensFromArray(list) {
    return { count: () => list.length, name: (i) => list[i] };
}

function newHarness(userImpls = {}) {
    const shim = createShim(userImpls);
    const memory = new WebAssembly.Memory({ initial: 1 });
    shim._setMemory(memory);
    return {
        shim,
        memory,
        u8: new Uint8Array(memory.buffer),
        dv: new DataView(memory.buffer),
        p: shim.primitives,
    };
}

test("KNOWN_PRIMITIVES has 33 entries and matches host-primitives.wit ABI", () => {
    assert.equal(KNOWN_PRIMITIVES.length, 33);
    assert.ok(KNOWN_PRIMITIVES.includes("clock_monotonic_now_ns"));
    assert.ok(KNOWN_PRIMITIVES.includes("fs_stat"));
    assert.ok(KNOWN_PRIMITIVES.includes("fs_sync"));
    assert.ok(KNOWN_PRIMITIVES.includes("fs_rename_at"));
});

test("args_count defaults to 0", () => {
    const { p } = newHarness();
    assert.equal(p.args_count(), 0);
});

test("args round-trip: count + len + read", () => {
    const { p, u8 } = newHarness({
        process: { args: argsFromArray(["hello", "world"]), env: envFromObject({}), exit: { exit() {} } },
    });
    assert.equal(p.args_count(), 2);
    assert.equal(p.args_get_len(0), 5);
    assert.equal(p.args_get_len(1), 5);
    const n = p.args_get_read(0, 100, 5);
    assert.equal(n, 5);
    assert.equal(new TextDecoder().decode(u8.subarray(100, 105)), "hello");
});

test("args_get_read truncates when outCap is smaller", () => {
    const { p, u8 } = newHarness({
        process: { args: argsFromArray(["abcdef"]), env: envFromObject({}), exit: { exit() {} } },
    });
    const n = p.args_get_read(0, 200, 3);
    assert.equal(n, 3);
    assert.equal(new TextDecoder().decode(u8.subarray(200, 203)), "abc");
});

test("env_count and env_name/value round-trip", () => {
    const { p, u8 } = newHarness({
        process: {
            args: argsFromArray([]),
            env: envFromObject({ PATH: "/usr/bin", USER: "alice" }),
            exit: { exit() {} },
        },
    });
    assert.equal(p.env_count(), 2);
    assert.equal(p.env_name_len(0), 4);
    p.env_name_read(0, 300, 4);
    assert.equal(new TextDecoder().decode(u8.subarray(300, 304)), "PATH");
    p.env_value_read(0, 310, 8);
    assert.equal(new TextDecoder().decode(u8.subarray(310, 318)), "/usr/bin");
});

test("env_lookup returns -1 for missing key, length for present", () => {
    const { p, u8 } = newHarness({
        process: {
            args: argsFromArray([]),
            env: envFromObject({ FOO: "bar" }),
            exit: { exit() {} },
        },
    });
    u8.set(new TextEncoder().encode("nope"), 400);
    assert.equal(p.env_lookup_len(400, 4), -1);
    u8.set(new TextEncoder().encode("FOO"), 410);
    assert.equal(p.env_lookup_len(410, 3), 3);
    const n = p.env_lookup_read(410, 3, 500, 10);
    assert.equal(n, 3);
    assert.equal(new TextDecoder().decode(u8.subarray(500, 503)), "bar");
});

test("proc_exit throws ExitTrap carrying the status code", () => {
    const { p } = newHarness();
    assert.throws(() => p.proc_exit(42), (e) => e instanceof ExitTrap && e.status === 42);
});

test("proc_exit calls impls.process.exit.exit before throwing", () => {
    let observed = null;
    const { p } = newHarness({
        process: {
            args: argsFromArray([]),
            env: envFromObject({}),
            exit: { exit(s) { observed = s; } },
        },
    });
    assert.throws(() => p.proc_exit(7));
    assert.equal(observed, 7);
});

test("clock_monotonic_now_ns advances on repeated calls", () => {
    const { p } = newHarness();
    const first = p.clock_monotonic_now_ns();
    for (let i = 0; i < 10_000; i++) {}
    const second = p.clock_monotonic_now_ns();
    assert.equal(typeof first, "bigint");
    assert.ok(second >= first);
});

test("clock_wall_now_ns returns positive nanoseconds", () => {
    const { p } = newHarness();
    const now = p.clock_wall_now_ns();
    assert.equal(typeof now, "bigint");
    assert.ok(now > 0n);
});

test("clock_wall_now_ns composes seconds + nanoseconds from wall.now()", () => {
    const { p } = newHarness({
        time: {
            monotonic: { now: () => 0n, resolution: () => 1n },
            wall: { now: () => ({ seconds: 1_700_000_000n, nanoseconds: 500_000 }) },
        },
    });
    assert.equal(p.clock_wall_now_ns(), 1_700_000_000_000_500_000n);
});

test("clock_monotonic_resolution_ns returns positive u64", () => {
    const { p } = newHarness();
    const r = p.clock_monotonic_resolution_ns();
    assert.equal(typeof r, "bigint");
    assert.ok(r > 0n);
});

test("random_get_bytes(0) writes nothing", () => {
    const { p, u8 } = newHarness();
    u8.fill(0xff, 600, 610);
    p.random_get_bytes(600, 0);
    for (let i = 600; i < 610; i++) assert.equal(u8[i], 0xff);
});

test("random_get_bytes(n) fills n bytes and does not touch beyond", () => {
    const { p, u8 } = newHarness();
    u8.fill(0xaa, 700, 720);
    p.random_get_bytes(700, 16);
    let changed = 0;
    for (let i = 700; i < 716; i++) if (u8[i] !== 0xaa) changed++;
    assert.ok(changed > 0);
    for (let i = 716; i < 720; i++) assert.equal(u8[i], 0xaa);
});

test("stream_stdin_read returns 0 by default (EOF)", () => {
    const { p } = newHarness();
    const n = p.stream_stdin_read(800, 32);
    assert.equal(n, 0);
});

test("stream_stdin_read returns bytes from a real reader", () => {
    const { p, u8 } = newHarness({
        stdio: {
            stdin: { read: (n) => new TextEncoder().encode("abcde".slice(0, n)) },
            stdout: { write: (b) => b.length },
            stderr: { write: (b) => b.length },
        },
    });
    const n = p.stream_stdin_read(2000, 3);
    assert.equal(n, 3);
    assert.equal(new TextDecoder().decode(u8.subarray(2000, 2003)), "abc");
});

test("stream_stdin_read maps IoError to HostError.IO", () => {
    const { p } = newHarness({
        stdio: {
            stdin: { read: () => { throw new IoError("closed"); } },
            stdout: { write: (b) => b.length },
            stderr: { write: (b) => b.length },
        },
    });
    assert.equal(p.stream_stdin_read(2100, 8), HostError.IO);
});

test("stream_stdout_write echoes back bytes-accepted", () => {
    const written = [];
    const { p, u8 } = newHarness({
        stdio: {
            stdin: { read: () => new Uint8Array(0) },
            stdout: { write: (bytes) => { written.push(bytes.length); return bytes.length; } },
            stderr: { write: () => 0 },
        },
    });
    u8.set(new TextEncoder().encode("hi\n"), 900);
    const n = p.stream_stdout_write(900, 3);
    assert.equal(n, 3);
    assert.deepEqual(written, [3]);
});

test("stream_stdout_write returns IO error when impl throws", () => {
    const { p, u8 } = newHarness({
        stdio: {
            stdin: { read: () => new Uint8Array(0) },
            stdout: { write: () => { throw new Error("io"); } },
            stderr: { write: () => 0 },
        },
    });
    u8.set(new TextEncoder().encode("x"), 1000);
    const n = p.stream_stdout_write(1000, 1);
    assert.equal(n, HostError.IO);
});

test("stream_stderr_write routes to stdio.stderr, not stdio.stdout", () => {
    const seen = { out: 0, err: 0 };
    const { p, u8 } = newHarness({
        stdio: {
            stdin: { read: () => new Uint8Array(0) },
            stdout: { write: (b) => { seen.out += b.length; return b.length; } },
            stderr: { write: (b) => { seen.err += b.length; return b.length; } },
        },
    });
    u8.set(new TextEncoder().encode("err!"), 1050);
    p.stream_stderr_write(1050, 4);
    assert.equal(seen.err, 4);
    assert.equal(seen.out, 0);
});

test("fs_preopen_count defaults to 0", () => {
    const { p } = newHarness();
    assert.equal(p.fs_preopen_count(), 0);
});

test("fs_open on default filesystem returns NOT_FOUND", () => {
    const { p, u8 } = newHarness();
    u8.set(new TextEncoder().encode("f.txt"), 1100);
    const rc = p.fs_open(0, 1100, 5, 0b0001);
    assert.equal(rc, HostError.NOT_FOUND);
});

test("fs_open passes open-flags decoded to browser:filesystem shape", () => {
    let seen = null;
    const { p, u8 } = newHarness({
        filesystem: {
            preopens: preopensFromArray(["/"]),
            files: {
                open: (dir, path, flags) => { seen = { dir, path, flags }; return 42; },
                read: () => new Uint8Array(0),
                write: () => 0,
                close: () => {},
                stat: () => ({ kind: "regular-file", sizeBytes: 0n, mtimeNs: 0n }),
            },
        },
    });
    u8.set(new TextEncoder().encode("a"), 1150);
    p.fs_open(0, 1150, 1, 0b1111);
    assert.deepEqual(seen, {
        dir: 0,
        path: "a",
        flags: { read: true, write: true, create: true, truncate: true },
    });
});

test("fs open/read/close roundtrip with a fake browser:filesystem impl", () => {
    let nextHandle = 100;
    const { p, u8, dv } = newHarness({
        filesystem: {
            preopens: preopensFromArray(["/"]),
            files: {
                open: (_dir, _path, _flags) => nextHandle++,
                read: (_h, _cap) => new TextEncoder().encode("data"),
                write: (_h, _b) => { throw new FsError("invalid-argument"); },
                close: (_h) => {},
                stat: (_h) => ({ kind: "regular-file", sizeBytes: 4n, mtimeNs: 1234n }),
            },
        },
    });
    u8.set(new TextEncoder().encode("f.txt"), 1200);
    const fd = p.fs_open(0, 1200, 5, 0b0001);
    assert.ok(fd >= 3);
    const n = p.fs_read(fd, 1300, 16);
    assert.equal(n, 4);
    assert.equal(new TextDecoder().decode(u8.subarray(1300, 1304)), "data");
    const rc = p.fs_stat(fd, 1400);
    assert.equal(rc, 0);
    assert.equal(dv.getUint32(1400, true), 0);
    assert.equal(dv.getBigUint64(1408, true), 4n);
    assert.equal(dv.getBigUint64(1416, true), 1234n);
    assert.equal(p.fs_close(fd), 0);
});

test("fs_read maps FsError variant tags to HostError codes", () => {
    const { p, u8 } = newHarness({
        filesystem: {
            preopens: preopensFromArray(["/"]),
            files: {
                open: () => 1,
                read: () => { throw new FsError("permission-denied"); },
                write: () => 0,
                close: () => {},
                stat: () => ({ kind: "other", sizeBytes: 0n, mtimeNs: 0n }),
            },
        },
    });
    u8.set(new TextEncoder().encode("x"), 1500);
    const fd = p.fs_open(0, 1500, 1, 0);
    assert.equal(p.fs_read(fd, 1600, 8), HostError.PERMISSION_DENIED);
});

test("linkTo throws on unknown wasip2_host import", () => {
    const fakeModule = {};
    const shim = createShim();
    const savedImports = WebAssembly.Module.imports;
    WebAssembly.Module.imports = () => [
        { module: "wasip2_host", name: "not_a_real_primitive", kind: "function" },
    ];
    try {
        assert.throws(
            () => shim.linkTo(fakeModule),
            /has no binding for it/,
        );
    } finally {
        WebAssembly.Module.imports = savedImports;
    }
});

test("linkTo ignores non-wasip2_host imports", () => {
    const shim = createShim();
    const savedImports = WebAssembly.Module.imports;
    WebAssembly.Module.imports = () => [
        { module: "some_other_module", name: "foo", kind: "function" },
    ];
    try {
        const bag = shim.linkTo({});
        assert.deepEqual(Object.keys(bag.wasip2_host), []);
    } finally {
        WebAssembly.Module.imports = savedImports;
    }
});

test("custom crypto impl override wins over default", () => {
    const bytes = new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8]);
    const shim = createShim({ crypto: {
        getRandomBytes(len) { return bytes.subarray(0, len); },
        getRandomU64() { return 0xdeadbeefdeadbeefn; },
    } });
    assert.equal(shim.impls.crypto.getRandomU64(), 0xdeadbeefdeadbeefn);
    const buf = new ArrayBuffer(16);
    const mem = new WebAssembly.Memory({ initial: 1 });
    new Uint8Array(mem.buffer).set([0]);
    shim._setMemory(mem);
    shim.primitives.random_get_bytes(0, 4);
    assert.deepEqual(Array.from(new Uint8Array(mem.buffer, 0, 4)), [1, 2, 3, 4]);
});

test("custom process.args impl surfaces through args_count/get", () => {
    const shim = createShim({ process: {
        args: {
            count() { return 2; },
            get(i) { return ["prog", "arg1"][i]; },
        },
        env: { count() { return 0; }, getAt(_) { throw new Error("oob"); }, lookup(_) { return undefined; } },
        exit: { exit(_) {} },
    } });
    assert.equal(shim.primitives.args_count(), 2);
    assert.equal(shim.primitives.args_get_len(0), 4);
    assert.equal(shim.primitives.args_get_len(1), 4);
});
