// Reads the bench-litert-js.mjs setup and adds an "inference + readback" timing
import { performance } from 'perf_hooks';
import { pathToFileURL } from 'url';
import { readFile } from 'fs/promises';
import { resolve } from 'path';
import { createRequire } from 'module';
const req = createRequire(import.meta.url);
const HOME = process.env.HOME;
const LITERT_WASM_DIR = resolve(HOME, 'git/cognition/web/node_modules/@litertjs/core/wasm');
const LITERT_MOBILENET_ROOT = resolve(HOME, 'git/cognition-models/mobilenet-v2-litert');
// setup shims
const cjsSrc = resolve(LITERT_WASM_DIR, 'litert_wasm_compat_internal.js');
const cjsDst = resolve(LITERT_WASM_DIR, 'litert_wasm_compat_internal.cjs');
try { req('fs').copyFileSync(cjsSrc, cjsDst); } catch {}
const factory = req(cjsDst);
globalThis.self = globalThis;
globalThis.self.ModuleFactory = factory;
globalThis.importScripts = () => {};
globalThis.Module = { locateFile: (p) => resolve(LITERT_WASM_DIR, p) };
const litert = await import('@litertjs/core');
await litert.loadLiteRt(pathToFileURL(cjsSrc).href, { webGpuDevice: null });
const model = await litert.loadAndCompile(
    new Uint8Array(await readFile(resolve(LITERT_MOBILENET_ROOT, 'mobilenet_v2_1.0_224.tflite'))),
    { accelerator: 'wasm' }
);
const inShape = Array.from(model.getInputDetails()[0].shape);
const sampleF32 = new Float32Array((await readFile(resolve(LITERT_MOBILENET_ROOT, 'mobilenet_v2_1.0_224_sample.bin'))).buffer);
const input = new litert.Tensor(sampleF32, inShape);
// 5 iterations — measure BOTH just-run AND run+data
for (let i = 0; i < 5; i++) {
    const t0 = performance.now();
    const out = await model.run(input);
    const runOnlyMs = performance.now() - t0;
    const t1 = performance.now();
    const outputArr = Array.isArray(out) ? out : Object.values(out);
    const logits = await outputArr[0].data();
    const readbackMs = performance.now() - t1;
    let am = 0; for (let j = 1; j < logits.length; j++) if (logits[j] > logits[am]) am = j;
    console.log(`iter=${i} run_only_ms=${runOnlyMs.toFixed(2)} readback_ms=${readbackMs.toFixed(2)} total_ms=${(runOnlyMs+readbackMs).toFixed(2)} argmax=${am} argmax_value=${logits[am].toFixed(4)}`);
    for (const t of outputArr) t.delete();
}
