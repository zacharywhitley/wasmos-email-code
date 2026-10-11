// Option E Phase 2ℓ.4 — host:onnx-runtime outer boundary bench driver.
//
// Sibling of `bench-runtime-wasi-nn-ort-transpile.mjs` (the WebGPU-outer
// path that traps under Gap D). This driver loads a DIFFERENT composed
// artifact: `wasi-nn-ort-smoke.runtime.hostboundary.transpiled.mjs`,
// produced by `scripts/compose-runtime-ort-hostboundary.sh` +
// `scripts/transpile-runtime-ort-hostboundary.sh`. Its outer boundary is
// `host:onnx-runtime/runtime@0.1.0` + `wasip2:host/primitives@0.1.0` —
// NOT `browser:webgpu`. That routes AROUND the Gap D p1-adapter trap
// (which sat inside the ORT-wasm producer's fd/State init) and lets
// the guest actually complete inference.
//
// ORT execution lives in `onnxruntime-node` (native CPU), wired via
// `web/src/runtime/onnx-runtime-host.js` (Phase 2ℓ.3 landing). Under
// `--async-imports=host:onnx-runtime/runtime@0.1.0`, the transpile
// emitter installs JSPI wraps on each session method — so
// `session.run`'s Promise return is suspended for correctly.
//
// # What this driver measures
//
//   * `compile_ms`       — `import()` cost of the transpile module
//   * `instantiate_ms`   — chain-instantiate cost
//   * `inference_ms`     — guest-timed INFERENCE_MS stdout marker
//                          (encompasses graph::load + init + compute
//                          inside the smoke; the compute itself is
//                          the dominant term)
//   * `wall_ms`          — total wall time of the driver run
//   * `argmax`           — must be 470 on the MobileNetV2 ramp fixture
//
// # Difference from the WebGPU-outer sibling
//
// The WebGPU-outer driver stubbed WebGPU + relied on the ORT-wasm
// producer inside the composition. This driver has NO WebGPU wiring —
// the transpile output has no browser:webgpu imports — and hands the
// `host:onnx-runtime/runtime@0.1.0` bag directly to `instantiate()`.

import { readFile, stat } from 'node:fs/promises';
import * as fs from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public/runtime');

const ORT_WASM_ROOT = process.env.ORT_WASM_ROOT
    || '/Users/zacharywhitley/git/onnxruntime-wasm';
const FIXTURE_DIR = resolve(ORT_WASM_ROOT, 'tests/fixtures');

const TRANSPILED_NAME = 'wasi-nn-ort-smoke.runtime.hostboundary.transpiled.mjs';
const EXPECTED_ARGMAX = 470;

// Virtual paths inside the guest's `/models` preopen mount. The smoke
// consumer takes these via argv[0], argv[1] (see its lib.rs run()
// impl — argv indices are 0-based after the componentised wasi:cli
// runtime stripped the binary name).
const MODEL_VIRTUAL_PATH = '/models/mobilenetv2.ort';
const INPUT_VIRTUAL_PATH = '/models/mobilenetv2_sample.bin';

async function exists(p) {
    try { await stat(p); return true; } catch { return false; }
}

/// Locate `onnxruntime-node`. Cognition does not carry it as a `web/`
/// dep (avoids the ~100 MB native footprint on every install); the
/// bench walks a set of candidate absolute install paths on this host.
async function resolveOnnxRuntimeNode() {
    const { CANDIDATE_ONNX_RUNTIME_NODE_PATHS } = await import(
        new URL('../src/runtime/onnx-runtime-host.js', import.meta.url),
    );
    for (const candidate of CANDIDATE_ONNX_RUNTIME_NODE_PATHS) {
        if (await exists(candidate)) return candidate;
    }
    return null;
}

async function prereqsMet() {
    const need = [
        resolve(FIXTURE_DIR, 'mobilenetv2.ort'),
        resolve(FIXTURE_DIR, 'mobilenetv2_sample.bin'),
        resolve(PUBLIC_ROOT, TRANSPILED_NAME),
    ];
    for (const p of need) {
        if (!(await exists(p))) return { ok: false, missing: p };
    }
    if (typeof WebAssembly.Suspending !== 'function'
        || typeof WebAssembly.promising !== 'function') {
        return { ok: false, missing: 'WebAssembly.Suspending / WebAssembly.promising (JSPI); need Node 22+ with --experimental-wasm-jspi or Node 26+' };
    }
    const ortPath = await resolveOnnxRuntimeNode();
    if (!ortPath) {
        return {
            ok: false,
            missing: `onnxruntime-node not found at any candidate path (edit web/src/runtime/onnx-runtime-host.js::CANDIDATE_ONNX_RUNTIME_NODE_PATHS or install via npm)`,
        };
    }
    return { ok: true, ortPath };
}

/// Build the `wasip2:host/primitives@0.1.0` imports bag. Structurally
/// identical to the sibling WebGPU-outer driver's bag — the smoke
/// consumer, wasi-rs shim stack, and terminal-null-shim all consume
/// the same underlying primitives regardless of which ORT backend the
/// outer boundary hands off to.
function makePrimitivesBag(fsProvider, argv, stdoutSink) {
    const bag = {};

    // --- stdio ---
    bag['stream-stdin-read'] = (_maxLen) => ({ tag: 'ok', val: new Uint8Array(0) });
    bag['stream-stdout-write'] = (bytes) => {
        stdoutSink.push(Buffer.from(bytes));
        return { tag: 'ok', val: bytes.length >>> 0 };
    };
    bag['stream-stderr-write'] = (bytes) => {
        process.stderr.write(Buffer.from(bytes));
        return { tag: 'ok', val: bytes.length >>> 0 };
    };

    // --- args / env ---
    bag['args-count'] = () => argv.length;
    bag['args-get'] = (index) => {
        if (index < 0 || index >= argv.length) {
            throw new Error(`args-get(${index}) out of range (argv len ${argv.length})`);
        }
        return argv[index];
    };
    bag['env-count'] = () => 0;
    bag['env-get-at'] = (_index) => ['', ''];

    // --- proc-exit ---
    bag['proc-exit'] = (status) => {
        if (status !== 0) throw new Error(`guest proc-exit(${status})`);
    };

    // --- clocks ---
    bag['clock-monotonic-now-ns'] = () => BigInt(Math.floor(performance.now() * 1e6));
    bag['clock-wall-now-ns'] = () => BigInt(Date.now()) * 1000000n;
    bag['clock-monotonic-resolution-ns'] = () => 1000n;

    // --- random ---
    bag['random-get-bytes'] = (len) => {
        const n = Number(len);
        const out = new Uint8Array(n);
        if (globalThis.crypto?.getRandomValues) {
            let off = 0;
            while (off < n) {
                const chunk = Math.min(65536, n - off);
                globalThis.crypto.getRandomValues(out.subarray(off, off + chunk));
                off += chunk;
            }
        } else {
            for (let i = 0; i < n; i++) out[i] = Math.floor(Math.random() * 256);
        }
        return out;
    };

    // --- fs ---
    bag['fs-preopen-count'] = () => fsProvider.preopenCount();
    bag['fs-preopen-name'] = (index) => fsProvider.preopenName(index);
    bag['fs-open'] = (dir, path, flags) => {
        try {
            const fd = fsProvider.fsOpen(dir, path, flags);
            if (process.env.BENCH_DEBUG) console.error(`[DBG] fs-open(dir=${dir}, path=${JSON.stringify(path)}, flags=${flags}) → fd=${fd}`);
            return { tag: 'ok', val: fd >>> 0 };
        } catch (e) {
            if (process.env.BENCH_DEBUG) console.error(`[DBG] fs-open THREW: ${e.message}`);
            return mapHostError(e);
        }
    };
    bag['fs-close'] = (fd) => {
        try {
            fsProvider.fsClose(fd);
            return { tag: 'ok', val: undefined };
        } catch (e) {
            return mapHostError(e);
        }
    };
    bag['fs-read'] = (fd, maxLen) => {
        try {
            return { tag: 'ok', val: fsProvider.fsRead(fd, maxLen) };
        } catch (e) {
            return mapHostError(e);
        }
    };
    // Phase 2ℓ.11: wasi-rs commits 0b84d72 / 1459361 route Descriptor::read
    // through fs-pread for all offsets (including 0). Without an fs-pread
    // wiring the shim returns Err(Io) → smoke panics on first std::fs::read.
    bag['fs-pread'] = (fd, offset, maxLen) => {
        try {
            const val = fsProvider.fsPread(fd, offset, maxLen);
            if (process.env.BENCH_DEBUG) console.error(`[DBG] fs-pread(fd=${fd}, offset=${offset}, maxLen=${maxLen}) → ${val.length} bytes`);
            return { tag: 'ok', val };
        } catch (e) {
            if (process.env.BENCH_DEBUG) console.error(`[DBG] fs-pread(fd=${fd}, offset=${offset}, maxLen=${maxLen}) THREW: ${e.message}`);
            return mapHostError(e);
        }
    };
    bag['fs-pwrite'] = (_fd, _offset, _bytes) =>
        ({ tag: 'err', val: { tag: 'permission-denied' } });
    bag['fs-write'] = (_fd, _bytes) =>
        ({ tag: 'err', val: { tag: 'permission-denied' } });
    bag['fs-stat'] = (fd) => {
        try {
            const s = fsProvider.fsStat(fd);
            const kindTags = ['regular-file', 'directory', 'symlink', 'other'];
            return {
                tag: 'ok',
                val: {
                    kind: { tag: kindTags[s.kind] ?? 'other' },
                    // wit-js-bindgen reads JS-camelCase field names when
                    // lowering records; WIT `size-bytes` becomes JS
                    // `sizeBytes`. Previous 'size-bytes' spelling made
                    // the field read back as undefined → BigInt(undefined)
                    // throw. See Phase 2ℓ.11 landing doc §7.
                    sizeBytes: BigInt(s.sizeBytes ?? 0),
                    mtimeNs: BigInt(s.mtimeNs ?? 0),
                },
            };
        } catch (e) {
            return mapHostError(e);
        }
    };

    return bag;
}

function mapHostError(e) {
    const msg = e && e.message ? String(e.message) : String(e);
    if (/not.?found|ENOENT/i.test(msg)) return { tag: 'err', val: { tag: 'not-found' } };
    if (/permission|EACCES/i.test(msg)) return { tag: 'err', val: { tag: 'permission-denied' } };
    if (/invalid|EINVAL/i.test(msg)) return { tag: 'err', val: { tag: 'invalid-argument' } };
    return { tag: 'err', val: { tag: 'internal', val: msg } };
}

/// Reach through the transpile output's non-enumerable `_instances`
/// escape hatch to the raw wasm `wasi:cli/run@0.2.3#run` export,
/// wrap with `WebAssembly.promising`, and return the resulting
/// awaitable. wit-js-bindgen's Phase 1.5 auto-async-export-wrapping
/// isn't landed yet, so exports whose call graph crosses a JSPI
/// import boundary trap when invoked via the sync JS wrapper — the
/// promising wrap is the workaround.
function locatePromisingRunExport(inst) {
    const instances = inst._instances;
    if (!Array.isArray(instances)) return null;
    for (let i = 0; i < instances.length; i++) {
        const ex = instances[i];
        if (!ex || typeof ex !== 'object') continue;
        const fn = ex['wasi:cli/run@0.2.3#run'];
        if (typeof fn !== 'function') continue;
        try {
            const promisingFn = WebAssembly.promising(fn);
            const memory = ex.memory ?? ex['memory'];
            return { promisingFn, memory, instanceIdx: i };
        } catch { /* not raw wasm */ }
    }
    return null;
}

/// Parse the smoke's stdout marker lines.
function parseStdoutMarkers(stdoutBuf) {
    const text = Buffer.concat(stdoutBuf).toString('utf8');
    const out = { inferenceMs: NaN, samples: 0, argmax: -1, argmaxValue: NaN };
    const m1 = text.match(/^INFERENCE_MS=([-\d.eE+]+)$/m);
    if (m1) out.inferenceMs = parseFloat(m1[1]);
    const m2 = text.match(/^SAMPLES=(\d+)$/m);
    if (m2) out.samples = parseInt(m2[1], 10);
    const m3 = text.match(/^ARGMAX=(\d+)$/m);
    if (m3) out.argmax = parseInt(m3[1], 10);
    const m4 = text.match(/^ARGMAX_VALUE=([-\d.eE+]+)$/m);
    if (m4) out.argmaxValue = parseFloat(m4[1]);
    return { markers: out, text };
}

async function main() {
    const wallT0 = performance.now();

    const pre = await prereqsMet();
    if (!pre.ok) {
        console.error(`SKIP bench-runtime-wasi-nn-ort-hostboundary: missing prereq: ${pre.missing}`);
        process.exit(0);
    }

    if (!globalThis.crypto) {
        globalThis.crypto = (await import('node:crypto')).webcrypto;
    }

    // ── Pre-warm the ORT host with the MobileNetV2 model bytes. The
    //    guest's session::load call is SYNC in WIT; onnxruntime-node's
    //    session.create() is async. Pre-warming outside the wasm call
    //    chain bridges the two — session::load then returns a
    //    fingerprint-keyed cache hit synchronously.
    const modelBytes = new Uint8Array(
        await readFile(resolve(FIXTURE_DIR, 'mobilenetv2.ort')),
    );
    const { createOnnxRuntimeHost } = await import(
        new URL('../src/runtime/onnx-runtime-host.js', import.meta.url),
    );
    const preWarmT0 = performance.now();
    const ortHost = await createOnnxRuntimeHost({
        moduleId: pre.ortPath,
        preWarmed: [{ bytes: modelBytes }],
    });
    const preWarmMs = performance.now() - preWarmT0;

    // ── FS provider mounts the fixture directory at /models — same
    //    virtual path the smoke's argv references.
    const { createNodeFsProviderFromModule } = await import(
        new URL('../src/runtime/wasi-fs-impl.js', import.meta.url),
    );
    const fsProvider = createNodeFsProviderFromModule(fs, [
        { virtualPath: '/models', hostPath: FIXTURE_DIR },
    ]);

    const stdoutSink = [];
    const argv = [MODEL_VIRTUAL_PATH, INPUT_VIRTUAL_PATH];
    const primitivesBag = makePrimitivesBag(fsProvider, argv, stdoutSink);

    // V16 (Phase 2ℓ.18) — wit-js-bindgen emits class-based bindings
    // for WIT `resource session`: `Session.load(bytes)` for [static],
    // `_self.inputNames()` / `_self.run(inputs)` for [method]. The
    // `ortHost.impl` object exposes the flat `[static]session.load` /
    // `[method]session.run` shape (wac-plug JS convention). Adapt via
    // a small `Session` class the transpiled binding can invoke.
    //
    // V19 (Phase 2ℓ.21) — `Session.load` MUST return the ok arm with a
    // Session INSTANCE (not the raw handle number the flat impl
    // returns). The transpile's `_lower_anon13` stores `v.val` verbatim
    // into `_ht_...session.get(handle)`, and later `_bag[1]` does
    // `_self.inputNames()` — that only dispatches when `_self` is a
    // Session instance whose method proxies to the flat impl. Wrapping
    // the returned handle in `new Session(handle)` closes the gap.
    class Session {
        constructor(handle) {
            this._handle = handle;
        }
        static async load(modelBytes) {
            const r = await ortHost.impl['[static]session.load'](modelBytes);
            if (r && r.tag === 'ok') {
                return { tag: 'ok', val: new Session(r.val) };
            }
            return r;
        }
        inputNames() {
            return ortHost.impl['[method]session.input-names'](this._handle);
        }
        outputNames() {
            return ortHost.impl['[method]session.output-names'](this._handle);
        }
        async run(inputs) {
            return ortHost.impl['[method]session.run'](this._handle, inputs);
        }
    }
    const ortHostClassBag = {
        Session,
        // Retain the flat keys so any older code paths still work.
        ...ortHost.impl,
    };

    const imports = {
        'wasip2:host/primitives@0.1.0': primitivesBag,
        'host:onnx-runtime/runtime@0.1.0': ortHostClassBag,
    };

    // ── Load + instantiate ─────────────────────────────────────────
    const compileT0 = performance.now();
    const mod = await import(
        new URL(`../public/runtime/${TRANSPILED_NAME}`, import.meta.url).href
    );
    const compileMs = performance.now() - compileT0;

    const instantiateT0 = performance.now();
    const inst = await mod.instantiate(imports);
    const instantiateMs = performance.now() - instantiateT0;

    // ── Reach + promising-wrap the wasi:cli/run.run() export ───────
    const runExport = locatePromisingRunExport(inst);
    const promisingReachable = !!runExport;

    let inferenceMs = NaN;
    let argmax = -1;
    let argmaxValue = NaN;
    let sampleCount = 0;
    let outcome = 'not-attempted';
    let outcomeDetail = '';

    if (!runExport) {
        outcome = 'no-promising-export';
        outcomeDetail = 'wasi:cli/run@0.2.3#run not found in _instances';
    } else {
        try {
            const inferT0 = performance.now();
            const retPtr = await runExport.promisingFn();
            inferenceMs = performance.now() - inferT0;

            // 1-byte discriminant at retPtr — 0=Ok, 1=Err.
            let disc = -1;
            if (runExport.memory && Number.isFinite(Number(retPtr))) {
                const view = new Uint8Array(runExport.memory.buffer);
                disc = view[Number(retPtr) >>> 0];
            }

            const { markers, text: stdoutText } = parseStdoutMarkers(stdoutSink);
            argmax = markers.argmax;
            argmaxValue = markers.argmaxValue;
            sampleCount = markers.samples;
            // Prefer the guest-timed INFERENCE_MS — it's cleaner than
            // our promisingFn() wall time (which includes JSPI
            // suspend/resume overhead + wasi-libc ctor init on first
            // call).
            if (Number.isFinite(markers.inferenceMs)) {
                inferenceMs = markers.inferenceMs;
            }

            if (disc === 0 && argmax === EXPECTED_ARGMAX) {
                outcome = 'success';
            } else if (disc === 1) {
                outcome = 'guest-err';
                outcomeDetail = stdoutText.slice(-200);
            } else {
                outcome = 'unexpected-shape';
                outcomeDetail = `disc=${disc} argmax=${argmax} stdout-tail=${stdoutText.slice(-200)}`;
            }
        } catch (e) {
            outcome = 'threw';
            outcomeDetail = e && e.message ? String(e.message) : String(e);
            process.stderr.write(
                `bench-runtime-wasi-nn-ort-hostboundary: promisingFn threw: ${outcomeDetail}\n`,
            );
            if (e && e.stack) {
                process.stderr.write(`stack:\n${e.stack}\n`);
            }
        }
    }

    const wallMs = performance.now() - wallT0;

    process.stdout.write(
        `RUN: inference_ms=${inferenceMs.toFixed(1)} `
        + `wall_ms=${wallMs.toFixed(1)} `
        + `compile_ms=${compileMs.toFixed(1)} `
        + `instantiate_ms=${instantiateMs.toFixed(1)} `
        + `prewarm_ms=${preWarmMs.toFixed(1)} `
        + `promising_reachable=${promisingReachable} `
        + `argmax=${argmax} argmax_value=${argmaxValue} samples=${sampleCount} `
        + `outcome=${outcome} `
        + `path=hostboundary`
        + (outcomeDetail ? ` outcome_detail=${JSON.stringify(outcomeDetail).slice(0, 300)}` : '')
        + '\n',
    );
    process.stdout.write(
        `CORR: argmax=${argmax} argmax_expected=${EXPECTED_ARGMAX} `
        + `pass=${argmax === EXPECTED_ARGMAX}\n`,
    );

    setImmediate(() => process.exit(0));
}

main().catch((e) => {
    console.error(`bench-runtime-wasi-nn-ort-hostboundary: failed: ${e && e.stack ? e.stack : e}`);
    process.exit(1);
});
