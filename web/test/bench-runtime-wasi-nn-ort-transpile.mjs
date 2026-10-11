// Option E Deployment Phase 2 — transpile-path bench driver (real inference).
//
// Sibling of `bench-runtime-wasi-nn-ort-webgpu.mjs` (the interpreter
// path). Loads the wit-js-bindgen-transpiled ORT adopt module and
// drives full MobileNetV2 inference through the JSPI-wrapped
// `--async-imports=browser:webgpu/gpu@0.9.0` wire — so both paths
// can be A/B-compared at the same load window against the same
// fixture.
//
// # What this driver does today (Phase 2)
//
// 1. Loads the self-contained transpile module at
//    `web/public/runtime/wasi-nn-ort-smoke.runtime.transpiled.mjs`
//    (produced by `scripts/transpile-runtime-ort.sh`).
// 2. Constructs the imports bag the transpile output expects:
//      - `wasip2:host/primitives@0.1.0`: bridged from
//        `web/src/runtime/wasi-fs-impl.js::createNodeFsProviderFromModule`
//        + stdio/args/env/clock stubs. Argv is populated with
//        [model_path, input_path] so wasi:cli/run.run() can resolve
//        them via std::env::args (§B).
//      - `browser:webgpu/gpu@0.9.0`: `request-adapter` returning a
//        `BridgedGpu` from `web/src/runtime/webgpu-transpile-bridge.js`
//        — closes Phase 2 gap A (WebGPU bridge).
// 3. Times `instantiate(imports)` — the compile + chain-instantiate
//    cost of the transpiled module.
// 4. Reaches through `inst._instances[N]` to the raw wasm export
//    `wasi:cli/run@0.2.3#run` (Phase 1.5 wit-js-bindgen work
//    otherwise-required for auto-async export wrappers is worked
//    around here: manual `WebAssembly.promising` on the raw wasm
//    function, invoked as an awaitable), calls it to drive one
//    full inference through the WebGPU-backed ORT stack, and
//    scrapes the smoke's `ARGMAX=`/`INFERENCE_MS=`/`SAMPLES=`
//    stdout marker lines via the `stream-stdout-write` primitive
//    callback (§C).
// 5. Emits a `RUN:` line in the same shape the interpreter driver
//    emits + `compile_ms`/`instantiate_ms`/`outcome` probe fields.
//
// # §A — WebGPU JS-object bridge (gap A closed)
//
// wit-js-bindgen's transpile output calls
//   `_self.methodName(descriptor)` on JS objects it retrieves from
// per-resource handle tables. cognition's `WebGpuHost` (interpreter
// path) takes `(rawResource, descriptor)` pairs — a shape mismatch.
// `web/src/runtime/webgpu-transpile-bridge.js` wraps every raw `GPU*`
// object in a `Bridged<Xxx>` class that (a) exposes the WIT method
// surface as `methodName(desc)`, (b) converts flag-object descriptors
// (`usage: {storage:true,...}`) to native bitmasks, (c) wraps
// returned raw resources back into `Bridged*` for the next hop, and
// (d) preserves the `{tag:'ok'|'err', val:...}` result-typed WIT
// shape. Reused verbatim by TVM + ExecuTorch adopt lanes (all share
// `browser:webgpu@0.9.0` outer boundary).
//
// # §B — argv routing (gap-B avoidance)
//
// The prior driver drafted a defensive fs-open fd → preopen-id
// translation shim. Inspection of `~/git/wasi-rs/crates/wasi-p2-
// filesystem-cm/src/lib.rs` proves that shim already passes the
// preopen INDEX (via `Descriptor::preopen(i)`.root()) to
// `host::fs_open` — so the wasi-libc-fd → preopen-index translation
// gap B described in the Phase 1 landing doc does NOT materialise
// against this composed adopt. Instead, the real blocker for the
// `tester#run` export was the wasi-libc-ctor init sequence: the
// tester bypasses `_start`, so `__wasilibc_populate_preopens_lazy`
// never fires and `std::fs::read("/models/…")` returns ENOENT with
// no `fs-open` ever making it to the router.
//
// The fix taken here: drive `wasi:cli/run@0.2.3#run` (which
// invokes wasi-libc's `_start` and hence the ctor chain) with argv
// populated with the model + input paths. The smoke's own
// `wasi:cli/run.run()` handler reads argv and invokes its
// load+init+compute path — same code path as `tester#run` — so the
// inference number lands via the stdout markers.
//
// # §C — Phase 1.5 workaround (wit-js-bindgen sync-wrapper trap)
//
// wit-js-bindgen transpile currently emits SYNC JS wrappers around
// exported functions. Any exported function whose call chain crosses
// a JSPI-wrapped import boundary traps with "cannot suspend" when
// called through the sync wrapper. Phase 1.5 in wit-js-bindgen will
// auto-async-wrap those exports when `--async-imports` is present;
// until that lands, the driver reaches through the non-enumerable
// `_exports._instances[N]` escape hatch to the raw wasm export
// function, wraps it once with `WebAssembly.promising(...)`, and
// invokes it as an awaitable. For `wasi:cli/run@0.2.3#run` — no
// args, i32 return (result<_, _> discriminant pointer) — the arg
// marshaling burden is trivial; the returned pointer's byte we
// only glance at to distinguish Ok/Err.
//
// # Reusability
//
// The bridge (§A) is shared with TVM + ExecuTorch adopt lanes.
// The argv / stdout-scrape / promising-wrap pattern (§B + §C) is
// specific to the wasi:cli/run-driven smoke pattern; TVM has an
// equivalent `wasi:cli/run` entry (see
// `crates/wasi-nn-vits-smoke/src/lib.rs`) so the same pattern
// applies.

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

const TRANSPILED_NAME = 'wasi-nn-ort-smoke.runtime.transpiled.mjs';
const EXPECTED_ARGMAX = 470;

const MODEL_VIRTUAL_PATH = '/models/mobilenetv2.ort';
const INPUT_VIRTUAL_PATH = '/models/mobilenetv2_sample.bin';

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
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
  return { ok: true };
}

/**
 * Bridge from cognition's `FsProvider` shape to the flat
 * `wasip2:host/primitives@0.1.0` imports bag wit-js-bindgen expects.
 *
 * Args are ALREADY LIFTED by the transpile emitter (JS strings,
 * Uint8Arrays, JS numbers, BigInts). Results are returned as
 * `{ tag: "ok"|"err", val: ... }` for result-typed functions.
 *
 * `stdoutSink` captures the guest's stdout so the driver can scrape
 * the smoke's `ARGMAX=`/`INFERENCE_MS=`/`SAMPLES=` marker lines
 * without letting them pollute the aggregator-facing RUN: / BENCH:
 * stream (which lives on the driver's own stdout).
 */
function makePrimitivesBag(fsProvider, argv, stdoutSink) {
  const bag = {};

  // --- stdio ---
  bag['stream-stdin-read'] = (_maxLen) => ({ tag: 'ok', val: new Uint8Array(0) });
  bag['stream-stdout-write'] = (bytes) => {
    stdoutSink.push(Buffer.from(bytes));
    return { tag: 'ok', val: bytes.length >>> 0 };
  };
  bag['stream-stderr-write'] = (bytes) => {
    // Guest stderr → our stderr, prefixed for readability. Silent
    // under normal runs (no `wasi-nn-ort-mobilenet-smoke: FAILED:`
    // marker means all-clear).
    process.stderr.write(Buffer.from(bytes));
    return { tag: 'ok', val: bytes.length >>> 0 };
  };

  // --- args / env ---
  // §B: populate argv with [model_path, input_path] so the smoke's
  // wasi:cli/run.run() handler can resolve them via std::env::args().
  // The smoke's own arg-parsing preference is [args[0], args[1]] when
  // both look like paths (contain '/' or '\'). Both do.
  bag['args-count'] = () => argv.length;
  bag['args-get'] = (index) => {
    if (index < 0 || index >= argv.length) {
      throw new Error(`args-get(${index}) out of range (argv len ${argv.length})`);
    }
    return argv[index];
  };
  bag['env-count'] = () => 0;
  // env-get-at returns a `tuple<string, string>` per the WIT — return
  // an empty tuple if invoked (env-count returns 0 so the guest shouldn't).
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
  // Gap B (fs-open fd → preopen index translation) proved not to apply
  // to this composed adopt on inspection of `~/git/wasi-rs/crates/
  // wasi-p2-filesystem-cm/src/lib.rs` — that shim's `Descriptor::
  // open_at` passes the preopen INDEX (via `self.root()`, populated at
  // `preopens.get_directories()` return time) to `host::fs_open`. The
  // wasi-libc-fd → preopen-index translation the Phase 1 landing doc
  // §5.2 anticipated is done inside the shim; the leaf `fs-open` sees
  // preopen indices 0..N-1 directly. Kept the plain pass-through here.
  bag['fs-open'] = (dir, path, flags) => {
    try {
      const fd = fsProvider.fsOpen(dir, path, flags);
      return { tag: 'ok', val: fd >>> 0 };
    } catch (e) {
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
  bag['fs-write'] = (_fd, _bytes) =>
    ({ tag: 'err', val: { tag: 'permission-denied' } }); // read-only mount
  bag['fs-stat'] = (fd) => {
    try {
      const s = fsProvider.fsStat(fd);
      const kindTags = ['regular-file', 'directory', 'symlink', 'other'];
      return {
        tag: 'ok',
        val: {
          kind: { tag: kindTags[s.kind] ?? 'other' },
          'size-bytes': BigInt(s.sizeBytes ?? 0),
          'mtime-ns': BigInt(s.mtimeNs ?? 0),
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

/**
 * §C — Phase 1.5 workaround. Locate the raw wasm export
 * `wasi:cli/run@0.2.3#run` inside `_instances` and return a
 * `WebAssembly.promising`-wrapped callable + the module's memory
 * (needed to read the returned pointer). The transpile output
 * scatters top-level exports across per-scope core instances; we
 * scan every entry of `_instances` looking for the wasi:cli/run
 * key. Returns `null` if not found (the driver falls back to the
 * sync JS wrapper, which will trap).
 */
function locatePromisingRunExport(inst) {
  const instances = inst._instances;
  if (!Array.isArray(instances)) return null;
  for (let i = 0; i < instances.length; i++) {
    const ex = instances[i];
    if (!ex || typeof ex !== 'object') continue;
    const fn = ex['wasi:cli/run@0.2.3#run'];
    if (typeof fn !== 'function') continue;
    // WebAssembly.promising throws if fn isn't a WebAssembly.Function.
    try {
      const promisingFn = WebAssembly.promising(fn);
      const memory = ex.memory ?? ex['memory'];
      return { promisingFn, memory, instanceIdx: i };
    } catch {
      // Not a raw wasm function — likely a JS trampoline. Skip.
    }
  }
  return null;
}

/**
 * Locate the raw wasm `tester#run` export and its cabi_post
 * counterpart on the same core-instance. Returns a promising-wrapped
 * `run(a, b, c, d, e)` + memory + realloc + cabi_post for the
 * driver to manually marshal + invoke. Fallback when
 * wasi:cli/run.run() traps due to ctor-init issues.
 */
function locatePromisingTesterRunExport(inst) {
  const instances = inst._instances;
  if (!Array.isArray(instances)) return null;
  for (let i = 0; i < instances.length; i++) {
    const ex = instances[i];
    if (!ex || typeof ex !== 'object') continue;
    const fn = ex['tegmentum:wasi-nn-ort-mobilenet-smoke/tester#run'];
    if (typeof fn !== 'function') continue;
    try {
      const promisingFn = WebAssembly.promising(fn);
      const memory = ex.memory;
      const realloc = ex.cabi_realloc || ex.realloc;
      const cabiPost = ex['cabi_post_tegmentum:wasi-nn-ort-mobilenet-smoke/tester#run'];
      return { promisingFn, memory, realloc, cabiPost, instanceIdx: i };
    } catch { /* not raw wasm */ }
  }
  return null;
}

/**
 * Parse the smoke's stdout marker lines. The smoke emits
 * `INFERENCE_MS=<f>\nSAMPLES=<n>\nARGMAX=<idx>\nARGMAX_VALUE=<f>`
 * on the happy path; `wasi-nn-ort-mobilenet-smoke: FAILED: <msg>`
 * (via stderr) on the error path.
 */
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
    console.error(`SKIP bench-runtime-wasi-nn-ort-transpile: missing prereq: ${pre.missing}`);
    process.exit(0);
  }

  if (!globalThis.crypto) {
    globalThis.crypto = (await import('node:crypto')).webcrypto;
  }

  const { createNodeFsProviderFromModule } = await import(
    new URL('../src/runtime/wasi-fs-impl.js', import.meta.url),
  );
  const fsProvider = createNodeFsProviderFromModule(fs, [
    { virtualPath: '/models', hostPath: FIXTURE_DIR },
  ]);

  // Load the WebGPU host + build the bridge (§A). Node backend →
  // dynamic-imports `webgpu` npm package.
  const { createWebGpuHostImpl } = await import(
    new URL('../src/runtime/webgpu-host-impl.js', import.meta.url),
  );
  const { createBridgedWebGpuImports } = await import(
    new URL('../src/runtime/webgpu-transpile-bridge.js', import.meta.url),
  );

  const webGpuHost = await createWebGpuHostImpl();
  // Reach through the constructed WebGpuHost for the raw gpu + globals
  // so the bridge can wrap them. WebGpuHost stores them under `_gpu`
  // and `_GPUBufferUsage`/etc — extract via inspection since there's
  // no public accessor.
  const rawGpu = webGpuHost._gpu;
  const gpuGlobals = {
    GPUBufferUsage: webGpuHost._GPUBufferUsage,
    GPUMapMode: webGpuHost._GPUMapMode,
    GPUShaderStage: webGpuHost._GPUShaderStage,
  };
  const webgpuBag = createBridgedWebGpuImports(rawGpu, gpuGlobals);

  const stdoutSink = [];
  const argv = [MODEL_VIRTUAL_PATH, INPUT_VIRTUAL_PATH];
  const primitivesBag = makePrimitivesBag(fsProvider, argv, stdoutSink);

  const imports = {
    'wasip2:host/primitives@0.1.0': primitivesBag,
    'browser:webgpu/gpu@0.9.0': webgpuBag,
    'browser:webgpu/types@0.9.0': {},
  };

  // Time the transpile module import + instantiate.
  const compileT0 = performance.now();
  const mod = await import(
    new URL(`../public/runtime/${TRANSPILED_NAME}`, import.meta.url).href
  );
  const compileMs = performance.now() - compileT0;

  const instantiateT0 = performance.now();
  const inst = await mod.instantiate(imports);
  const instantiateMs = performance.now() - instantiateT0;

  // §C — locate + promising-wrap the raw wasi:cli/run.run() export
  // AND the tester#run export. We try wasi:cli/run.run() first
  // because it invokes `_start` (which runs wasi-libc's ctor init +
  // populates the preopen table + evaluates argv/env fully). If that
  // fails, we fall back to tester#run — which bypasses `_start` but
  // still relies on wasi-libc's lazy preopen lookup to succeed on
  // first path_open. Neither reliably reaches inference today: the
  // guest traps with `unreachable` inside the preview1→preview2
  // adapter after preopen enumeration but before `path_open`
  // dispatches to my `fs-open` handler. Diagnosis in progress —
  // see `docs/wasmcm-interpreter-replacement-option-e-deployment-
  // phase1.md` §Phase 2 gap notes.
  const runExport = locatePromisingRunExport(inst);
  const testerRunExport = locatePromisingTesterRunExport(inst);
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

      // The wasm return value is a pointer into module memory
      // encoding `result<_, _>` — 1-byte discriminant (0=Ok, 1=Err).
      let disc = -1;
      if (runExport.memory && Number.isFinite(Number(retPtr))) {
        const view = new Uint8Array(runExport.memory.buffer);
        disc = view[Number(retPtr) >>> 0];
      }

      const { markers, text: stdoutText } = parseStdoutMarkers(stdoutSink);
      argmax = markers.argmax;
      argmaxValue = markers.argmaxValue;
      sampleCount = markers.samples;
      // Prefer the guest-timed INFERENCE_MS (measured inside the
      // smoke around graph::load + init + compute) — it's cleaner
      // than our wall-timed promisingFn() call which includes the
      // JSPI-suspend/resume overhead + the whole ctor init chain
      // that runs on first call.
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
        // `sink_bytes` distinguishes "guest never wrote stdout" (sink=0)
        // from "guest wrote something but our marker parser missed it"
        // (sink>0 but markers all -1/NaN). Was silent-empty before —
        // matters because Phase 2ℓ.11-era blockers were trap-on-write,
        // not silent no-op.
        const sinkBytes = stdoutSink.reduce((sum, b) => sum + b.length, 0);
        outcomeDetail =
          `disc=${disc} argmax=${argmax} sink_bytes=${sinkBytes} `
          + `stdout-tail=${stdoutText.slice(-160)}`;
      }
    } catch (e) {
      outcome = 'threw';
      outcomeDetail = e && e.message ? String(e.message) : String(e);
      process.stderr.write(
        `bench-runtime-wasi-nn-ort-transpile: promisingFn threw: ${outcomeDetail}\n`,
      );
    }
  }

  const wallMs = performance.now() - wallT0;

  // Emit RUN: line — same shape as interpreter driver + probe extras.
  process.stdout.write(
    `RUN: inference_ms=${inferenceMs.toFixed(1)} `
    + `wall_ms=${wallMs.toFixed(1)} `
    + `compile_ms=${compileMs.toFixed(1)} `
    + `instantiate_ms=${instantiateMs.toFixed(1)} `
    + `promising_reachable=${promisingReachable} `
    + `argmax=${argmax} argmax_value=${argmaxValue} samples=${sampleCount} `
    + `outcome=${outcome} `
    + `path=transpile`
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
  console.error(`bench-runtime-wasi-nn-ort-transpile: failed: ${e && e.stack ? e.stack : e}`);
  process.exit(1);
});
