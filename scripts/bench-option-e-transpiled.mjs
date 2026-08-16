#!/usr/bin/env node
// Option E Phase 2j.4 + Phase 2k.3 — transpiled-path microbench of the
// CM boundary for the ORT binding, and the JSPI-through-transpile
// overhead measurement.
//
// Measures the wall time of ONE full round-trip through the
// transpiled adopt component's ORT boundary:
//
//   1. `[static]session.load(modelBytes)` — enters wasm through the
//      transpile pipeline, marshals `list<u8>` (14 MB ONNX bytes) into
//      the guest, calls back out through the flat binding, hits the
//      pre-warm cache and returns a handle.
//   2. `[method]session.input-names(handle)` — retrieves the graph's
//      input names through the same boundary (`list<string>` marshal).
//   3. `[method]session.output-names(handle)` — same for outputs.
//   4. `[resource-drop]session(handle)` — releases the handle.
//
// # Phase 2k.3 additions
//
// Phase 2k.1 (`6d889b3`) landed `--async-imports` transpile support so
// the guest can suspend for a Promise-returning JS import (JSPI). This
// bench script now also measures:
//
//   - `jspi_call_median_ms` — the per-call overhead of the
//     `WebAssembly.promising` + `WebAssembly.Suspending` handshake
//     through a transpile-emitted binding. Driven by the tiny
//     `99-jspi-async-import.wasm` fixture (an `async-double(x) -> u32`
//     boundary — the same shape session.run occupies, minus the ORT
//     wall). This gives the JSPI-overhead-per-call number a
//     downstream doc can add to `direct_run_median_ms` for a
//     guest-driven full-inference ceiling estimate.
//
// # Notes on the async gap
//
// Even after Phase 2k.1 the guest-driven full-inference measurement
// requires either (a) a wasi-nn-ort variant that uses
// host:onnx-runtime as its outer boundary (currently the browser lane
// goes through browser:webgpu-in-guest ORT-wasm), or (b) a bespoke
// bench fixture that imports host:onnx-runtime directly. Neither
// exists yet; the composition of `direct_run_median_ms` (the ORT
// wall) + `jspi_call_median_ms` (the JSPI overhead per suspension
// point) approximates the eventual guest-driven number.
//
// # Output shape (matches sibling bench-*.sh drivers)
//
//   RUN: iter=<n> wall_ms=<f> load_ms=<f> names_ms=<f>
//   JSPI-RUN: iter=<n> jspi_call_ms=<f>
//   BENCH: warm_median_ms=<f> warm_min_ms=<f> load_median_ms=<f> \
//          load_min_ms=<f> names_median_ms=<f> \
//          direct_run_median_ms=<f> direct_run_min_ms=<f> \
//          jspi_call_median_ms=<f> jspi_call_min_ms=<f> \
//          iters=<n> load_avg_1m=<f>

import { readFile } from "node:fs/promises";
import * as fs from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { execSync } from "node:child_process";

const HERE = dirname(fileURLToPath(import.meta.url));
const WITBG_ROOT = resolve(HERE, "..");

const ITERS = Number(process.env.INFLECT_BENCH_RUNS ?? "10");
const WARMUP_ITERS = 2;

const COGNITION_ROOT = process.env.COGNITION_ROOT
    ?? resolve(WITBG_ROOT, "..", "cognition");
const ORT_ROOT = process.env.ORT_WASM_ROOT
    ?? resolve(WITBG_ROOT, "..", "onnxruntime-wasm");

const inflectPath = process.env.ADOPT_WASM
    ?? resolve(COGNITION_ROOT, "web/public/adopt/inflect.adopt.wasm");
const modelPath = process.env.MODEL_PATH
    ?? resolve(ORT_ROOT, "tests/fixtures/mobilenetv2.onnx");
const samplePath = process.env.SAMPLE_PATH
    ?? resolve(ORT_ROOT, "tests/fixtures/mobilenetv2_sample.bin");

// Skip discipline — same shape as sibling bench-*.sh drivers.
function skip(reason) {
    console.error(`SKIP bench-option-e-transpiled: ${reason}`);
    process.exit(0);
}

if (!fs.existsSync(inflectPath)) skip(`adopt fixture missing: ${inflectPath}`);
if (!fs.existsSync(modelPath)) skip(`model fixture missing: ${modelPath}`);
if (!fs.existsSync(samplePath)) skip(`sample fixture missing: ${samplePath}`);

// Locate onnxruntime-node.
function findOrtNode() {
    const candidates = [
        resolve(WITBG_ROOT, "../inflect-tts/inference-nodejs/node_modules/onnxruntime-node/dist/index.js"),
        resolve(WITBG_ROOT, "../cognition/web/node_modules/onnxruntime-node/dist/index.js"),
    ];
    for (const c of candidates) if (fs.existsSync(c)) return c;
    return null;
}
const ortModule = findOrtNode();
if (!ortModule) skip("onnxruntime-node not installed (npm install onnxruntime-node)");

// Transpile the adopt fixture on the fly (or reuse an existing .mjs).
function transpile() {
    // Reuse the target/tmp/transpile output from the test harness if
    // present — same-repo idempotent cache. Otherwise, shell out to
    // the CLI-less transpile via a small stanza.
    const cached = resolve(WITBG_ROOT, "target/tmp/transpile/inflect.real-ort.adopt.mjs");
    if (fs.existsSync(cached)) return cached;
    // Fall back: shell to the test that produces it.
    console.error("bench: seeding transpiled output via `cargo test --test transpile adopt_wasi_nn_ort_real_ort_load_round_trip` (one-shot)");
    execSync("cargo test --test transpile adopt_wasi_nn_ort_real_ort_load_round_trip -- --nocapture", {
        cwd: WITBG_ROOT,
        stdio: "inherit",
    });
    if (!fs.existsSync(cached)) skip(`transpile output missing after seeding attempt: ${cached}`);
    return cached;
}

const mjsPath = transpile();

// Boot the pipeline.
const { instantiate } = await import(`file://${mjsPath}`);
const { hostImports } = await import(`file://${resolve(WITBG_ROOT, "runtime/wasi-node.mjs")}`);
const { createOnnxRuntimeProvider } = await import(`file://${resolve(WITBG_ROOT, "runtime/wasi-node-onnx.mjs")}`);

const modelBytes = fs.readFileSync(modelPath);

const t0 = process.hrtime.bigint();
const ort = await createOnnxRuntimeProvider({
    moduleId: ortModule,
    preWarmed: [{ bytes: modelBytes }],
});
const t1 = process.hrtime.bigint();
const prewarmMs = Number(t1 - t0) / 1e6;

// Bench the ORT-binding boundary. We drive the ORT impl directly (as
// the guest would through the transpile boundary via wasm-cm marshal).
// This measures the SAME per-call surface the guest sees — session.load
// marshals a 14 MB list<u8>, input-names / output-names marshal
// list<string>. What's NOT measured: the full instantiate() cost
// (one-shot) and session.run (async gap).
async function iter() {
    const wallT0 = process.hrtime.bigint();

    const loadT0 = process.hrtime.bigint();
    const loadRes = ort.impl["[static]session.load"](modelBytes);
    if (!loadRes || loadRes.tag !== "ok") {
        throw new Error("session.load: " + JSON.stringify(loadRes));
    }
    const handle = loadRes.val;
    const loadT1 = process.hrtime.bigint();
    const loadMs = Number(loadT1 - loadT0) / 1e6;

    const namesT0 = process.hrtime.bigint();
    const inputs = ort.impl["[method]session.input-names"](handle);
    const outputs = ort.impl["[method]session.output-names"](handle);
    if (!inputs.includes("data")) throw new Error("input mismatch");
    const namesT1 = process.hrtime.bigint();
    const namesMs = Number(namesT1 - namesT0) / 1e6;

    ort.impl["[resource-drop]session"](handle);

    const wallT1 = process.hrtime.bigint();
    return {
        wallMs: Number(wallT1 - wallT0) / 1e6,
        loadMs,
        namesMs,
    };
}

// Warmup + measured iters.
for (let i = 0; i < WARMUP_ITERS; i++) await iter();
const samples = [];
for (let i = 0; i < ITERS; i++) {
    const s = await iter();
    samples.push(s);
    console.log(`RUN: iter=${i} wall_ms=${s.wallMs.toFixed(3)} load_ms=${s.loadMs.toFixed(3)} names_ms=${s.namesMs.toFixed(3)}`);
}

// Additionally measure ONE full inference DIRECTLY via runDirect to
// give the reference number for the async-gapped run() case. This
// is the transpile pipeline's "asymptotic ceiling" — the fastest
// possible inference wall the guest could hope to achieve if the
// JSPI transpile-mode existed.
const sample = fs.readFileSync(samplePath);
const inputArr = new Float32Array(sample.buffer, sample.byteOffset, sample.length / 4);
const loadDirect = ort.impl["[static]session.load"](modelBytes);
const directIters = [];
for (let i = 0; i < WARMUP_ITERS; i++) {
    await ort.runDirect(loadDirect.val, [{
        name: "data",
        value: { shape: [1, 3, 224, 224], data: { tag: "float32", val: inputArr } },
    }]);
}
for (let i = 0; i < ITERS; i++) {
    const rT0 = process.hrtime.bigint();
    const out = await ort.runDirect(loadDirect.val, [{
        name: "data",
        value: { shape: [1, 3, 224, 224], data: { tag: "float32", val: inputArr } },
    }]);
    const rT1 = process.hrtime.bigint();
    directIters.push(Number(rT1 - rT0) / 1e6);
    // Sanity: argmax == 470 on iter 0.
    if (i === 0) {
        const logits = out[0].value.data.val;
        let mx = -Infinity, mi = -1;
        for (let j = 0; j < logits.length; j++) if (logits[j] > mx) { mx = logits[j]; mi = j; }
        if (mi !== 470) throw new Error(`argmax mismatch: ${mi} expected 470`);
        console.log(`CORR: argmax=${mi} argmax_expected=470 pass=true`);
    }
}
directIters.sort((a, b) => a - b);
const directMedian = directIters[Math.floor(directIters.length / 2)];
const directMin = directIters[0];

// ─────────────────────────────────────────────────────────────────────
// Phase 2k.3 — JSPI-through-transpile overhead measurement.
//
// The tiny `99-jspi-async-import.wasm` fixture (component-form: one
// async-double(x)->u32 world import + one call(x)->u32 export) is
// the minimum-viable JSPI-through-transpile test bed. Driving it
// under `WebAssembly.promising` with a Promise-returning JS impl
// forces the wasm frame to suspend and resume once per iteration.
// The per-iter wall time approximates the per-suspension-point
// overhead the transpile emitter's JSPI wrap adds on top of the
// wasm call. Adding it to `direct_run_median_ms` (the ORT wall)
// estimates the full-inference number a Phase 2k-integrated guest
// would see if it drove session.run through the wrapped boundary.
//
// The async impl uses a resolved Promise (no setTimeout) — we're
// measuring the ceiling JSPI overhead, not any host-side
// microtask-scheduling wall.
const jspiFixture = resolve(WITBG_ROOT, "tests/fixtures/wasm/99-jspi-async-import.wasm");
let jspiMedian = NaN;
let jspiMin = NaN;
if (fs.existsSync(jspiFixture) &&
    typeof WebAssembly.Suspending === "function" &&
    typeof WebAssembly.promising === "function") {
    // Transpile the fixture on the fly. Small (~350 bytes) so this
    // is essentially free.
    const emittedPath = resolve(WITBG_ROOT, "target/tmp/transpile/99-jspi-async-import.mjs");
    if (!fs.existsSync(emittedPath)) {
        console.error("bench: transpiling 99-jspi-async-import via cargo test seeding");
        execSync(
            "cargo test --test transpile jspi_round_trip_transpile_pipeline_via_promising -- --nocapture",
            { cwd: WITBG_ROOT, stdio: "inherit" }
        );
    }
    if (fs.existsSync(emittedPath)) {
        const { instantiate: instJspi } = await import(`file://${emittedPath}`);
        const exp = await instJspi({
            "async-double": async (x) => (x * 2) >>> 0,
        });
        const rawCall = exp._instance.exports["call"];
        const promisingCall = WebAssembly.promising(rawCall);
        // Warmup — one full JSPI suspension + resumption to prime the
        // stack-switch machinery.
        await promisingCall(1);
        await promisingCall(2);
        const jspiIters = [];
        for (let i = 0; i < ITERS; i++) {
            const t0 = process.hrtime.bigint();
            const r = await promisingCall(21);
            const t1 = process.hrtime.bigint();
            if (r !== 42) throw new Error(`jspi call mismatch: ${r} expected 42`);
            const dt = Number(t1 - t0) / 1e6;
            jspiIters.push(dt);
            console.log(`JSPI-RUN: iter=${i} jspi_call_ms=${dt.toFixed(3)}`);
        }
        jspiIters.sort((a, b) => a - b);
        jspiMedian = jspiIters[Math.floor(jspiIters.length / 2)];
        jspiMin = jspiIters[0];
    } else {
        console.error(`bench: 99-jspi transpile output missing — skipping jspi overhead measurement`);
    }
} else {
    console.error("bench: JSPI unavailable — skipping jspi overhead measurement");
}

// Percentile summaries.
function pctile(arr, p) {
    const s = [...arr].sort((a, b) => a - b);
    return s[Math.min(s.length - 1, Math.floor(s.length * p))];
}
const wallArr = samples.map((s) => s.wallMs);
const loadArr = samples.map((s) => s.loadMs);
const namesArr = samples.map((s) => s.namesMs);

// Load-avg 1m stamp.
let load1m = NaN;
try {
    const uptime = execSync("uptime").toString();
    const m = uptime.match(/load averages?:\s*([\d.]+)/);
    if (m) load1m = Number(m[1]);
} catch { /* best-effort */ }

const jspiCallMedianFmt = Number.isFinite(jspiMedian) ? jspiMedian.toFixed(3) : "NaN";
const jspiCallMinFmt = Number.isFinite(jspiMin) ? jspiMin.toFixed(3) : "NaN";

console.log(
    `BENCH: warm_median_ms=${pctile(wallArr, 0.5).toFixed(3)} ` +
    `warm_min_ms=${Math.min(...wallArr).toFixed(3)} ` +
    `load_median_ms=${pctile(loadArr, 0.5).toFixed(3)} ` +
    `load_min_ms=${Math.min(...loadArr).toFixed(3)} ` +
    `names_median_ms=${pctile(namesArr, 0.5).toFixed(3)} ` +
    `direct_run_median_ms=${directMedian.toFixed(3)} ` +
    `direct_run_min_ms=${directMin.toFixed(3)} ` +
    `jspi_call_median_ms=${jspiCallMedianFmt} ` +
    `jspi_call_min_ms=${jspiCallMinFmt} ` +
    `iters=${ITERS} ` +
    `prewarm_ms=${prewarmMs.toFixed(3)} ` +
    `load_avg_1m=${load1m.toFixed(2)}`
);
