// Browser-side satisfier for `host:llama-runtime/runtime@0.1.0`.
//
// Slice-5d browser lane. Mirrors `web/src/runtime/onnx-runtime-impl.js`:
// one backend interface + one router builder + a session-handle
// side table. Composed wasms exporting tegmentum:ai/text-generation
// that were built via
// `scripts/build-text-generation-component-llama.sh` reach the same
// WIT surface here as they do on the native lane through
// `cognition-llama-runtime-host`.
//
// # Two backends
//
//   * `MockLlamaBackend` (shipped) — returns synthetic tokens so
//     the routing + frame codec + session-handle plumbing exercises
//     end-to-end without a real llama.cpp-wasm bundle on disk.
//     Same pattern the Rust `MockBackend` uses at slice 5b/5c.
//
//   * `WebGpuLlamaBackend` (documented; not implemented) — swaps
//     the synthetic tokens for a real llama.cpp-wasm-webgpu run.
//     The bundle isn't packaged here; a downstream ship adds it
//     via `crates/text-generation-webgpu-wasm/` (mirrors piper's
//     ONNX-WASM lane) + points this backend at the bundle's
//     load/generate/embed entry points.
//
// # WIT interface — three verbs
//
//   0: session.load(model-bytes) → result<session, runtime-error>
//   1: session.generate(prompt, sampling-options) → result<list<event>, runtime-error>
//   2: session.embed(text) → result<list<f32>, runtime-error>
//
// Wire ordering matches the WIT-declared order (`wasm-tools
// print` on any composed guest that imports the interface).

import { decodeFrame, encodeFrame, val } from './codec.js';

// ── Session handle table ───────────────────────────────────────

const _sessionInstances = new Map();
let _sessionSeq = 1;

function _mintSessionHandle(instance) {
    const h = _sessionSeq++;
    _sessionInstances.set(h, instance);
    return h;
}

function _resolveSession(handle) {
    const inst = _sessionInstances.get(handle >>> 0);
    if (!inst) {
        throw new Error(`host:llama-runtime: unknown session handle ${handle}`);
    }
    return inst;
}

// ── Runtime-error variant ──────────────────────────────────────

// Wire order MUST match `host:llama-runtime/runtime.runtime-error`
// in wit/deps/host-llama-runtime/llama-runtime.wit:
//   0 invalid-model / 1 invalid-input / 2 execution-failed /
//   3 unsupported  / 4 internal-error.
function runtimeErrVariant(caseName, caseIndex, message) {
    return val.variant(caseName, caseIndex, val.string(message));
}

const RUNTIME_ERR_CASE_NAMES = [
    'invalid-model',
    'invalid-input',
    'execution-failed',
    'unsupported',
    'internal-error',
];
const RUNTIME_ERR_CASE_INDEX = Object.fromEntries(
    RUNTIME_ERR_CASE_NAMES.map((n, i) => [n, i]),
);

function runtimeErrFromTaggedResult(tagged) {
    // Backend returns {tag, val} where tag is one of the case
    // names. Fall back to internal-error for anything unknown.
    const idx = tagged.tag in RUNTIME_ERR_CASE_INDEX
        ? RUNTIME_ERR_CASE_INDEX[tagged.tag]
        : 4;
    const name = tagged.tag in RUNTIME_ERR_CASE_INDEX
        ? tagged.tag
        : 'internal-error';
    return runtimeErrVariant(name, idx, String(tagged.val ?? ''));
}

// ── Sampling-options + event + stop-reason wire helpers ────────

// Decode the guest-side `sampling-options` record into a plain
// JS object with idiomatic field names. Every field is
// `option<T>` at the WIT layer; a caller that omits everything
// gets `{}` (backends default).
function decodeSamplingOptions(recordVal) {
    const record = Array.isArray(recordVal?.val) ? recordVal.val : [];
    const out = {};
    for (const [k, v] of record) {
        const inner = v?.val;
        if (inner == null) continue;
        // stop-sequences is list<string>, not option<...>.
        if (k === 'stop-sequences') {
            out.stopSequences = Array.isArray(inner)
                ? inner.map((item) => String(item?.val ?? ''))
                : [];
            continue;
        }
        // Other fields are option<T> — decoded as either
        // `{tag:'option', val: T | null}` or the raw value.
        const primitive = typeof inner === 'object' && 'val' in inner
            ? inner.val
            : inner;
        switch (k) {
            case 'max-tokens': out.maxTokens = Number(primitive); break;
            case 'temperature': out.temperature = Number(primitive); break;
            case 'top-p': out.topP = Number(primitive); break;
            case 'top-k': out.topK = Number(primitive); break;
            case 'seed': out.seed = typeof primitive === 'bigint' ? primitive : BigInt(primitive); break;
        }
    }
    return out;
}

const STOP_REASON_ORDER = ['stop-token', 'max-tokens', 'cancelled', 'out-of-cache'];

function encodeEnum(caseName, caseIndex) {
    // val.* has no `enum` constructor — build the shape the
    // codec's TAG_ENUM encoder reads (`{tag:'enum', val:
    // {case, caseIndex}}`) inline.
    return { tag: 'enum', val: { case: caseName, caseIndex } };
}

function encodeEvent(ev) {
    // ev is `{tag: 'token', val: string}` OR `{tag: 'done', val: 'stop-token'|...}`
    // OR `{tag: 'error', val: string}`.
    switch (ev.tag) {
        case 'token':
            return val.variant('token', 0, val.string(String(ev.val ?? '')));
        case 'done': {
            const reasonName = String(ev.val ?? 'stop-token');
            const reasonIdx = Math.max(STOP_REASON_ORDER.indexOf(reasonName), 0);
            return val.variant('done', 1, encodeEnum(reasonName, reasonIdx));
        }
        case 'error':
            return val.variant('error', 2, val.string(String(ev.val ?? '')));
        default:
            throw new Error(`host:llama-runtime: unknown event tag ${ev.tag}`);
    }
}

// ── Backend interface docs ────────────────────────────────────

/**
 * Backend interface a caller implements to satisfy
 * host:llama-runtime. Every method returns a `{tag, val}` shape
 * mirroring the Rust `Result<T, RuntimeError>` — `ok` on success,
 * one of the RUNTIME_ERR_CASE_NAMES tags on failure.
 *
 * @typedef {object} HostLlamaRuntimeBackend
 * @property {(modelBytes: Uint8Array) => Promise<{tag: 'ok', val: any} | {tag: string, val: string}> | {tag: string, val: any}} loadSession
 * @property {(session: any, prompt: string, options: object) => Promise<{tag: 'ok', val: Array<{tag: string, val: any}>} | {tag: string, val: string}>} generate
 * @property {(session: any, text: string) => Promise<{tag: 'ok', val: Float32Array | number[]} | {tag: string, val: string}>} embed
 */

// ── MockBackend — synthetic-token backend for smoke tests ─────

/**
 * Deterministic mock backend that returns synthetic token events
 * — 5 fixed tokens then a `done(stop-token)`. Useful for
 * exercising the router + codec + session-handle plumbing before
 * a real llama.cpp-wasm-webgpu bundle is wired.
 *
 * Same shape as the Rust-side `MockBackend` slice 5b ships in
 * `cognition-text-generation-component/src/lib.rs`.
 */
export class MockLlamaBackend {
    async loadSession(modelBytes) {
        if (!modelBytes || modelBytes.length < 4) {
            return { tag: 'invalid-model', val: 'model bytes empty or too short' };
        }
        const magic = String.fromCharCode(
            modelBytes[0], modelBytes[1], modelBytes[2], modelBytes[3],
        );
        // GGUF magic check for realism. Not strictly required for
        // the mock, but lets tests catch "wrong bytes were routed".
        if (magic !== 'GGUF' && modelBytes.length < 24) {
            return { tag: 'invalid-model', val: `bytes not GGUF (magic=${magic}), and too short for a stub load` };
        }
        return {
            tag: 'ok',
            val: {
                // Session state: prompt count is a debug proxy.
                promptCount: 0,
                bytesLoaded: modelBytes.length,
            },
        };
    }

    async generate(session, prompt, options) {
        session.promptCount += 1;
        const cap = Math.min(Math.max(1, options.maxTokens ?? 5), 8);
        const tokens = [];
        for (let i = 0; i < cap; i += 1) {
            tokens.push({ tag: 'token', val: `mock${i} ` });
        }
        tokens.push({ tag: 'done', val: 'stop-token' });
        return { tag: 'ok', val: tokens };
    }

    async embed(session, text) {
        // Deterministic per-string 8-dim embedding — enough for
        // dimension tests, not enough for meaningful similarity.
        const out = new Float32Array(8);
        let h = 0;
        for (let i = 0; i < text.length; i += 1) {
            h = (h * 31 + text.charCodeAt(i)) & 0xFFFFFFFF;
        }
        for (let i = 0; i < 8; i += 1) {
            out[i] = ((h >>> (i * 4)) & 0xF) / 15.0;
        }
        return { tag: 'ok', val: out };
    }
}

// ── WebGpuLlamaBackend — real llama.cpp-wasm-webgpu backend stub ───────

/**
 * Documented shape for a real llama.cpp-wasm-webgpu backend
 * that swaps MockLlamaBackend at slice-5d completion. Each
 * method throws "not yet wired" until the actual bundle
 * (`llama.cpp-wasm` compiled with `--use-webgpu`, or the
 * transformers.js `@xenova/transformers` WebGPU backend) is
 * imported + threaded through.
 *
 * # What the completion step ships
 *
 * A companion `crates/text-generation-webgpu-wasm/` crate
 * (mirrors piper's `crates/inference-provider-ort/` for the
 * ONNX-WASM lane) that:
 *   1. Vendors the llama.cpp-wasm-webgpu build.
 *   2. Exposes JS entry points for load + generate + embed.
 *   3. Ships a compiled `dist/llama-runtime.webgpu.wasm` the
 *      browser bundler picks up.
 *
 * This class then imports that bundle + wires `loadSession`
 * to `wasm.load(bytes)`, `generate` to `wasm.generate(prompt,
 * opts)` with an event-stream adapter, and `embed` to
 * `wasm.embed(text)`.
 *
 * # Why ship the stub now
 *
 * Same reason MockLlamaBackend + the slice-5b Rust MockBackend
 * ship separately: consumers can wire against the shape today
 * + swap in the real backend when the bundle lands, without
 * needing to reach into router internals. Compare
 * `cognition-text-generation-component` slice 5b — WIT +
 * mirror trait + MockBackend shipped before slice 5d wired the
 * real LlamaCppBackend.
 *
 * @typedef {import('./llama-runtime-impl.js').HostLlamaRuntimeBackend} HostLlamaRuntimeBackend
 * @implements {HostLlamaRuntimeBackend}
 */
export class WebGpuLlamaBackend {
    /**
     * @param {object} [options]
     * @param {any} [options.wasm]  — the imported llama-runtime-webgpu wasm module
     *                                (from a future `@tegmentum/llama-runtime-webgpu` package)
     * @param {number} [options.contextSize]  — context size at load time
     */
    constructor(options = {}) {
        this._wasm = options.wasm ?? null;
        this._contextSize = options.contextSize ?? 2048;
    }

    async loadSession(modelBytes) {
        if (!this._wasm) {
            return {
                tag: 'unsupported',
                val: 'WebGpuLlamaBackend: no wasm bundle wired — pass options.wasm at construction. See crates/text-generation-webgpu-wasm/ (queued) for the bundle build.',
            };
        }
        try {
            const handle = await this._wasm.load(modelBytes, {
                contextSize: this._contextSize,
            });
            return { tag: 'ok', val: handle };
        } catch (e) {
            return {
                tag: 'invalid-model',
                val: `WebGpuLlamaBackend.load: ${e && e.message ? e.message : String(e)}`,
            };
        }
    }

    async generate(session, prompt, options) {
        if (!this._wasm) {
            return {
                tag: 'unsupported',
                val: 'WebGpuLlamaBackend: no wasm bundle wired',
            };
        }
        try {
            const events = [];
            const stream = await this._wasm.generate(session, prompt, {
                maxTokens: options.maxTokens ?? 128,
                temperature: options.temperature ?? 1.0,
                topP: options.topP ?? 1.0,
                topK: options.topK ?? 0,
                seed: options.seed,
                stopSequences: options.stopSequences ?? [],
            });
            // Wasm bundle returns an async iterable of
            // {kind: 'token'|'done'|'error', value}. Translate
            // to the router's {tag, val} shape.
            for await (const ev of stream) {
                if (ev.kind === 'token') {
                    events.push({ tag: 'token', val: String(ev.value ?? '') });
                } else if (ev.kind === 'done') {
                    events.push({ tag: 'done', val: String(ev.value ?? 'stop-token') });
                    break;
                } else {
                    events.push({ tag: 'error', val: String(ev.value ?? '') });
                    break;
                }
            }
            // Guarantee a terminator so the router's event
            // encoder always sees a done.
            if (!events.some((e) => e.tag === 'done' || e.tag === 'error')) {
                events.push({ tag: 'done', val: 'stop-token' });
            }
            return { tag: 'ok', val: events };
        } catch (e) {
            return {
                tag: 'execution-failed',
                val: `WebGpuLlamaBackend.generate: ${e && e.message ? e.message : String(e)}`,
            };
        }
    }

    async embed(session, text) {
        if (!this._wasm) {
            return {
                tag: 'unsupported',
                val: 'WebGpuLlamaBackend: no wasm bundle wired',
            };
        }
        try {
            const vec = await this._wasm.embed(session, text);
            return { tag: 'ok', val: vec };
        } catch (e) {
            return {
                tag: 'execution-failed',
                val: `WebGpuLlamaBackend.embed: ${e && e.message ? e.message : String(e)}`,
            };
        }
    }
}

// ── Router builder ────────────────────────────────────────────

const NAMES = ['session.load', 'session.generate', 'session.embed'];

/**
 * Build a wit-router closure that satisfies
 * `host:llama-runtime/runtime@0.1.0`. Wire the returned router
 * via `boot.driver.registerRouter(handle, router)` on a wasmos
 * runtime-guest boot.
 *
 * @param {HostLlamaRuntimeBackend} backend
 */
export function makeLlamaRuntimeRouter(backend) {
    const TRACE = typeof process !== 'undefined' && process.env && process.env.RUNTIME_TRACE === '1';
    return (funcIdx, argsFrame) => {
        const args = decodeFrame(argsFrame);
        if (TRACE) {
            // eslint-disable-next-line no-console
            console.error(`[llama-rt] ${funcIdx} ${NAMES[funcIdx] ?? '?'} (arg-frame ${argsFrame.length} B)`);
        }
        switch (funcIdx) {
            case 0: {
                // session.load(model-bytes) → result<session, runtime-error>
                const modelBytes = coerceListU8(args[0]?.val);
                return (async () => {
                    try {
                        const res = await backend.loadSession(modelBytes);
                        if (res.tag === 'ok') {
                            const handle = _mintSessionHandle(res.val);
                            return encodeFrame([val.ok(val.own(handle))]);
                        }
                        return encodeFrame([val.err(runtimeErrFromTaggedResult(res))]);
                    } catch (e) {
                        return encodeFrame([val.err(runtimeErrVariant(
                            'invalid-model', 0,
                            e && e.message ? e.message : String(e),
                        ))]);
                    }
                })();
            }
            case 1: {
                // session.generate(prompt, sampling-options) → result<list<event>, runtime-error>
                const self = args[0]?.val;
                const prompt = String(args[1]?.val ?? '');
                const options = decodeSamplingOptions(args[2]);
                return (async () => {
                    try {
                        const inst = _resolveSession(self);
                        const res = await backend.generate(inst, prompt, options);
                        if (res.tag !== 'ok') {
                            return encodeFrame([val.err(runtimeErrFromTaggedResult(res))]);
                        }
                        const events = Array.isArray(res.val) ? res.val : [];
                        return encodeFrame([val.ok(val.list(events.map(encodeEvent)))]);
                    } catch (e) {
                        return encodeFrame([val.err(runtimeErrVariant(
                            'execution-failed', 2,
                            e && e.message ? e.message : String(e),
                        ))]);
                    }
                })();
            }
            case 2: {
                // session.embed(text) → result<list<f32>, runtime-error>
                const self = args[0]?.val;
                const text = String(args[1]?.val ?? '');
                return (async () => {
                    try {
                        const inst = _resolveSession(self);
                        const res = await backend.embed(inst, text);
                        if (res.tag !== 'ok') {
                            return encodeFrame([val.err(runtimeErrFromTaggedResult(res))]);
                        }
                        const vec = res.val instanceof Float32Array
                            ? Array.from(res.val)
                            : (Array.isArray(res.val) ? res.val : []);
                        return encodeFrame([val.ok(val.list(vec.map((f) => val.f32(Number(f)))))]);
                    } catch (e) {
                        return encodeFrame([val.err(runtimeErrVariant(
                            'execution-failed', 2,
                            e && e.message ? e.message : String(e),
                        ))]);
                    }
                })();
            }
            default:
                throw new Error(`host:llama-runtime/runtime@0.1.0: no function at slot ${funcIdx}`);
        }
    };
}

/** Number of funcs the router dispatches — three, matching WIT
 * declared order. Callers registering the router hand this to
 * the wasmos runtime-guest so it knows the func-count of the
 * imported interface. */
export const LLAMA_RUNTIME_NUM_FUNCS = 3;

/** Canonical interface name the composed guest imports and this
 * router registers under. */
export const LLAMA_RUNTIME_INTERFACE = 'host:llama-runtime/runtime@0.1.0';

// ── list<u8> coercion — shared with the other adopt-mode router
//    modules. Duplicated intentionally so this file has no runtime
//    dep on speech.js's non-exported helper of the same name.
function coerceListU8(payload) {
    if (payload == null) return new Uint8Array(0);
    if (payload instanceof Uint8Array) return payload;
    if (Array.isArray(payload)) {
        const out = new Uint8Array(payload.length);
        for (let i = 0; i < payload.length; i += 1) {
            const item = payload[i];
            const n = typeof item === 'number' ? item : (item?.val ?? 0);
            out[i] = n & 0xff;
        }
        return out;
    }
    return new Uint8Array(0);
}
