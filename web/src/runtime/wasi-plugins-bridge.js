// Hand-crafted bridge from @wasmos/wasi-plugins per-interface
// impls (named-function `getImports() → { funcName: fn }` shape)
// to the wasmos-browser runtime-guest router closure shape
// (`(funcIdx, argsFrame) => resultFrame`).
//
// # Rationale
//
// wasmos ships turnkey WASI Preview 2 impls in
// `@wasmos/wasi-plugins`.  Cognition hand-writes the same
// interfaces as router closures in several `web/src/runtime/*.js`
// files (opencv-wasi-routers.js and speech.js primarily).
// This bridge lets cognition CONSUME the upstream impls instead
// of duplicating them.
//
// # ABI translation
//
// wasi-plugins exposes each interface as a plugin instance:
//
//     const p = createEnvironmentPlugin({...});
//     const impls = p.getImports();  // { 'get-environment': fn, ... }
//     const bytes = impls['get-environment']();  // typed args in, typed return out
//
// wasmos-browser's runtime-guest driver expects router closures
// on the wire-frame boundary:
//
//     driver.registerRouter(providerHandle, (funcIdx, argsFrame) => {
//       // decode argsFrame → args, dispatch, encode result → resultFrame
//     });
//
// The bridge in this file:
//   1. Takes a { funcNames: string[], impls: {[name]: fn}, encoders }
//      spec (funcNames is the WIT-declared slot order for the
//      interface).
//   2. Returns a router closure that decodes the wire frame,
//      routes to `impls[funcNames[funcIdx]]`, and encodes the
//      typed return via the caller-supplied encoder.
//
// # Why hand-written and not wit-js-bindgen-generated
//
// The full solution is `wit-js-bindgen --role runtime-guest
// <world.wit>` per composed .wasm — that emits a
// `registerHostProviders(driver, impls)` function that does this
// bridging generically.  Cognition doesn't have that generation
// pipeline set up yet (no `.runtime-guest.mjs` files in tree).
// This module is a manual, per-interface bridge that lets us
// consume wasi-plugins TODAY without the full generator setup;
// once the generator lands, this file goes away.
//
// # Scope
//
// v0.1 ships bridges for the trivial WASI interfaces where the
// argument list is fixed + the return encoding is straightforward:
//   - wasi:cli/environment@0.2.6 (3 funcs, all no-arg returning
//     structured strings)
//   - wasi:cli/exit@0.2.6 (1 func, single-arg result::err)
//   - wasi:clocks/monotonic-clock@0.2.6 (2 funcs)
//   - wasi:clocks/wall-clock@0.2.6 (1 func)
//
// The complex ones (wasi:io/streams with resource types,
// wasi:filesystem/types with 9 funcs + resource lifecycle) stay
// hand-written pending the generator.

import { decodeFrame, encodeFrame, val } from './codec.js';

/**
 * Build a router closure from a per-interface plugin instance.
 *
 * @param {object} spec
 * @param {readonly string[]} spec.funcNames - WIT-declared slot order.
 * @param {Record<string, (...args: unknown[]) => unknown>} spec.impls
 *     Named-function impl set — usually `plugin.getImports()`.
 * @param {Record<string, (rawResult: unknown) => any>} spec.encoders
 *     Per-function encoder — takes the impl's raw return, returns a
 *     `val.*` tagged value the codec can encode as a frame.
 * @returns {(funcIdx: number, argsFrame: Uint8Array) => Uint8Array}
 */
export function makeRouterFromPluginImpls({ funcNames, impls, encoders }) {
    return (funcIdx, argsFrame) => {
        const name = funcNames[funcIdx];
        if (name == null) {
            throw new Error(
                `wasi-plugins-bridge: no function at slot ${funcIdx} ` +
                `(known slots: ${funcNames.join(', ')})`,
            );
        }
        const fn = impls[name];
        if (typeof fn !== 'function') {
            throw new Error(
                `wasi-plugins-bridge: no impl for '${name}' in the plugin instance ` +
                `(check that the plugin config surfaces this function via getImports())`,
            );
        }
        const encode = encoders[name];
        if (typeof encode !== 'function') {
            throw new Error(
                `wasi-plugins-bridge: no encoder for '${name}' ` +
                `(add a { [name]: rawResult => val.* } entry to the encoders spec)`,
            );
        }
        // Decode any positional args from the frame.  Most trivial
        // wasi:cli / wasi:clocks funcs are no-arg; the ones with
        // args (like exit(bool)) pull `args[0]?.val` here.
        const args = decodeFrame(argsFrame).map((a) => a?.val);
        const rawResult = fn(...args);
        return encodeFrame([encode(rawResult)]);
    };
}

// -----------------------------------------------------------
// wasi:cli/environment@0.2.6
// -----------------------------------------------------------

/**
 * Slot order per WIT declaration:
 *   0: get-environment() -> list<tuple<string, string>>
 *   1: get-arguments()   -> list<string>
 *   2: initial-cwd()     -> option<string>
 */
export const WASI_CLI_ENVIRONMENT_FUNC_NAMES = [
    'get-environment',
    'get-arguments',
    'initial-cwd',
];

/**
 * Encoders for wasi:cli/environment.  Each takes the raw JS
 * return from the wasi-plugins impl and lowers it into a
 * codec.js `val.*` tagged value.
 */
export const WASI_CLI_ENVIRONMENT_ENCODERS = {
    'get-environment': (kvPairs) =>
        val.list(
            (kvPairs ?? []).map(([k, v]) =>
                val.tuple([val.string(k), val.string(v)])),
        ),
    'get-arguments': (args) =>
        val.list((args ?? []).map((a) => val.string(a))),
    'initial-cwd': (cwd) => {
        // wasi-plugins returns a bare string; WIT is `option<string>`.
        // Treat empty as None, otherwise Some.
        return (cwd == null || cwd === '')
            ? val.none()
            : val.some(val.string(cwd));
    },
};

/**
 * Build the wasi:cli/environment router closure ready to hand to
 * `driver.registerRouter(providerHandle, router)`.
 *
 * @param {object} plugin - the wasi-plugins EnvironmentInstance
 * @returns {(funcIdx: number, argsFrame: Uint8Array) => Uint8Array}
 */
export function makeCliEnvironmentRouter(plugin) {
    const impls = plugin.getImports();
    return makeRouterFromPluginImpls({
        funcNames: WASI_CLI_ENVIRONMENT_FUNC_NAMES,
        impls,
        encoders: WASI_CLI_ENVIRONMENT_ENCODERS,
    });
}

// -----------------------------------------------------------
// wasi:cli/exit@0.2.6
// -----------------------------------------------------------

/**
 * Slot order per WIT declaration:
 *   0: exit(status: result<_, _>) -> ()
 *
 * Cognition treats an `exit` call as a hard error — a
 * compute-only wasm reaching this path is misbehaving.  The
 * wasi-plugins impl throws WasiError; the bridge lets that
 * propagate up as an unhandled router error, which the
 * runtime-guest surfaces as a trap.
 */
export const WASI_CLI_EXIT_FUNC_NAMES = ['exit'];

export const WASI_CLI_EXIT_ENCODERS = {
    // exit is a `-> ()` verb — no return value.  wasi-plugins's
    // ExitInstance throws before returning, so this encoder is
    // only reached on the (impossible) success path.
    exit: () => val.tuple([]),
};

/** Wire wasi-plugins ExitInstance's getImports() onto the router shape. */
export function makeCliExitRouter(plugin) {
    return makeRouterFromPluginImpls({
        funcNames: WASI_CLI_EXIT_FUNC_NAMES,
        impls: plugin.getImports(),
        encoders: WASI_CLI_EXIT_ENCODERS,
    });
}

// -----------------------------------------------------------
// wasi:clocks/monotonic-clock@0.2.6
// -----------------------------------------------------------

/**
 * Slot order per WIT declaration (2 funcs — resource-drop for
 * pollable is synthesized by the runtime-guest, not routed here):
 *   0: now() -> instant     (u64 nanoseconds)
 *   1: resolution() -> duration  (u64 nanoseconds)
 *
 * NB: subscribe-* funcs return pollable resources.  wasi-plugins
 * lands them at higher slot indices when the composed wasm imports
 * the full interface — extend the funcNames list per-composition
 * if a composed wasm needs subscribe.
 */
export const WASI_CLOCKS_MONOTONIC_FUNC_NAMES = ['now', 'resolution'];

export const WASI_CLOCKS_MONOTONIC_ENCODERS = {
    now: (nanos) => val.u64(nanos),
    resolution: (nanos) => val.u64(nanos),
};

export function makeClocksMonotonicRouter(plugin) {
    return makeRouterFromPluginImpls({
        funcNames: WASI_CLOCKS_MONOTONIC_FUNC_NAMES,
        impls: plugin.getImports(),
        encoders: WASI_CLOCKS_MONOTONIC_ENCODERS,
    });
}

// -----------------------------------------------------------
// wasi:clocks/wall-clock@0.2.6
// -----------------------------------------------------------

/**
 * Slot order per WIT declaration:
 *   0: now() -> datetime   ({seconds: u64, nanoseconds: u32})
 *   1: resolution() -> datetime
 *
 * wasi-plugins returns `{seconds, nanoseconds}` — encode as a
 * WIT record.
 */
export const WASI_CLOCKS_WALL_FUNC_NAMES = ['now', 'resolution'];

function encodeDatetime(dt) {
    return val.record([
        ['seconds', val.u64(dt?.seconds ?? 0n)],
        ['nanoseconds', val.u32(dt?.nanoseconds ?? 0)],
    ]);
}

export const WASI_CLOCKS_WALL_ENCODERS = {
    now: encodeDatetime,
    resolution: encodeDatetime,
};

export function makeClocksWallRouter(plugin) {
    return makeRouterFromPluginImpls({
        funcNames: WASI_CLOCKS_WALL_FUNC_NAMES,
        impls: plugin.getImports(),
        encoders: WASI_CLOCKS_WALL_ENCODERS,
    });
}

// -----------------------------------------------------------
// wasi:io/poll@0.2.6 — pollable ready + poll
// -----------------------------------------------------------

/**
 * Slot order per WIT declaration.  Full v0.2.6 shape:
 *   0: poll(list<borrow<pollable>>) -> list<u32>
 *   1: [method]pollable.ready(self) -> bool
 *   2: [method]pollable.block(self) -> ()
 *   3: [resource-drop]pollable
 *
 * Composed wasm files often import a TRIMMED subset — opencv only
 * imports `[method]pollable.ready` + `poll` (2 slots).  Callers pass
 * a workload-specific funcNames override to
 * `makeIoPollRouter` for the trimmed shape.
 */
export const WASI_IO_POLL_FUNC_NAMES_FULL = [
    'poll',
    '[method]pollable.ready',
    '[method]pollable.block',
    '[resource-drop]pollable',
];

/** Opencv trim — 2 slots, imported order:
 *  `[method]pollable.ready` then `poll`.  Matches
 *  `opencv-wasi-routers.js` current stub order. */
export const WASI_IO_POLL_FUNC_NAMES_OPENCV = [
    '[method]pollable.ready',
    'poll',
];

export const WASI_IO_POLL_ENCODERS = {
    'poll': (indices) => val.list((indices ?? []).map((n) => val.u32(n))),
    '[method]pollable.ready': (ready) => val.bool(!!ready),
    '[method]pollable.block': () => val.tuple([]),
    // resource-drop returns () — the runtime-guest synthesises this
    // slot's dispatch internally, so it's never reached via the
    // router.  Included for completeness so the funcNames table
    // survives full-interface imports.
    '[resource-drop]pollable': () => val.tuple([]),
};

/**
 * Build the wasi:io/poll router closure.  `funcNames` may be a
 * trimmed subset (e.g. `WASI_IO_POLL_FUNC_NAMES_OPENCV`) to match a
 * specific composed workload's import list.
 *
 * @param {object} plugin - the wasi-plugins PollInstance
 * @param {object} [opts]
 * @param {readonly string[]} [opts.funcNames]
 */
export function makeIoPollRouter(plugin, opts = {}) {
    return makeRouterFromPluginImpls({
        funcNames: opts.funcNames ?? WASI_IO_POLL_FUNC_NAMES_FULL,
        impls: plugin.getImports(),
        encoders: WASI_IO_POLL_ENCODERS,
    });
}

// -----------------------------------------------------------
// wasi:cli/terminal-{stdin,stdout,stderr}@0.2.6 — terminal handle accessors
// -----------------------------------------------------------

/**
 * `terminal-stdin/stdout/stderr` each expose a single function that
 * returns `option<own<terminal-input|terminal-output>>`.  When the
 * host isn't a real TTY (Node + non-terminal browser contexts), the
 * accessor returns `None`.
 *
 * cognition's current stub does exactly this — return `val.none()`.
 * The bridge version consumes wasi-plugins's terminal-none impl for
 * consistency, but the wire output is identical.
 *
 * Slot 0 = the accessor function (name depends on the interface).
 */
export const WASI_CLI_TERMINAL_STDIN_FUNC_NAMES = ['get-terminal-stdin'];
export const WASI_CLI_TERMINAL_STDOUT_FUNC_NAMES = ['get-terminal-stdout'];
export const WASI_CLI_TERMINAL_STDERR_FUNC_NAMES = ['get-terminal-stderr'];

/** Terminal-none encoder — always returns `option::none`. */
function _encodeTerminalNone() {
    return val.none();
}

export const WASI_CLI_TERMINAL_STDIN_ENCODERS = { 'get-terminal-stdin': _encodeTerminalNone };
export const WASI_CLI_TERMINAL_STDOUT_ENCODERS = { 'get-terminal-stdout': _encodeTerminalNone };
export const WASI_CLI_TERMINAL_STDERR_ENCODERS = { 'get-terminal-stderr': _encodeTerminalNone };

export function makeCliTerminalStdinRouter(plugin) {
    return makeRouterFromPluginImpls({
        funcNames: WASI_CLI_TERMINAL_STDIN_FUNC_NAMES,
        impls: plugin.getImports(),
        encoders: WASI_CLI_TERMINAL_STDIN_ENCODERS,
    });
}
export function makeCliTerminalStdoutRouter(plugin) {
    return makeRouterFromPluginImpls({
        funcNames: WASI_CLI_TERMINAL_STDOUT_FUNC_NAMES,
        impls: plugin.getImports(),
        encoders: WASI_CLI_TERMINAL_STDOUT_ENCODERS,
    });
}
export function makeCliTerminalStderrRouter(plugin) {
    return makeRouterFromPluginImpls({
        funcNames: WASI_CLI_TERMINAL_STDERR_FUNC_NAMES,
        impls: plugin.getImports(),
        encoders: WASI_CLI_TERMINAL_STDERR_ENCODERS,
    });
}

// -----------------------------------------------------------
// wasi:cli/{stdin,stdout,stderr}@0.2.6 — stdio stream accessors
// -----------------------------------------------------------

/**
 * `wasi:cli/stdin`, `wasi:cli/stdout`, `wasi:cli/stderr` each expose
 * a single accessor that returns `own<input-stream>` (stdin) or
 * `own<output-stream>` (stdout/stderr).  Handle value is a u32 the
 * guest opaque-passes to `wasi:io/streams` methods.
 *
 * For compute-only workloads (opencv), the guest never calls
 * `input-stream.read` or `output-stream.write` on these handles, so
 * a stable placeholder u32 is sufficient.  We return the well-known
 * handles 0/1/2 (matches POSIX fd conventions) — a real streams
 * router that binds through wasi-plugins would use the plugin's
 * registry-key space instead.
 *
 * Slot 0 = the accessor function.
 */
export const WASI_CLI_STDIN_FUNC_NAMES = ['get-stdin'];
export const WASI_CLI_STDOUT_FUNC_NAMES = ['get-stdout'];
export const WASI_CLI_STDERR_FUNC_NAMES = ['get-stderr'];

const _STDIN_OWN_HANDLE = 0;
const _STDOUT_OWN_HANDLE = 1;
const _STDERR_OWN_HANDLE = 2;

export const WASI_CLI_STDIN_ENCODERS = {
    // wasi-plugins returns the stream's registry key; for compute-
    // only workloads we don't consult that value — just emit the
    // stable POSIX-shaped handle.  Callers that DO wire the streams
    // router should use a per-workload encoder that returns the real
    // registry key.
    'get-stdin': () => val.own(_STDIN_OWN_HANDLE),
};
export const WASI_CLI_STDOUT_ENCODERS = {
    'get-stdout': () => val.own(_STDOUT_OWN_HANDLE),
};
export const WASI_CLI_STDERR_ENCODERS = {
    'get-stderr': () => val.own(_STDERR_OWN_HANDLE),
};

export function makeCliStdinRouter(plugin) {
    return makeRouterFromPluginImpls({
        funcNames: WASI_CLI_STDIN_FUNC_NAMES,
        impls: plugin.getImports(),
        encoders: WASI_CLI_STDIN_ENCODERS,
    });
}
export function makeCliStdoutRouter(plugin) {
    return makeRouterFromPluginImpls({
        funcNames: WASI_CLI_STDOUT_FUNC_NAMES,
        impls: plugin.getImports(),
        encoders: WASI_CLI_STDOUT_ENCODERS,
    });
}
export function makeCliStderrRouter(plugin) {
    return makeRouterFromPluginImpls({
        funcNames: WASI_CLI_STDERR_FUNC_NAMES,
        impls: plugin.getImports(),
        encoders: WASI_CLI_STDERR_ENCODERS,
    });
}

// -----------------------------------------------------------
// wasi:filesystem/preopens@0.2.6 — get-directories
// -----------------------------------------------------------

/**
 * Slot 0: `get-directories() -> list<tuple<descriptor, string>>`.
 *
 * wasi-plugins's PreopensInstance returns `[...this.preopens]`, an
 * array of `[descriptor-handle, path-string]` tuples.  The polyfill
 * gets seeded from `createStandardPolyfill({ filesystem: {
 * preopens: [...] } })`; workloads that don't configure preopens
 * get an empty list (matches opencv's prior stub).
 */
export const WASI_FILESYSTEM_PREOPENS_FUNC_NAMES = ['get-directories'];

export const WASI_FILESYSTEM_PREOPENS_ENCODERS = {
    'get-directories': (preopens) =>
        val.list((preopens ?? []).map(([descriptor, path]) =>
            val.tuple([val.u32(descriptor), val.string(String(path ?? ''))]))),
};

export function makeFilesystemPreopensRouter(plugin) {
    return makeRouterFromPluginImpls({
        funcNames: WASI_FILESYSTEM_PREOPENS_FUNC_NAMES,
        impls: plugin.getImports(),
        encoders: WASI_FILESYSTEM_PREOPENS_ENCODERS,
    });
}

// -----------------------------------------------------------
// Marker interfaces (0 funcs)
// -----------------------------------------------------------

/**
 * Type-only WIT interfaces expose no functions — they exist purely so
 * a component's `wasmcm_register_host_provider(iface, 0)` call has
 * something to bind to.  cognition previously used a bespoke
 * `unreachableRouter(iface)` for these; this bridge-shaped factory
 * keeps them consistent with the wasi-plugins consumption pattern.
 *
 * A marker-interface router that gets INVOKED is a wire-shape bug —
 * an interface declared with 0 funcs shouldn't have any callable slot.
 * We throw with a diagnostic message so a NAMES-table drift or a
 * runtime-guest slot-numbering regression surfaces loudly rather than
 * silently returning empty bytes.
 *
 * @param {string} interfaceName - used only in the diagnostic message
 * @returns {(funcIdx: number, argsFrame: Uint8Array) => Uint8Array}
 */
export function makeMarkerInterfaceRouter(interfaceName) {
    return (funcIdx, _argsFrame) => {
        throw new Error(
            `${interfaceName}: func #${funcIdx} called on a 0-func marker interface — ` +
            `either the composed wasm's NAMES table is stale or the runtime-guest's ` +
            `slot dispatch is off. Marker interfaces exist for import registration only ` +
            `and should never be invoked.`,
        );
    };
}

// -----------------------------------------------------------
// wasi:io/streams@0.2.6 — input-stream + output-stream resources
// -----------------------------------------------------------

/**
 * Slot order per opencv's baked WIT (6 slots — the composed wasm
 * imports only these; the full v0.2.6 wasi:io/streams surface has
 * ~14 methods including blocking-write-and-flush,
 * blocking-write-zeroes-and-flush, splice, forward, skip variants):
 *
 *   0: [method]input-stream.read(self, len: u64)
 *        -> result<list<u8>, stream-error>
 *   1: [method]input-stream.subscribe(self) -> pollable
 *   2: [method]output-stream.check-write(self)
 *        -> result<u64, stream-error>
 *   3: [method]output-stream.write(self, data: list<u8>)
 *        -> result<_, stream-error>
 *   4: [method]output-stream.blocking-flush(self)
 *        -> result<_, stream-error>
 *   5: [method]output-stream.subscribe(self) -> pollable
 *
 * # Cross-registry handle mapping
 *
 * wasi-plugins's stream impls operate on its own `globalStreamRegistry`
 * key space.  cognition's runtime-guest owns an independent u32
 * handle table.  Because opencv's compute-only workload never
 * actually invokes these methods (the router is registered only so
 * `instantiateWithImports` succeeds), the bridge passes handle u32s
 * through verbatim; a workload that genuinely reads/writes streams
 * would need a per-boot cross-map maintained by the router closure.
 *
 * # stream-error variant
 *
 * `stream-error` has two arms: `last-operation-failed(own<error>)`
 * (u32 error handle) and `closed`.  Encoders lower both.
 */
export const WASI_IO_STREAMS_FUNC_NAMES_OPENCV = [
    '[method]input-stream.read',
    '[method]input-stream.subscribe',
    '[method]output-stream.check-write',
    '[method]output-stream.write',
    '[method]output-stream.blocking-flush',
    '[method]output-stream.subscribe',
];

const _STREAM_ERROR_CASES = ['last-operation-failed', 'closed'];

function _encodeStreamError(err) {
    // wasi-plugins returns { tag: 'closed' } or { tag: 'last-operation-failed', val: <error-handle> }.
    const tag = err?.tag ?? 'closed';
    const idx = _STREAM_ERROR_CASES.indexOf(tag);
    if (tag === 'closed') {
        return val.variant('closed', 1, null);
    }
    // last-operation-failed(own<error>)
    return val.variant(
        'last-operation-failed',
        idx < 0 ? 0 : idx,
        val.own((err?.val ?? 0) >>> 0),
    );
}

/**
 * Convert a wasi-plugins stream method return into a WIT
 * `result<T, stream-error>` payload.  wasi-plugins returns:
 *   - { tag: 'ok', val: T }
 *   - { tag: 'err', val: { tag: 'closed' | 'last-operation-failed', ... } }
 *   - a bare success value (in which case we wrap it)
 * Non-result-shape methods pass their value through unwrapped.
 */
function _wrapStreamResult(r, encodeOk) {
    if (r && typeof r === 'object' && r.tag === 'ok') return val.ok(encodeOk(r.val));
    if (r && typeof r === 'object' && r.tag === 'err') return val.err(_encodeStreamError(r.val));
    // Bare success value (some wasi-plugins impls elide the ok wrapper).
    return val.ok(encodeOk(r));
}

export const WASI_IO_STREAMS_ENCODERS_OPENCV = {
    '[method]input-stream.read': (r) => _wrapStreamResult(r, (bytes) =>
        val.listU8(bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes ?? 0))),
    '[method]input-stream.subscribe': (pollableHandle) =>
        val.own((pollableHandle ?? 0) >>> 0),
    '[method]output-stream.check-write': (r) => _wrapStreamResult(r, (n) =>
        val.u64(typeof n === 'bigint' ? n : BigInt(n ?? 0))),
    '[method]output-stream.write': (r) => _wrapStreamResult(r, () => null),
    '[method]output-stream.blocking-flush': (r) => _wrapStreamResult(r, () => null),
    '[method]output-stream.subscribe': (pollableHandle) =>
        val.own((pollableHandle ?? 0) >>> 0),
};

/**
 * Build a wasi:io/streams router closure over a wasi-plugins
 * StreamsInstance.  The default `funcNames` matches opencv's
 * 6-slot trim; callers with different composed workloads pass a
 * different subset via `opts.funcNames`.
 *
 * @param {object} plugin - wasi-plugins StreamsInstance
 * @param {object} [opts]
 * @param {readonly string[]} [opts.funcNames]
 */
export function makeIoStreamsRouter(plugin, opts = {}) {
    return makeRouterFromPluginImpls({
        funcNames: opts.funcNames ?? WASI_IO_STREAMS_FUNC_NAMES_OPENCV,
        impls: plugin.getImports(),
        encoders: WASI_IO_STREAMS_ENCODERS_OPENCV,
    });
}

// -----------------------------------------------------------
// wasi:filesystem/types@0.2.6 — descriptor + directory-entry-stream
// -----------------------------------------------------------

/**
 * Slot order per opencv's baked WIT (9 slots — the composed wasm
 * imports only these; the full v0.2.6 wasi:filesystem/types surface
 * is much larger).  Order matches
 * `wasm-tools component wit build/opencv.component.wasm`:
 *
 *   0: [method]descriptor.write-via-stream(self, offset)
 *        -> result<own<output-stream>, error-code>
 *   1: [method]descriptor.append-via-stream(self)
 *        -> result<own<output-stream>, error-code>
 *   2: [method]descriptor.get-type(self)
 *        -> result<descriptor-type, error-code>
 *   3: [method]descriptor.stat(self)
 *        -> result<descriptor-stat, error-code>
 *   4: [method]descriptor.open-at(self, flags, path, oflags, dflags)
 *        -> result<own<descriptor>, error-code>
 *   5: [method]descriptor.metadata-hash-at(self, flags, path)
 *        -> result<metadata-hash-value, error-code>
 *   6: filesystem-error-code(err: borrow<error>)
 *        -> option<error-code>
 *   7: [method]directory-entry-stream.read-directory-entry(self)
 *        -> result<option<directory-entry>, error-code>
 *   8: [method]descriptor.read-via-stream(self, offset)
 *        -> result<own<input-stream>, error-code>
 *
 * # Opencv reality
 *
 * opencv's imgcodecs declares these imports (via wasi-libc) but
 * never invokes them for in-memory decode/encode.  The bridge here
 * routes through wasi-plugins's memfs impl — a workload that
 * genuinely reads files would benefit from wasi-plugins's real
 * behavior; opencv sees identical "no-such-path" errors either way.
 */
export const WASI_FILESYSTEM_TYPES_FUNC_NAMES_OPENCV = [
    '[method]descriptor.write-via-stream',
    '[method]descriptor.append-via-stream',
    '[method]descriptor.get-type',
    '[method]descriptor.stat',
    '[method]descriptor.open-at',
    '[method]descriptor.metadata-hash-at',
    'filesystem-error-code',
    '[method]directory-entry-stream.read-directory-entry',
    '[method]descriptor.read-via-stream',
];

// error-code is a large enum; the arms we care about here are just
// the ones wasi-plugins actually returns.  Encoded as WIT enum
// values with a case-name lookup — any unknown arm falls back to
// `access` (a safe generic denial) at index 0.
const _ERRNO_CASES = [
    'access', 'would-block', 'already', 'bad-descriptor', 'busy', 'deadlock',
    'quota', 'exist', 'file-too-large', 'illegal-byte-sequence', 'in-progress',
    'interrupted', 'invalid', 'io', 'is-directory', 'loop', 'too-many-links',
    'message-size', 'name-too-long', 'no-device', 'no-entry', 'no-lock',
    'insufficient-memory', 'insufficient-space', 'not-directory', 'not-empty',
    'not-recoverable', 'unsupported', 'no-tty', 'no-such-device', 'overflow',
    'not-permitted', 'pipe', 'read-only', 'invalid-seek', 'text-file-busy',
    'cross-device',
];

function _encodeErrorCode(code) {
    const name = code ?? 'unsupported';
    const idx = _ERRNO_CASES.indexOf(name);
    return { tag: 'enum', val: { case: idx < 0 ? 'unsupported' : name, caseIndex: idx < 0 ? 27 : idx } };
}

function _wrapFsResult(r, encodeOk) {
    if (r && typeof r === 'object' && r.tag === 'ok') return val.ok(encodeOk(r.val));
    if (r && typeof r === 'object' && r.tag === 'err') return val.err(_encodeErrorCode(r.val));
    return val.ok(encodeOk(r));
}

const _DESCRIPTOR_TYPE_CASES = [
    'unknown', 'block-device', 'character-device', 'directory', 'fifo',
    'symbolic-link', 'regular-file', 'socket',
];

function _encodeDescriptorType(t) {
    const name = t ?? 'unknown';
    const idx = _DESCRIPTOR_TYPE_CASES.indexOf(name);
    return { tag: 'enum', val: { case: idx < 0 ? 'unknown' : name, caseIndex: idx < 0 ? 0 : idx } };
}

function _encodeDescriptorStat(s) {
    const stat = s ?? {};
    return val.record([
        ['type', _encodeDescriptorType(stat.type)],
        ['link-count', val.u64(stat.linkCount ?? stat['link-count'] ?? 1n)],
        ['size', val.u64(stat.size ?? 0n)],
        ['data-access-timestamp', stat['data-access-timestamp'] ?? stat.dataAccessTimestamp
            ? val.some(_encodeDatetime(stat['data-access-timestamp'] ?? stat.dataAccessTimestamp))
            : val.none()],
        ['data-modification-timestamp', stat['data-modification-timestamp'] ?? stat.dataModificationTimestamp
            ? val.some(_encodeDatetime(stat['data-modification-timestamp'] ?? stat.dataModificationTimestamp))
            : val.none()],
        ['status-change-timestamp', stat['status-change-timestamp'] ?? stat.statusChangeTimestamp
            ? val.some(_encodeDatetime(stat['status-change-timestamp'] ?? stat.statusChangeTimestamp))
            : val.none()],
    ]);
}

function _encodeDatetime(dt) {
    return val.record([
        ['seconds', val.u64(dt?.seconds ?? 0n)],
        ['nanoseconds', val.u32(dt?.nanoseconds ?? 0)],
    ]);
}

function _encodeMetadataHash(h) {
    return val.record([
        ['lower', val.u64(h?.lower ?? 0n)],
        ['upper', val.u64(h?.upper ?? 0n)],
    ]);
}

function _encodeDirectoryEntry(entry) {
    if (!entry) return val.none();
    return val.some(val.record([
        ['type', _encodeDescriptorType(entry.type)],
        ['name', val.string(String(entry.name ?? ''))],
    ]));
}

export const WASI_FILESYSTEM_TYPES_ENCODERS_OPENCV = {
    '[method]descriptor.write-via-stream': (r) =>
        _wrapFsResult(r, (handle) => val.own((handle ?? 0) >>> 0)),
    '[method]descriptor.append-via-stream': (r) =>
        _wrapFsResult(r, (handle) => val.own((handle ?? 0) >>> 0)),
    '[method]descriptor.get-type': (r) =>
        _wrapFsResult(r, (t) => _encodeDescriptorType(t)),
    '[method]descriptor.stat': (r) =>
        _wrapFsResult(r, (s) => _encodeDescriptorStat(s)),
    '[method]descriptor.open-at': (r) =>
        _wrapFsResult(r, (handle) => val.own((handle ?? 0) >>> 0)),
    '[method]descriptor.metadata-hash-at': (r) =>
        _wrapFsResult(r, (h) => _encodeMetadataHash(h)),
    'filesystem-error-code': (code) =>
        code == null ? val.none() : val.some(_encodeErrorCode(code)),
    '[method]directory-entry-stream.read-directory-entry': (r) =>
        _wrapFsResult(r, (entry) => _encodeDirectoryEntry(entry)),
    '[method]descriptor.read-via-stream': (r) =>
        _wrapFsResult(r, (handle) => val.own((handle ?? 0) >>> 0)),
};

/**
 * Build a wasi:filesystem/types router closure over a wasi-plugins
 * FilesystemTypesInstance.  Default `funcNames` matches opencv's
 * 9-slot import trim.
 */
export function makeFilesystemTypesRouter(plugin, opts = {}) {
    return makeRouterFromPluginImpls({
        funcNames: opts.funcNames ?? WASI_FILESYSTEM_TYPES_FUNC_NAMES_OPENCV,
        impls: plugin.getImports(),
        encoders: WASI_FILESYSTEM_TYPES_ENCODERS_OPENCV,
    });
}
