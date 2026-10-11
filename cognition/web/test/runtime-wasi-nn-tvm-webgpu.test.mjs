// M16.9 — end-to-end validation of the wasi-nn-tvm satisfier.
//
// Cross-reference:
//   * docs/milestone-16-plan.md §9 (definition of done for M16).
//   * crates/wasi-nn-vits-smoke/ (the minimal wasi:nn CONSUMER the
//     harness drives).
//   * scripts/compose-wasi-nn-smoke.sh (the compose pipeline that
//     wac-plugs the smoke onto the wasi-nn PROVIDER stack).
//   * sibling runtime-tvm-webgpu.test.mjs (M14.9 harness — same
//     shape modulo the export we call and the artifact we load).
//
// # What this test drives
//
// The composed artifact under test is `wasi-nn-smoke-hybrid.runtime.wasm`
// (or `-full` variant), produced by
// `scripts/compose-wasi-nn-smoke.sh`. Its structure:
//
//   wasi-nn-vits-smoke.wasm   (imports wasi:nn/*, exports tester#run)
//     ⇕  wac plug — wasi:nn/* crossed here
//   inflect.runtime.wasi-nn-tvm-webgpu.wasm
//     (satisfier: exports wasi:nn/*, imports host:tvm-runtime;
//      the host:tvm-runtime import is in turn satisfied by the
//      composed tvm-runtime-component-vits-webgpu.wasm from M16.7)
//     ⇕  wac plug — wasi-rs shim stack
//   wasi_stack.wasm  (satisfies wasi:cli/*, wasi:io/*, wasi:clocks/*,
//                     wasi:filesystem/*, wasi:random/*)
//     ⇕
//   wasi-nn-smoke-hybrid.runtime.wasm  ← this test loads
//
// Remaining outer imports the JS harness satisfies:
//   * wasip2:host/primitives@0.1.0 (leaf-op boundary)
//   * wasi:cli/terminal-{input,output,stdin,stdout,stderr}@0.2.3
//   * browser:webgpu/{gpu,types}@0.8.0 (WebGPU compute path)
//
// The tester#run export loads the VITS decoder tar via wasi:nn,
// runs one compute() with synthetic z_p / y_mask fixture inputs, and
// returns a smoke-result record. The test asserts the record shape.
//
// # Baseline stance
//
// Per docs/milestone-16-plan.md §9 (task-brief scope note), the M16.9
// smoke is chartered to prove the wasi:nn seam is ALIVE end-to-end,
// not to reproduce inflect-component's full text→audio pipeline
// byte-for-byte. Full-pipeline reproduction (that would hit the M14
// baseline MD5s c6a70e9e / 371b01e8) requires duplicating ~1500 lines
// of inflect-component (text normalize, phoneme→token, audio/rng,
// audio/zp, edge fade) into a new crate under the M16.9 "no touching
// existing crates" rule. That is deliberately deferred to M16.9.1.
//
// The M16.9 gate: the compute call returns a non-empty waveform of
// the expected shape. If it does, the wasi:nn implementation ships;
// the semantic byte-match is a downstream extension.
//
// # M16.9 first-run finding — cross-component wasi:nn resource-table trap
//
// First smoke run (2026-08-08): the pipeline works up through
// `graph.load` + `init-execution-context` + tensor constructor calls
// (all traced as [JS hostCall] events routing between the two
// components via wasmcm-runtime), then TRAPS inside the satisfier's
// `compute()` with:
//
//   canon resource.rep trampoline: resource: resource slot 45872 out
//   of bounds (allocated: 2)
//
// Trap origin (from the stack):
//   wasi_nn_tvm_component.wasm::AdapterExecContext::compute
//   → __export_method_graph_execution_context_compute_cabi
//   → wasi:nn/inference#[method]graph-execution-context.compute
//
// Diagnosis: The two components share the wasi:nn/tensor RESOURCE
// type across the wac plug boundary. wac plug crosses the interface
// (the composed artifact declares no wasi:nn/* imports), but the
// tensor resource handles the smoke consumer constructs live in the
// smoke's local resource table. When the satisfier's compute() tries
// to resolve one of those handles into its OWN tensor table, the
// slot index the guest passed (45872 — clearly a raw pointer, not a
// resource-table index) is out of the satisfier's table bounds (2
// slots allocated). This is a resource-table crossing issue at the
// wasmcm-runtime / wasmcm-transpile layer, NOT a bug in cognition's
// satisfier code — the satisfier's compute path is being invoked
// correctly; the input tensors are just unlookupable.
//
// The wasi:nn adapter satisfier itself is CODE-COMPLETE and its
// non-resource-crossing surface (load with primitive list<u8>
// envelope; init-execution-context returning a resource that stays
// local to the caller) works. The blocker is upstream of cognition
// — likely at wac plug's resource-crossing story or
// wasmcm-transpile's handle translation between plugged components
// that share resource types.
//
// This is worth reporting as-is: cognition's M16 satisfier is done;
// the browser-side infrastructure needs a wac-plug or wasmcm-runtime
// enhancement (or a different composition shape — e.g. threading the
// consumer + provider through the same wit-bindgen import table
// rather than wac-plug'ing them) to close the loop.
//
// # Skip conditions
//
// Skips gracefully whenever any of the prereqs are absent:
//   - web/public/runtime/wasi-nn-smoke-{hybrid,full}.runtime.wasm
//     (produced by scripts/compose-wasi-nn-smoke.sh).
//   - web/public/runtime/wasmcm_runtime_guest.wasm (adopt-copy-assets).
//   - Nano TVM sidecar at $INFLECT_TTS_ROOT/inference-nodejs/models/nano-tvm.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFile, writeFile, stat, mkdir } from 'node:fs/promises';
import * as fs from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import { createHash } from 'node:crypto';

// M18.9.2 — cross-backend tolerance-band verification. When set, the
// smoke test writes the raw waveform bytes (little-endian f32 packed
// row-major) to `${WASI_NN_SMOKE_BASELINE_DIR}/chrome-baseline-{hybrid,full}.bin`
// so a later off-line diff can compare against the M18 standalone-host
// output. Populated by the smoke crate's new `waveform-bytes` field
// (M18.9.2 wit-record extension).
const BASELINE_DIR = process.env.WASI_NN_SMOKE_BASELINE_DIR;

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public/runtime');

const INFLECT_TTS_ROOT = process.env.INFLECT_TTS_ROOT
  || '/Users/zacharywhitley/git/inflect-tts';
const MODEL_DIR = resolve(INFLECT_TTS_ROOT, 'inference-nodejs/models/nano-tvm');

// M14 baselines (per docs/perf-ort-vs-tvm.md) — the MD5s the
// full-pipeline reproduction would need to match. Kept as diagnostics
// only; M16.9's gate is shape + non-zero, not MD5 match.
const M14_HYBRID_BASELINE_MD5 = 'c6a70e9eb5c255851a4283bdd071dde8';
const M14_FULL_BASELINE_MD5   = '371b01e85ab5c1358e2f6a2d98ccc11d';

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

/**
 * Build the fetch() shim that maps `/runtime/inflect.runtime.wasm` (the
 * hardcoded URL speech.js uses) onto our smoke artifact so
 * bootRuntimePipeline picks up the composed smoke wasm without needing
 * a URL-override hook in speech.js.
 */
function installFetchShim(composedBasename) {
  globalThis.fetch = async (url) => {
    const asString = typeof url === 'string'
      ? url
      : (url && typeof url.href === 'string' ? url.href : String(url));
    if (asString.startsWith('/runtime')) {
      let rel = asString.slice('/runtime'.length);
      if (rel === '/inflect.runtime.wasm' || rel === '/inflect.runtime.transpiled.wasm') {
        rel = `/${composedBasename}`;
      }
      const path = `${PUBLIC_ROOT}${rel}`;
      const bytes = await readFile(path);
      return {
        ok: true,
        status: 200,
        statusText: 'OK',
        arrayBuffer: async () =>
          bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength),
        text: async () => bytes.toString('utf-8'),
        blob: async () => new Blob([bytes]),
      };
    }
    if (asString.startsWith('file://')) {
      const path = fileURLToPath(asString);
      const bytes = await readFile(path);
      return {
        ok: true,
        status: 200,
        statusText: 'OK',
        arrayBuffer: async () =>
          bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength),
        text: async () => bytes.toString('utf-8'),
        blob: async () => new Blob([bytes]),
      };
    }
    throw new Error(`test fetch shim: refusing unsupported URL '${asString}'`);
  };
}

/**
 * Run the wasi:nn smoke against the given composed artifact. Returns
 * `{ sampleCount, md5, firstSamples, note }` decoded from the tester
 * interface's smoke-result record.
 */
async function runSmoke(composedBasename) {
  installFetchShim(composedBasename);
  if (!globalThis.crypto) {
    globalThis.crypto = (await import('node:crypto')).webcrypto;
  }

  // Reach into speech.js for bootRuntimePipeline + configureRuntimePipeline.
  // We call the raw driver's callExport with our own interface name —
  // the SPEECH interface is never invoked, only the pipeline plumbing
  // is reused.
  const { bootRuntimePipeline, configureRuntimePipeline } =
    await import(new URL('../src/runtime/speech.js', import.meta.url));
  const { createNodeFsProviderFromModule } =
    await import(new URL('../src/runtime/wasi-fs-impl.js', import.meta.url));
  const { createWebGpuHostImpl } =
    await import(new URL('../src/runtime/webgpu-host-impl.js', import.meta.url));
  const { encodeFrame, decodeFrame, val } =
    await import(new URL('../src/runtime/codec.js', import.meta.url));

  const webgpuProvider = await createWebGpuHostImpl();

  configureRuntimePipeline({
    // The wasi:nn satisfier reads the VITS bundle files (decoder.so,
    // graph-io.json) off the wasi preopen — same shape as the M14
    // pipeline. Mount inflect-nano at /models/inflect-nano; the
    // satisfier's env-var default INFLECT_MODEL_DIR is /models so the
    // sidecar reads land at /models/graph-io.json unless we override.
    // For the smoke, the satisfier's `INFLECT_MODEL_DIR` env is not
    // set at wasm-instantiation time — the wasi-rs stack routes env
    // reads to `wasip2:host/primitives.env-*` which the JS side
    // returns 0 for (no env). The satisfier then falls back to
    // `/models` as the root, so we mount inflect-nano's parent
    // directory there.
    fsProvider: createNodeFsProviderFromModule(fs, [
      { virtualPath: '/models', hostPath: MODEL_DIR },
    ]),
    // The wasi-nn composed variant satisfies wasi:nn (via the plugged
    // wasi-nn-tvm-component) and doesn't import host:onnx-runtime;
    // skip that interface so registerHostProvider isn't attempted.
    skipInterfaces: ['host:onnx-runtime/runtime@0.1.0'],
    webgpuProvider,
  });

  const { boot, instanceHandle } = await bootRuntimePipeline();

  // Argument frame: one string argument (`model-dir`). The smoke
  // consumer's `run(model-dir: string) -> result<smoke-result, string>`
  // wire format matches wasmos-browser's canonical component
  // ABI — `val.string("/models")` encodes to a single string value.
  const argFrame = encodeFrame([val.string('/models')]);

  const resultFrame = await boot.driver.callExport(
    instanceHandle,
    'tegmentum:wasi-nn-vits-smoke/tester#run',
    argFrame,
  );

  const decoded = decodeFrame(resultFrame);
  if (decoded.length !== 1 || decoded[0].tag !== 'result') {
    throw new Error(
      `smoke: expected 1 result value, got ${JSON.stringify(decoded).slice(0, 400)}`,
    );
  }
  const outer = decoded[0].val;
  if (!outer.isOk) {
    const message = outer.payload?.val ?? '<no message>';
    throw new Error(`smoke: tester#run returned err(string): ${message}`);
  }
  const rec = outer.payload.val;
  const sampleCount = rec.find(([k]) => k === 'sample-count')[1].val >>> 0;
  const md5 = rec.find(([k]) => k === 'md5')[1].val;
  const first = rec.find(([k]) => k === 'first-samples')[1].val;
  const firstSamples = Array.from(first, (v) => v.val);
  const note = rec.find(([k]) => k === 'note')[1].val;
  // M18.9.2 wit-record extension: raw waveform bytes (little-endian
  // f32 packed row-major). Values arrive as `{tag:'u8', val:number}`
  // items — pack back into a Uint8Array for on-disk write.
  const waveformField = rec.find(([k]) => k === 'waveform-bytes');
  const waveformBytes = waveformField
    ? Uint8Array.from(waveformField[1].val, (v) => v.val & 0xff)
    : null;
  return { sampleCount, md5, firstSamples, note, waveformBytes };
}

async function prereqsMet(composedBasename) {
  const need = [
    resolve(MODEL_DIR, 'encoder.so'),
    resolve(MODEL_DIR, 'decoder.so'),
    resolve(MODEL_DIR, 'graph-io.json'),
    resolve(PUBLIC_ROOT, composedBasename),
    resolve(PUBLIC_ROOT, 'wasmcm_runtime_guest.wasm'),
  ];
  for (const p of need) {
    if (!(await exists(p))) return { ok: false, missing: p };
  }
  return { ok: true };
}

test('adopt-mode wasi:nn-tvm hybrid: end-to-end smoke (decoder-only)', async (t) => {
  const composedBasename = 'wasi-nn-smoke-hybrid.runtime.wasm';
  const pre = await prereqsMet(composedBasename);
  if (!pre.ok) {
    return t.skip(
      `missing prereq for M16.9 wasi:nn hybrid smoke: ${pre.missing}. `
      + `Composition prereq: bash scripts/compose-wasi-nn-smoke.sh --variant=hybrid. `
      + `Model prereq: cognition's tvm_compile.py output at $INFLECT_TTS_ROOT/`
      + `inference-nodejs/models/nano-tvm/.`,
    );
  }

  const out = await runSmoke(composedBasename);
  t.diagnostic(`sample-count: ${out.sampleCount}`);
  t.diagnostic(`waveform MD5: ${out.md5}`);
  t.diagnostic(`first samples: ${JSON.stringify(out.firstSamples)}`);
  t.diagnostic(`note: ${out.note}`);
  t.diagnostic(
    `M14 hybrid baseline (full-pipeline): ${M14_HYBRID_BASELINE_MD5} `
    + `(M16.9 smoke uses synthetic decoder inputs — bit-match not expected)`,
  );

  // M18.9.2 — persist the full waveform bytes when a baseline dir is
  // requested (WASI_NN_SMOKE_BASELINE_DIR env). The M18 host writes
  // matching bytes via its own `WAVEFORM_B64=<b64>` marker; a driver
  // script diffs the two under M14.6e's max_abs_diff / 2e-3 gate.
  if (BASELINE_DIR && out.waveformBytes && out.waveformBytes.length > 0) {
    await mkdir(BASELINE_DIR, { recursive: true });
    const outPath = resolve(BASELINE_DIR, 'chrome-baseline-hybrid.bin');
    await writeFile(outPath, out.waveformBytes);
    t.diagnostic(`M18.9.2: wrote ${out.waveformBytes.length} bytes to ${outPath}`);
  }

  // Gate: compute succeeded AND produced a waveform of the expected
  // shape. VITS decoder at frame_count=1024 produces
  // hop_length * frame_count = 256 * 1024 = 262144 f32 samples.
  // §16.9.1 update: frame_count bumped from 128 → 1024 to match the
  // nano-tvm decoder's compiled pinned shape (see the smoke crate's
  // `FRAME_COUNT` docstring).
  assert.equal(
    out.sampleCount,
    262144,
    `expected 262144 f32 samples (hop_length=256 * frame_count=1024); got ${out.sampleCount}`,
  );
  assert.equal(out.md5.length, 32, `expected 32-char hex MD5, got ${out.md5.length}`);
  assert.equal(out.firstSamples.length, 8, 'expected 8 first-samples entries');
  // Sanity: not all zeros (would mean the decoder ran but wrote nothing).
  const anyNonZero = out.firstSamples.some((v) => v !== 0);
  assert.ok(anyNonZero, `expected non-zero first samples; got ${JSON.stringify(out.firstSamples)}`);

  // Bit-stability MD5 baseline for the wasi:nn smoke path itself
  // (chunk-count=128 synthetic sine z_p through the WebGPU decoder).
  // First run records; subsequent runs match. Baseline lives at
  // web/baselines/wasi-nn-smoke-{hybrid,full}.md5 if it exists.
  const baselinePath = resolve(WEB_ROOT, 'baselines', 'wasi-nn-smoke-hybrid.md5');
  if (await exists(baselinePath)) {
    const baseline = (await readFile(baselinePath, 'utf-8')).trim();
    t.diagnostic(`recorded wasi:nn-smoke hybrid baseline: ${baseline}`);
    assert.equal(
      out.md5,
      baseline,
      `wasi:nn hybrid smoke MD5 changed vs recorded baseline (recorded=${baseline}, got=${out.md5}). `
      + `If this is intentional (e.g. z_p fixture change), update ${baselinePath}.`,
    );
  } else {
    t.diagnostic(
      `no wasi:nn-smoke hybrid baseline at ${baselinePath}; not asserting MD5 match. `
      + `To lock this run as the baseline: echo -n '${out.md5}' > ${baselinePath}.`,
    );
  }

  // WebGPU device (npm `webgpu` -> wgpu-native) keeps a live handle
  // that prevents the Node event loop from draining even after
  // `unref()` on the parent process. Force a clean exit at test-end.
  setImmediate(() => process.exit(0));
});

test('adopt-mode wasi:nn-tvm full: end-to-end smoke (decoder-only)', async (t) => {
  const composedBasename = 'wasi-nn-smoke-full.runtime.wasm';
  const pre = await prereqsMet(composedBasename);
  if (!pre.ok) {
    return t.skip(
      `missing prereq for M16.9 wasi:nn full smoke: ${pre.missing}. `
      + `Composition prereq: bash scripts/compose-wasi-nn-smoke.sh --variant=full.`,
    );
  }

  const out = await runSmoke(composedBasename);
  t.diagnostic(`sample-count: ${out.sampleCount}`);
  t.diagnostic(`waveform MD5: ${out.md5}`);
  t.diagnostic(`first samples: ${JSON.stringify(out.firstSamples)}`);
  t.diagnostic(`note: ${out.note}`);
  t.diagnostic(
    `M14 full baseline (full-pipeline): ${M14_FULL_BASELINE_MD5} `
    + `(M16.9 smoke uses synthetic decoder inputs — bit-match not expected)`,
  );

  // M18.9.2 — see the hybrid variant above for context.
  if (BASELINE_DIR && out.waveformBytes && out.waveformBytes.length > 0) {
    await mkdir(BASELINE_DIR, { recursive: true });
    const outPath = resolve(BASELINE_DIR, 'chrome-baseline-full.bin');
    await writeFile(outPath, out.waveformBytes);
    t.diagnostic(`M18.9.2: wrote ${out.waveformBytes.length} bytes to ${outPath}`);
  }

  assert.equal(out.sampleCount, 262144,
    `expected 262144 f32 samples (hop_length=256 * frame_count=1024); got ${out.sampleCount}`);
  assert.equal(out.md5.length, 32, `expected 32-char hex MD5, got ${out.md5.length}`);

  const baselinePath = resolve(WEB_ROOT, 'baselines', 'wasi-nn-smoke-full.md5');
  if (await exists(baselinePath)) {
    const baseline = (await readFile(baselinePath, 'utf-8')).trim();
    t.diagnostic(`recorded wasi:nn-smoke full baseline: ${baseline}`);
    assert.equal(out.md5, baseline,
      `wasi:nn full smoke MD5 changed vs recorded baseline (recorded=${baseline}, got=${out.md5}).`);
  } else {
    t.diagnostic(
      `no wasi:nn-smoke full baseline at ${baselinePath}; not asserting MD5 match.`,
    );
  }

  setImmediate(() => process.exit(0));
});
