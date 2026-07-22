import test from "node:test";
import assert from "node:assert/strict";
import { createShim, HostError, ExitTrap, KNOWN_PRIMITIVES } from "../src/index.mjs";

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

test("KNOWN_PRIMITIVES has 26 entries and matches host-primitives.wit ABI", () => {
    assert.equal(KNOWN_PRIMITIVES.length, 26);
    assert.ok(KNOWN_PRIMITIVES.includes("clock_monotonic_now_ns"));
    assert.ok(KNOWN_PRIMITIVES.includes("fs_stat"));
});

test("args_count defaults to 0", () => {
    const { p } = newHarness();
    assert.equal(p.args_count(), 0);
});

test("args round-trip: count + len + read", () => {
    const { p, u8 } = newHarness({ process: { args: ["hello", "world"] } });
    assert.equal(p.args_count(), 2);
    assert.equal(p.args_get_len(0), 5);
    assert.equal(p.args_get_len(1), 5);
    const n = p.args_get_read(0, 100, 5);
    assert.equal(n, 5);
    assert.equal(new TextDecoder().decode(u8.subarray(100, 105)), "hello");
});

test("args_get_read truncates when outCap is smaller", () => {
    const { p, u8 } = newHarness({ process: { args: ["abcdef"] } });
    const n = p.args_get_read(0, 200, 3);
    assert.equal(n, 3);
    assert.equal(new TextDecoder().decode(u8.subarray(200, 203)), "abc");
});

test("env_count and env_name/value round-trip", () => {
    const { p, u8 } = newHarness({ process: { env: { PATH: "/usr/bin", USER: "alice" } } });
    assert.equal(p.env_count(), 2);
    assert.equal(p.env_name_len(0), 4);
    p.env_name_read(0, 300, 4);
    assert.equal(new TextDecoder().decode(u8.subarray(300, 304)), "PATH");
    p.env_value_read(0, 310, 8);
    assert.equal(new TextDecoder().decode(u8.subarray(310, 318)), "/usr/bin");
});

test("env_lookup returns -1 for missing key, length for present", () => {
    const { p, u8 } = newHarness({ process: { env: { FOO: "bar" } } });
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

test("stream_stdout_write echoes back bytes-accepted", () => {
    const written = [];
    const { p, u8 } = newHarness({
        console: {
            writeStdout: (bytes) => { written.push(bytes.length); return bytes.length; },
            writeStderr: () => 0,
        },
    });
    u8.set(new TextEncoder().encode("hi\n"), 900);
    const n = p.stream_stdout_write(900, 3);
    assert.equal(n, 3);
    assert.deepEqual(written, [3]);
});

test("stream_stdout_write returns IO error when impl throws", () => {
    const { p, u8 } = newHarness({
        console: {
            writeStdout: () => { throw new Error("io"); },
            writeStderr: () => 0,
        },
    });
    u8.set(new TextEncoder().encode("x"), 1000);
    const n = p.stream_stdout_write(1000, 1);
    assert.equal(n, HostError.IO);
});

test("fs_preopen_count defaults to 0", () => {
    const { p } = newHarness();
    assert.equal(p.fs_preopen_count(), 0);
});

test("fs_open on default fs returns NOT_FOUND", () => {
    const { p, u8 } = newHarness();
    u8.set(new TextEncoder().encode("f.txt"), 1100);
    const rc = p.fs_open(0, 1100, 5, 0b0001);
    assert.equal(rc, HostError.NOT_FOUND);
});

test("fs open/read/close roundtrip with a fake fs", () => {
    const files = {};
    let nextHandle = 1;
    const fs = {
        open: (_dir, path, _flags) => ({ handle: nextHandle++ }),
        read: (h, cap) => ({ bytes: new TextEncoder().encode("data") }),
        write: () => ({ err: HostError.INVALID_ARGUMENT }),
        close: () => ({}),
        stat: () => ({ kind: 0, sizeBytes: 4, mtimeNs: 1234n }),
    };
    const { p, u8, dv } = newHarness({ fs, preopens: ["/"] });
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
