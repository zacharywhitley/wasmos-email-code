// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 15-verify-h8 — Node driver for the transpiled reproducer.
//
// argv[2] is the transpile-output directory. We import its `variant-h8.js`
// (jco-generated top-level ESM) and invoke `run.run()` (the
// `wasi:cli/run@0.2.0#run` export). The custom `fake:host/blocking-io`
// import is wired via `jco transpile --map` at transpile time, so no
// import interception is needed here.
//
// The presence of `WebAssembly.Suspending` at driver scope is a
// prerequisite for JSPI to work — Node 22.4+ has it globally.

const transpileDir = process.argv[2];
// argv[3] optional: the transpile bundle name (jco writes it from the
// `--name` flag). Defaults to `variant-h8` so pre-M15-verify-wake
// invocations still work. `variant-h8-wake` is the M15-verify-wake bin.
const binName = process.argv[3] || 'variant-h8';
if (!transpileDir) {
    console.error('usage: node driver/main.mjs <transpile-dir> [<bin-name>]');
    process.exit(2);
}

if (typeof WebAssembly.Suspending !== 'function') {
    console.error('[driver] WARN: WebAssembly.Suspending not present — JSPI unavailable');
} else {
    console.error('[driver] WebAssembly.Suspending present');
}

const { run } = await import(`${transpileDir}/${binName}.js`);

const t0 = performance.now();
console.error(`[driver] invoking ${binName}: run.run() at wall t=${t0.toFixed(1)}ms`);
try {
    const ret = await run.run();
    const t1 = performance.now();
    console.error(`[driver] run.run() returned ${JSON.stringify(ret)} after ${(t1 - t0).toFixed(1)}ms`);
} catch (err) {
    const t1 = performance.now();
    console.error(`[driver] run.run() threw after ${(t1 - t0).toFixed(1)}ms: ${err && err.stack ? err.stack : err}`);
    process.exit(1);
}
