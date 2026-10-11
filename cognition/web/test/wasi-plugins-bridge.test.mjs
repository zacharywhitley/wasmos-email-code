// Bridge tests — verify the wasi-plugins → router-closure adapter
// wires wasi-plugins EnvironmentInstance's named funcs onto the
// funcIdx/argsFrame ABI cognition uses.
//
// See web/src/runtime/wasi-plugins-bridge.js for the pattern.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { decodeFrame, encodeFrame } from '../src/runtime/codec.js';
import {
    makeRouterFromPluginImpls,
    makeCliEnvironmentRouter,
    makeCliExitRouter,
    makeClocksMonotonicRouter,
    makeClocksWallRouter,
    makeIoPollRouter,
    makeCliStdinRouter,
    makeCliStdoutRouter,
    makeCliStderrRouter,
    makeCliTerminalStdinRouter,
    makeCliTerminalStdoutRouter,
    makeCliTerminalStderrRouter,
    makeFilesystemPreopensRouter,
    makeFilesystemTypesRouter,
    makeIoStreamsRouter,
    makeMarkerInterfaceRouter,
    WASI_IO_STREAMS_FUNC_NAMES_OPENCV,
    WASI_FILESYSTEM_TYPES_FUNC_NAMES_OPENCV,
    WASI_CLI_ENVIRONMENT_FUNC_NAMES,
    WASI_CLI_EXIT_FUNC_NAMES,
    WASI_CLOCKS_MONOTONIC_FUNC_NAMES,
    WASI_CLOCKS_WALL_FUNC_NAMES,
    WASI_IO_POLL_FUNC_NAMES_FULL,
    WASI_IO_POLL_FUNC_NAMES_OPENCV,
} from '../src/runtime/wasi-plugins-bridge.js';

// Fake wasi-plugins EnvironmentInstance — mirrors the shape the
// real plugin exposes: getImports() → { funcName: fn }.
function makeFakeEnvironmentPlugin(env = {}, args = [], cwd = '/') {
    return {
        getImports() {
            return {
                'get-environment': () => Object.entries(env),
                'get-arguments': () => [...args],
                'initial-cwd': () => cwd,
            };
        },
    };
}

test('bridge: cli/environment router routes get-environment through', () => {
    const plugin = makeFakeEnvironmentPlugin({
        OPENCV_IO_MAX_IMAGE_WIDTH: '65536',
        OPENCV_IO_MAX_IMAGE_HEIGHT: '65536',
    });
    const router = makeCliEnvironmentRouter(plugin);
    const emptyFrame = encodeFrame([]);
    const resultFrame = router(0, emptyFrame);
    const decoded = decodeFrame(resultFrame);
    assert.equal(decoded.length, 1);
    assert.equal(decoded[0].tag, 'list');
    const kvPairs = decoded[0].val;
    assert.equal(kvPairs.length, 2);
    // Each entry is a tuple<string,string> = { tag:'tuple', val:[{tag:'string',val},{tag:'string',val}] }
    const entries = kvPairs.map((t) => [t.val[0].val, t.val[1].val]);
    assert.deepEqual(entries, [
        ['OPENCV_IO_MAX_IMAGE_WIDTH', '65536'],
        ['OPENCV_IO_MAX_IMAGE_HEIGHT', '65536'],
    ]);
});

test('bridge: cli/environment router routes get-arguments through', () => {
    const plugin = makeFakeEnvironmentPlugin({}, ['argv0', 'flag']);
    const router = makeCliEnvironmentRouter(plugin);
    const resultFrame = router(1, encodeFrame([]));
    const decoded = decodeFrame(resultFrame);
    assert.equal(decoded[0].tag, 'list');
    const items = decoded[0].val.map((s) => s.val);
    assert.deepEqual(items, ['argv0', 'flag']);
});

test('bridge: cli/environment router routes initial-cwd through as Some', () => {
    const plugin = makeFakeEnvironmentPlugin({}, [], '/models');
    const router = makeCliEnvironmentRouter(plugin);
    const resultFrame = router(2, encodeFrame([]));
    const decoded = decodeFrame(resultFrame);
    assert.equal(decoded[0].tag, 'option');
    // val.some wraps in `{tag:'option', val:{tag:'string', val:'/models'}}`.
    assert.equal(decoded[0].val.tag, 'string');
    assert.equal(decoded[0].val.val, '/models');
});

test('bridge: cli/environment initial-cwd empty-string returns None', () => {
    const plugin = makeFakeEnvironmentPlugin({}, [], '');
    const router = makeCliEnvironmentRouter(plugin);
    const resultFrame = router(2, encodeFrame([]));
    const decoded = decodeFrame(resultFrame);
    assert.equal(decoded[0].tag, 'option');
    assert.equal(decoded[0].val, null);
});

test('bridge: unknown funcIdx raises', () => {
    const plugin = makeFakeEnvironmentPlugin();
    const router = makeCliEnvironmentRouter(plugin);
    assert.throws(() => router(99, encodeFrame([])), /no function at slot 99/);
});

test('bridge: missing impl raises with actionable message', () => {
    const plugin = { getImports: () => ({ /* empty */ }) };
    const router = makeCliEnvironmentRouter(plugin);
    assert.throws(
        () => router(0, encodeFrame([])),
        /no impl for 'get-environment'/,
    );
});

test('bridge: makeRouterFromPluginImpls surfaces missing encoder', () => {
    const router = makeRouterFromPluginImpls({
        funcNames: ['foo'],
        impls: { foo: () => 'bar' },
        encoders: { /* no foo */ },
    });
    assert.throws(
        () => router(0, encodeFrame([])),
        /no encoder for 'foo'/,
    );
});

test('bridge: slot order matches WIT declaration', () => {
    assert.deepEqual(WASI_CLI_ENVIRONMENT_FUNC_NAMES, [
        'get-environment',
        'get-arguments',
        'initial-cwd',
    ]);
});

// wasi:cli/exit
test('bridge: cli/exit throws on invocation (compute-only wasm never exits)', () => {
    const plugin = { getImports: () => ({ exit: () => { throw new Error('exit reached'); } }) };
    const router = makeCliExitRouter(plugin);
    assert.throws(() => router(0, encodeFrame([])), /exit reached/);
});

test('bridge: cli/exit slot order', () => {
    assert.deepEqual(WASI_CLI_EXIT_FUNC_NAMES, ['exit']);
});

// wasi:clocks/monotonic-clock
test('bridge: clocks/monotonic-clock now returns u64 nanos', () => {
    const plugin = { getImports: () => ({
        now: () => 12345678901234n,
        resolution: () => 1n,
    }) };
    const router = makeClocksMonotonicRouter(plugin);
    const decoded = decodeFrame(router(0, encodeFrame([])));
    assert.equal(decoded[0].tag, 'u64');
    assert.equal(decoded[0].val, 12345678901234n);
});

test('bridge: clocks/monotonic-clock resolution returns u64 nanos', () => {
    const plugin = { getImports: () => ({
        now: () => 0n,
        resolution: () => 1_000_000n,
    }) };
    const router = makeClocksMonotonicRouter(plugin);
    const decoded = decodeFrame(router(1, encodeFrame([])));
    assert.equal(decoded[0].val, 1_000_000n);
});

test('bridge: clocks/monotonic-clock slot order', () => {
    assert.deepEqual(WASI_CLOCKS_MONOTONIC_FUNC_NAMES, ['now', 'resolution']);
});

// wasi:clocks/wall-clock
test('bridge: clocks/wall-clock encodes datetime record', () => {
    const plugin = { getImports: () => ({
        now: () => ({ seconds: 1699999999n, nanoseconds: 500000000 }),
        resolution: () => ({ seconds: 0n, nanoseconds: 1000 }),
    }) };
    const router = makeClocksWallRouter(plugin);
    const decoded = decodeFrame(router(0, encodeFrame([])));
    assert.equal(decoded[0].tag, 'record');
    const asMap = Object.fromEntries(decoded[0].val.map(([k, v]) => [k, v.val]));
    assert.equal(asMap.seconds, 1699999999n);
    assert.equal(asMap.nanoseconds, 500000000);
});

test('bridge: clocks/wall-clock slot order', () => {
    assert.deepEqual(WASI_CLOCKS_WALL_FUNC_NAMES, ['now', 'resolution']);
});

// wasi:io/poll
test('bridge: io/poll router accepts opencv-trimmed 2-slot funcNames', () => {
    const plugin = { getImports: () => ({
        'poll': (list) => (list ?? []).map((_, i) => i),
        '[method]pollable.ready': () => true,
    }) };
    const router = makeIoPollRouter(plugin, { funcNames: WASI_IO_POLL_FUNC_NAMES_OPENCV });
    // slot 0 in opencv order = [method]pollable.ready
    const readyResult = router(0, encodeFrame([]));
    const readyDecoded = decodeFrame(readyResult);
    assert.equal(readyDecoded[0].tag, 'bool');
    assert.equal(readyDecoded[0].val, true);
});

test('bridge: io/poll full 4-slot funcNames declaration', () => {
    assert.deepEqual(WASI_IO_POLL_FUNC_NAMES_FULL, [
        'poll',
        '[method]pollable.ready',
        '[method]pollable.block',
        '[resource-drop]pollable',
    ]);
});

// wasi:cli/stdin — expected to return own<input-stream>
test('bridge: cli/stdin returns own(0) placeholder handle', () => {
    const plugin = { getImports: () => ({ 'get-stdin': () => 0 }) };
    const router = makeCliStdinRouter(plugin);
    const decoded = decodeFrame(router(0, encodeFrame([])));
    assert.equal(decoded[0].tag, 'own');
    assert.equal(decoded[0].val, 0);
});

test('bridge: cli/stdout returns own(1) placeholder handle', () => {
    const plugin = { getImports: () => ({ 'get-stdout': () => 1 }) };
    const router = makeCliStdoutRouter(plugin);
    const decoded = decodeFrame(router(0, encodeFrame([])));
    assert.equal(decoded[0].tag, 'own');
    assert.equal(decoded[0].val, 1);
});

test('bridge: cli/stderr returns own(2) placeholder handle', () => {
    const plugin = { getImports: () => ({ 'get-stderr': () => 2 }) };
    const router = makeCliStderrRouter(plugin);
    const decoded = decodeFrame(router(0, encodeFrame([])));
    assert.equal(decoded[0].tag, 'own');
    assert.equal(decoded[0].val, 2);
});

// wasi:cli/terminal-{stdin,stdout,stderr} — return option::none
test('bridge: cli/terminal-stdin returns option::none', () => {
    const plugin = { getImports: () => ({ 'get-terminal-stdin': () => null }) };
    const router = makeCliTerminalStdinRouter(plugin);
    const decoded = decodeFrame(router(0, encodeFrame([])));
    assert.equal(decoded[0].tag, 'option');
    assert.equal(decoded[0].val, null);
});

test('bridge: cli/terminal-stdout returns option::none', () => {
    const plugin = { getImports: () => ({ 'get-terminal-stdout': () => null }) };
    const router = makeCliTerminalStdoutRouter(plugin);
    const decoded = decodeFrame(router(0, encodeFrame([])));
    assert.equal(decoded[0].tag, 'option');
    assert.equal(decoded[0].val, null);
});

test('bridge: cli/terminal-stderr returns option::none', () => {
    const plugin = { getImports: () => ({ 'get-terminal-stderr': () => null }) };
    const router = makeCliTerminalStderrRouter(plugin);
    const decoded = decodeFrame(router(0, encodeFrame([])));
    assert.equal(decoded[0].tag, 'option');
    assert.equal(decoded[0].val, null);
});

// wasi:filesystem/preopens
test('bridge: filesystem/preopens returns empty list when no preopens configured', () => {
    const plugin = { getImports: () => ({ 'get-directories': () => [] }) };
    const router = makeFilesystemPreopensRouter(plugin);
    const decoded = decodeFrame(router(0, encodeFrame([])));
    assert.equal(decoded[0].tag, 'list');
    assert.equal(decoded[0].val.length, 0);
});

test('bridge: filesystem/preopens emits [descriptor, path] tuples', () => {
    const plugin = { getImports: () => ({
        'get-directories': () => [[100, '/'], [101, '/tmp']],
    }) };
    const router = makeFilesystemPreopensRouter(plugin);
    const decoded = decodeFrame(router(0, encodeFrame([])));
    assert.equal(decoded[0].tag, 'list');
    assert.equal(decoded[0].val.length, 2);
    const [t0, t1] = decoded[0].val;
    assert.equal(t0.tag, 'tuple');
    assert.equal(t0.val[0].val, 100);
    assert.equal(t0.val[1].val, '/');
    assert.equal(t1.val[0].val, 101);
    assert.equal(t1.val[1].val, '/tmp');
});

// Marker interfaces (0 funcs)
test('bridge: marker interface router throws on any invocation', () => {
    const router = makeMarkerInterfaceRouter('wasi:io/error@0.2.6');
    assert.throws(
        () => router(0, encodeFrame([])),
        /marker interface/i,
    );
});

// wasi:io/streams
test('bridge: io/streams input-stream.read wraps ok(list<u8>) result', () => {
    const plugin = { getImports: () => ({
        '[method]input-stream.read': (_h, _len) => ({ tag: 'ok', val: new Uint8Array([1, 2, 3]) }),
        '[method]input-stream.subscribe': (_h) => 42,
        '[method]output-stream.check-write': (_h) => ({ tag: 'ok', val: 1024n }),
        '[method]output-stream.write': (_h, _data) => ({ tag: 'ok', val: null }),
        '[method]output-stream.blocking-flush': (_h) => ({ tag: 'ok', val: null }),
        '[method]output-stream.subscribe': (_h) => 43,
    }) };
    const router = makeIoStreamsRouter(plugin);
    // slot 0 = input-stream.read
    const decoded = decodeFrame(router(0, encodeFrame([])));
    assert.equal(decoded[0].tag, 'result');
    assert.equal(decoded[0].val.isOk, true);
});

test('bridge: io/streams check-write encodes u64 result', () => {
    const plugin = { getImports: () => ({
        '[method]input-stream.read': () => ({ tag: 'ok', val: new Uint8Array() }),
        '[method]input-stream.subscribe': () => 0,
        '[method]output-stream.check-write': () => ({ tag: 'ok', val: 65536n }),
        '[method]output-stream.write': () => ({ tag: 'ok', val: null }),
        '[method]output-stream.blocking-flush': () => ({ tag: 'ok', val: null }),
        '[method]output-stream.subscribe': () => 0,
    }) };
    const router = makeIoStreamsRouter(plugin);
    // slot 2 = output-stream.check-write
    const decoded = decodeFrame(router(2, encodeFrame([])));
    assert.equal(decoded[0].tag, 'result');
    assert.equal(decoded[0].val.isOk, true);
    assert.equal(decoded[0].val.payload.val, 65536n);
});

test('bridge: io/streams closed err variant lowered correctly', () => {
    const plugin = { getImports: () => ({
        '[method]input-stream.read': () => ({ tag: 'err', val: { tag: 'closed' } }),
        '[method]input-stream.subscribe': () => 0,
        '[method]output-stream.check-write': () => ({ tag: 'ok', val: 0n }),
        '[method]output-stream.write': () => ({ tag: 'ok', val: null }),
        '[method]output-stream.blocking-flush': () => ({ tag: 'ok', val: null }),
        '[method]output-stream.subscribe': () => 0,
    }) };
    const router = makeIoStreamsRouter(plugin);
    const decoded = decodeFrame(router(0, encodeFrame([])));
    assert.equal(decoded[0].val.isOk, false);
    assert.equal(decoded[0].val.payload.val.case, 'closed');
});

test('bridge: io/streams slot order', () => {
    assert.deepEqual(WASI_IO_STREAMS_FUNC_NAMES_OPENCV, [
        '[method]input-stream.read',
        '[method]input-stream.subscribe',
        '[method]output-stream.check-write',
        '[method]output-stream.write',
        '[method]output-stream.blocking-flush',
        '[method]output-stream.subscribe',
    ]);
});

// wasi:filesystem/types
test('bridge: filesystem/types get-type encodes descriptor-type enum', () => {
    const plugin = { getImports: () => Object.fromEntries(
        WASI_FILESYSTEM_TYPES_FUNC_NAMES_OPENCV.map((n) => [n, () => ({ tag: 'ok', val: 'regular-file' })]),
    ) };
    const router = makeFilesystemTypesRouter(plugin);
    // slot 2 = descriptor.get-type
    const decoded = decodeFrame(router(2, encodeFrame([])));
    assert.equal(decoded[0].val.isOk, true);
    assert.equal(decoded[0].val.payload.tag, 'enum');
    assert.equal(decoded[0].val.payload.val.case, 'regular-file');
});

test('bridge: filesystem/types open-at returns own<descriptor>', () => {
    const plugin = { getImports: () => Object.fromEntries(
        WASI_FILESYSTEM_TYPES_FUNC_NAMES_OPENCV.map((n) => [n, () => ({ tag: 'ok', val: 42 })]),
    ) };
    const router = makeFilesystemTypesRouter(plugin);
    // slot 4 = descriptor.open-at
    const decoded = decodeFrame(router(4, encodeFrame([])));
    assert.equal(decoded[0].val.isOk, true);
    assert.equal(decoded[0].val.payload.tag, 'own');
    assert.equal(decoded[0].val.payload.val, 42);
});

test('bridge: filesystem/types err lowers unknown code as unsupported', () => {
    const plugin = { getImports: () => Object.fromEntries(
        WASI_FILESYSTEM_TYPES_FUNC_NAMES_OPENCV.map((n) => [n, () => ({ tag: 'err', val: 'no-entry' })]),
    ) };
    const router = makeFilesystemTypesRouter(plugin);
    const decoded = decodeFrame(router(2, encodeFrame([])));
    assert.equal(decoded[0].val.isOk, false);
    assert.equal(decoded[0].val.payload.val.case, 'no-entry');
});

test('bridge: filesystem/types slot order matches opencv WIT trim', () => {
    assert.deepEqual(WASI_FILESYSTEM_TYPES_FUNC_NAMES_OPENCV, [
        '[method]descriptor.write-via-stream',
        '[method]descriptor.append-via-stream',
        '[method]descriptor.get-type',
        '[method]descriptor.stat',
        '[method]descriptor.open-at',
        '[method]descriptor.metadata-hash-at',
        'filesystem-error-code',
        '[method]directory-entry-stream.read-directory-entry',
        '[method]descriptor.read-via-stream',
    ]);
});

// Real wasi-plugins integration via @wasmos/runtime-guest-bridge's
// createStandardPolyfill + buildWasiImpls — proves the bridge
// composes with the actual upstream plugin substrate, not just a fake.
test('bridge: real wasi-plugins via runtime-guest-bridge drives cli/environment', async () => {
    const { createStandardPolyfill, buildWasiImpls } = await import('@wasmos/runtime-guest-bridge');
    const polyfill = await createStandardPolyfill({
        environment: {
            OPENCV_IO_MAX_IMAGE_WIDTH: '65536',
            OPENCV_IO_MAX_IMAGE_HEIGHT: '65536',
        },
    });
    const { impls } = await buildWasiImpls(polyfill, ['wasi:cli/environment@0.2.6']);
    // buildWasiImpls returns impls keyed by interface with named
    // function entries — reshape to the { getImports() } surface
    // makeCliEnvironmentRouter consumes.
    const envImpls = impls['wasi:cli/environment@0.2.6'];
    assert.ok(envImpls, 'buildWasiImpls returned an env impl set');
    // wit-js-bindgen safe_ident converts kebab-case → lowerCamel for
    // freestanding funcs.  Alias the camelCase keys back to the WIT
    // names our router expects.
    const wireImpls = {
        'get-environment': envImpls.getEnvironment,
        'get-arguments': envImpls.getArguments,
        'initial-cwd': envImpls.initialCwd,
    };
    const router = makeCliEnvironmentRouter({ getImports: () => wireImpls });
    const decoded = decodeFrame(router(0, encodeFrame([])));
    const entries = decoded[0].val.map((t) => [t.val[0].val, t.val[1].val]);
    // Order isn't guaranteed by env-map iteration.
    entries.sort();
    assert.deepEqual(entries, [
        ['OPENCV_IO_MAX_IMAGE_HEIGHT', '65536'],
        ['OPENCV_IO_MAX_IMAGE_WIDTH', '65536'],
    ]);
});
