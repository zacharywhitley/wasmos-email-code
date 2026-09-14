// wit-js-bindgen — Node.js host satisfier for standard wasi:preview2
// under the wasm-cm `runtime-guest` role.
//
// Companion to `runtime/wasi-node.mjs` (which targets the `transpile`
// role against cognition's flattened `wasip2:host/primitives@0.1.0`).
// This file targets a different lane: components loaded through the
// wasm-cm runtime-guest driver (`bootRuntimeGuest`, then
// `driver.parseComponent` + `driver.instantiateWithImports` +
// `driver.callExport`). Standard `wasi:cli/*`, `wasi:clocks/*`,
// `wasi:random/*`, `wasi:filesystem/*`, and `wasi:io/*` — the imports
// wasi-sdk 33 bakes into every cargo-component / clang / rustc wasm
// component — are the target.
//
// # Why this module exists
//
// wit-js-bindgen's `runtime-guest` role generates JS binding code by
// reading a WIT world. For interfaces the WIT declares, the generator
// emits a `registerHostProviders(driver, impls)` helper that speaks
// the wasm-cm byte-frame codec on the wire. But WASI imports are NOT
// in most projects' WIT worlds — wasi-sdk / cargo-component bake them
// into the wasm blob at build time, so wit-js-bindgen never sees them.
// Result: every downstream project running a wasi-sdk-built component
// through the runtime-guest driver has to hand-roll byte-frame-encoded
// routers for every wasi:* import their component happens to touch.
//
// This module absorbs that boilerplate. Node-flavored defaults for
// clocks / env / random / exit; register-but-throw stubs for the rest
// so components that never call filesystem / streams still instantiate
// and run. Overridable per-interface for workloads that need real
// filesystem or stdio.
//
// # Wire shape
//
// `driver.registerHostProvider(iface, funcCount)` returns a handle;
// `driver.registerRouter(handle, (funcIdx, argBytes) => bytes)`
// registers a dispatch callback. The runtime-guest calls the router
// positionally — funcIdx is the wit-source order of that interface's
// functions. Return bytes must be a valid wasm-cm value-frame:
// `[u32 total_bytes LE][u32 count LE][value * count]`, where each
// value is `[u32 tag LE][payload...]`.
//
// The inline codec below covers only the value types wasi:preview2
// functions return — u32, u64, string, list<u8>, list<T>, option<T>,
// record{seconds:u64,nanoseconds:u32}. Adding more (variants,
// resources) means extending the tag switch here.

import { hrtime as _hrtime } from "node:process";
import { randomFillSync as _randomFillSync } from "node:crypto";

// ---- Byte-frame codec ---------------------------------------------------
//
// Same tag numbering as `wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs`.
// Only the tags this module actually emits or reads are declared.

const TAG_BOOL = 0;
const TAG_U8 = 2;
const TAG_U32 = 6;
const TAG_U64 = 8;
const TAG_STRING = 12;
const TAG_LIST = 13;
const TAG_TUPLE = 15;
const TAG_RECORD = 16;
const TAG_OPTION_NONE = 20;
const TAG_OPTION_SOME = 21;
const TAG_RESULT_OK = 22;
const TAG_RESULT_ERR = 23;
// Typed-array views — the wasm-cm codec's fast path for scalar
// element types. `list<u8>` etc. go on the wire as `[TAG_LIST_U8_VIEW]
// [u32 count][raw bytes]` — no per-element tag inside. Only the
// U8_VIEW variant is emitted here; other scalar views (F32/S64/U32)
// are declared in the codec but not needed for wasi:preview2 output
// shapes.
const TAG_LIST_U8_VIEW = 25;

const _TE = new TextEncoder();

function _u32Buf(n) {
    const b = new Uint8Array(4);
    new DataView(b.buffer).setUint32(0, n >>> 0, true);
    return b;
}
function _u64Buf(n) {
    const b = new Uint8Array(8);
    new DataView(b.buffer).setBigUint64(0, typeof n === "bigint" ? n : BigInt(n), true);
    return b;
}
function _concat(chunks) {
    let n = 0; for (const c of chunks) n += c.length;
    const out = new Uint8Array(n); let o = 0;
    for (const c of chunks) { out.set(c, o); o += c.length; }
    return out;
}
function _encValue(v) {
    switch (v.tag) {
        case "bool":   return _concat([_u32Buf(TAG_BOOL),   Uint8Array.from([v.val ? 1 : 0])]);
        case "u8":     return _concat([_u32Buf(TAG_U8),     Uint8Array.from([v.val & 0xff])]);
        case "u32":    return _concat([_u32Buf(TAG_U32),    _u32Buf(v.val)]);
        case "u64":    return _concat([_u32Buf(TAG_U64),    _u64Buf(v.val)]);
        case "string": {
            const bytes = _TE.encode(v.val);
            return _concat([_u32Buf(TAG_STRING), _u32Buf(bytes.length), bytes]);
        }
        case "list": {
            // Uint8Array / ArrayBuffer → TAG_LIST_U8_VIEW fast path
            // (matches the wasm-cm codec — no per-element tag).
            const bytesView = v.items instanceof Uint8Array
                ? v.items
                : (v.items instanceof ArrayBuffer ? new Uint8Array(v.items) : null);
            if (bytesView) {
                return _concat([_u32Buf(TAG_LIST_U8_VIEW), _u32Buf(bytesView.length), bytesView]);
            }
            // Generic list<T> — TAG_LIST + count + per-element encoded values.
            const arr = v.items;
            const chunks = [_u32Buf(TAG_LIST), _u32Buf(arr.length)];
            for (const e of arr) chunks.push(_encValue(e));
            return _concat(chunks);
        }
        case "tuple": {
            const chunks = [_u32Buf(TAG_TUPLE), _u32Buf(v.items.length)];
            for (const e of v.items) chunks.push(_encValue(e));
            return _concat(chunks);
        }
        case "record": {
            const chunks = [_u32Buf(TAG_RECORD), _u32Buf(v.fields.length)];
            for (const f of v.fields) {
                const nameBytes = _TE.encode(f.name);
                chunks.push(_u32Buf(nameBytes.length), nameBytes, _encValue(f.value));
            }
            return _concat(chunks);
        }
        case "option":
            if (!v.some) return _u32Buf(TAG_OPTION_NONE);
            return _concat([_u32Buf(TAG_OPTION_SOME), _encValue(v.val)]);
        case "result":
            return _concat([_u32Buf(v.ok ? TAG_RESULT_OK : TAG_RESULT_ERR),
                            v.payload ? _encValue(v.payload) : new Uint8Array(0)]);
        default:
            throw new Error(`wasi-p2-runtime-guest-node: unhandled tag ${v.tag}`);
    }
}

/**
 * Encode a `[u32 total_bytes | u32 count | value * count]` outer frame
 * around the given values. Mirrors `wasmcm_runtime_guest::codec::encode_frame`.
 */
export function encodeFrame(values) {
    const valChunks = values.map(_encValue);
    let payloadLen = 0; for (const c of valChunks) payloadLen += c.length;
    const total = 8 + payloadLen;
    const chunks = [_u32Buf(total), _u32Buf(values.length), ...valChunks];
    return _concat(chunks);
}

/**
 * Decode one u64 argument out of a single-value input frame. wasi
 * functions that take exactly one u64 (get-random-bytes, timers) hit
 * this fast path. General decoding is out of scope — routers that need
 * more elaborate arg shapes should decode inline against the caller's
 * knowledge of the function's signature.
 */
export function decodeSingleU64Arg(argsBytes) {
    const dv = new DataView(argsBytes.buffer, argsBytes.byteOffset, argsBytes.byteLength);
    // Frame envelope: 4 bytes total_bytes + 4 bytes count = 8 bytes;
    // then per-value 4 bytes tag + 8 bytes u64 payload.
    // Skip envelope + tag; read u64.
    return dv.getBigUint64(12, true);
}

// ---- Router factories -------------------------------------------------
//
// Each factory returns a `(funcIdx, argBytes) => bytes` dispatch fn.
// funcIdx is the wit-source order of the interface's functions.

/**
 * `wasi:clocks/monotonic-clock` — now / resolution / subscribe-instant /
 * subscribe-duration. subscribe-* return `pollable` handles that
 * wasi:io/poll::poll would then await; workloads that touch pollables
 * meaningfully need a real impl (kept as throw).
 */
export function makeMonotonicClockRouter(_opts = {}) {
    const start = _hrtime.bigint();
    return (funcIdx, _args) => {
        switch (funcIdx) {
            case 0: return encodeFrame([{ tag: "u64", val: _hrtime.bigint() - start }]);          // now
            case 1: return encodeFrame([{ tag: "u64", val: 1n }]);                                 // resolution
            default: throw new Error(`monotonic-clock funcIdx=${funcIdx}: not implemented (pass opts.overrides["wasi:clocks/monotonic-clock@<v>"] to satisfy subscribe-*)`);
        }
    };
}

/**
 * `wasi:clocks/wall-clock` — now / resolution. now returns a record
 * `{ seconds: u64, nanoseconds: u32 }` matching wasi's datetime shape.
 */
export function makeWallClockRouter(_opts = {}) {
    return (funcIdx, _args) => {
        switch (funcIdx) {
            case 0: {  // now
                const ms = Date.now();
                return encodeFrame([{ tag: "record", fields: [
                    { name: "seconds",     value: { tag: "u64", val: BigInt(Math.floor(ms / 1000)) } },
                    { name: "nanoseconds", value: { tag: "u32", val: (ms % 1000) * 1_000_000 } },
                ]}]);
            }
            case 1: {  // resolution — same record shape, 1 ns
                return encodeFrame([{ tag: "record", fields: [
                    { name: "seconds",     value: { tag: "u64", val: 0n } },
                    { name: "nanoseconds", value: { tag: "u32", val: 1 } },
                ]}]);
            }
            default: throw new Error(`wall-clock funcIdx=${funcIdx}: not implemented`);
        }
    };
}

/**
 * `wasi:cli/environment` — get-environment / get-arguments / initial-cwd.
 * opts.env / opts.args / opts.initialCwd override the empty defaults.
 */
export function makeEnvironmentRouter(opts = {}) {
    const env = opts.env ?? [];  // Array<[string, string]>
    const args = opts.args ?? [];
    const cwd = opts.initialCwd ?? null;
    return (funcIdx, _args) => {
        switch (funcIdx) {
            case 0:  // get-environment -> list<tuple<string, string>>
                return encodeFrame([{ tag: "list", items: env.map(([k, v]) =>
                    ({ tag: "tuple", items: [{ tag: "string", val: k }, { tag: "string", val: v }] })
                ) }]);
            case 1:  // get-arguments -> list<string>
                return encodeFrame([{ tag: "list", items: args.map(a => ({ tag: "string", val: a })) }]);
            case 2:  // initial-cwd -> option<string>
                return encodeFrame([cwd == null
                    ? { tag: "option", some: false }
                    : { tag: "option", some: true, val: { tag: "string", val: cwd } }]);
            default: throw new Error(`cli/environment funcIdx=${funcIdx}: not implemented`);
        }
    };
}

/**
 * `wasi:cli/exit` — exit(status: result<_, _>). No return value.
 * By default, no-ops (the wasm keeps running); pass opts.onExit to
 * observe or call process.exit.
 */
export function makeExitRouter(opts = {}) {
    const onExit = opts.onExit ?? ((_status) => {});
    return (funcIdx, argBytes) => {
        switch (funcIdx) {
            case 0:  // exit(status: result<_, _>)
                // Decode the leading result tag: bytes 8-11 = tag; 22 = ok, 23 = err.
                if (argBytes && argBytes.length >= 12) {
                    const tag = new DataView(argBytes.buffer, argBytes.byteOffset).getUint32(8, true);
                    onExit(tag === 22 ? { tag: "ok" } : { tag: "err" });
                }
                return encodeFrame([]);
            default: throw new Error(`cli/exit funcIdx=${funcIdx}: not implemented`);
        }
    };
}

/**
 * `wasi:random/random` — get-random-bytes(u64) / get-random-u64.
 * Backed by node:crypto's CSPRNG.
 */
export function makeRandomRouter(_opts = {}) {
    return (funcIdx, argBytes) => {
        switch (funcIdx) {
            case 0: {  // get-random-bytes(len: u64) -> list<u8>
                const n = Number(decodeSingleU64Arg(argBytes));
                const buf = new Uint8Array(n);
                _randomFillSync(buf);
                return encodeFrame([{ tag: "list", items: buf }]);
            }
            case 1: {  // get-random-u64 -> u64
                const buf = new Uint8Array(8);
                _randomFillSync(buf);
                const val = new DataView(buf.buffer).getBigUint64(0, true);
                return encodeFrame([{ tag: "u64", val }]);
            }
            default: throw new Error(`random funcIdx=${funcIdx}: not implemented`);
        }
    };
}

/**
 * Register-but-throw router for interfaces the component declares but
 * (for the target workload) never calls. Keeps `instantiateWithImports`
 * happy while surfacing a clear error if the wasm ever DOES reach one.
 */
export function makeStubRouter(interfaceName) {
    return (funcIdx, _args) => {
        throw new Error(
            `${interfaceName} funcIdx=${funcIdx} called — not implemented; ` +
            `pass opts.overrides[${JSON.stringify(interfaceName)}] to registerStandardWasiP2Providers`);
    };
}

// ---- Top-level registration helper ------------------------------------

/**
 * Interfaces this module registers by default. Version-suffixed at
 * runtime from opts.version (default "0.2.12" — matches wasi-sdk 33).
 * Each entry is [suffix, funcCount, routerFactory | null].
 * `null` factory means "use makeStubRouter" (throw-on-call).
 */
const _DEFAULT_INTERFACES = [
    ["wasi:clocks/monotonic-clock", 4, makeMonotonicClockRouter],
    ["wasi:clocks/wall-clock",      2, makeWallClockRouter],
    ["wasi:cli/environment",        3, makeEnvironmentRouter],
    ["wasi:cli/exit",               1, makeExitRouter],
    ["wasi:random/random",          2, makeRandomRouter],
    // Register-but-throw for interfaces the target class of workload
    // typically declares but doesn't call. Overridable via opts.overrides.
    ["wasi:cli/stdin",              1, null],
    ["wasi:cli/stdout",             1, null],
    ["wasi:cli/stderr",             1, null],
    ["wasi:cli/terminal-input",    64, null],
    ["wasi:cli/terminal-output",   64, null],
    ["wasi:cli/terminal-stdin",     1, null],
    ["wasi:cli/terminal-stdout",    1, null],
    ["wasi:cli/terminal-stderr",    1, null],
    ["wasi:filesystem/types",      64, null],
    ["wasi:filesystem/preopens",    1, null],
    ["wasi:io/error",              64, null],
    ["wasi:io/streams",            64, null],
];

/**
 * Register every default wasi:preview2 interface on the given
 * runtime-guest driver, returning the `{interfaceName, providerHandle}`
 * list ready to be spread into `driver.instantiateWithImports(component, [...])`.
 *
 * @param {object} driver — a wasm-cm runtime-guest driver
 *   (from `bootRuntimeGuest(...)`). Must expose `registerHostProvider`
 *   and `registerRouter`.
 * @param {object} [opts]
 * @param {string} [opts.version="0.2.12"] — wasi:preview2 version
 *   suffix. Must match what the component imports; check via
 *   `wasm-tools component wit <path>`.
 * @param {Array<[string,string]>} [opts.env] — environment variables
 *   surfaced by `wasi:cli/environment.get-environment`.
 * @param {string[]} [opts.args] — arguments surfaced by
 *   `wasi:cli/environment.get-arguments`.
 * @param {string|null} [opts.initialCwd] — optional initial-cwd path.
 * @param {(status: {tag: "ok"|"err"}) => void} [opts.onExit] — callback
 *   fired when the guest calls `wasi:cli/exit.exit`. Default no-op.
 * @param {Object<string, (funcIdx: number, argBytes: Uint8Array) => Uint8Array>}
 *   [opts.overrides] — per-interface router overrides. Keyed by the
 *   fully-versioned interface name (e.g. `"wasi:filesystem/types@0.2.12"`).
 * @returns {Array<{interfaceName: string, providerHandle: number}>}
 */
export function registerStandardWasiP2Providers(driver, opts = {}) {
    if (!driver || typeof driver.registerHostProvider !== "function"
                 || typeof driver.registerRouter !== "function") {
        throw new TypeError("registerStandardWasiP2Providers: driver must have .registerHostProvider(name, funcCount) + .registerRouter(handle, cb)");
    }
    const version = opts.version ?? "0.2.12";
    const overrides = opts.overrides ?? {};
    const debug = !!opts.debug;
    const provs = [];
    for (const [prefix, funcCount, factory] of _DEFAULT_INTERFACES) {
        const iface = `${prefix}@${version}`;
        const baseRouter = overrides[iface] ?? (factory ? factory(opts) : makeStubRouter(iface));
        const router = debug ? (funcIdx, args) => {
            const out = baseRouter(funcIdx, args);
            const hex = Array.from(out.slice(0, 32)).map(b => b.toString(16).padStart(2, "0")).join(" ");
            console.error(`[wasi-p2 debug] ${iface} funcIdx=${funcIdx} -> ${out.length} bytes: ${hex}`);
            return out;
        } : baseRouter;
        const handle = driver.registerHostProvider(iface, funcCount);
        driver.registerRouter(handle, router);
        provs.push({ interfaceName: iface, providerHandle: handle });
    }
    return provs;
}

/**
 * Small helper for the "just register stubs that throw" case — useful
 * when a component declares extra wasi interfaces this module doesn't
 * cover by default (e.g. `wasi:sockets/*` for network-touching guests).
 * The caller passes a list of `[iface, funcCount]` pairs.
 */
export function registerWasiStubs(driver, ifaces) {
    const provs = [];
    for (const [iface, funcCount] of ifaces) {
        const handle = driver.registerHostProvider(iface, funcCount);
        driver.registerRouter(handle, makeStubRouter(iface));
        provs.push({ interfaceName: iface, providerHandle: handle });
    }
    return provs;
}
