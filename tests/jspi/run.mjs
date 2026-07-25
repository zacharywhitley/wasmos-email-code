// Runtime driver for the --async-imports flag JSPI test.
//
// The Rust test (tests/jspi.rs) runs wit-js-bindgen against
// tests/jspi/jspi.wit with --async-imports async-double, then invokes
// this script under Node:
//
//   node --experimental-wasm-jspi tests/jspi/run.mjs \
//     <emitted-mjs> <path-to-mod.wasm>
//
// The script:
//   1. imports { instantiate } from the emitted mjs
//   2. compiles the tiny wasm blob
//   3. hands it an *async* JS impl for `async-double`
//   4. wraps the wasm export in WebAssembly.promising (so the wasm
//      frame can suspend when the Suspending-wrapped import returns a
//      Promise)
//   5. calls it and prints "OK <value>" on success, "FAIL ..." on any
//      mismatch/error.
//
// The Rust test asserts stdout starts with "OK 42" and the process
// exit code is 0.

import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const [, , mjsPath, wasmPath] = process.argv;
if (!mjsPath || !wasmPath) {
    console.error("usage: run.mjs <emitted-mjs> <wasm>");
    process.exit(2);
}

if (typeof WebAssembly.Suspending !== "function"
    || typeof WebAssembly.promising !== "function") {
    console.error("FAIL host lacks JSPI (WebAssembly.Suspending / .promising)");
    process.exit(3);
}

const { instantiate } = await import(pathToFileURL(mjsPath).href);

const wasmBytes = readFileSync(wasmPath);
const module = await WebAssembly.compile(wasmBytes);

// Track that the async impl actually ran (not silently short-circuited)
// and that it received the wasm-side arg unchanged.
let observedArg = null;
const imports = {
    "async-double": async (x) => {
        observedArg = x;
        // Force at least one microtask tick so we know the Promise
        // path is exercised — a synchronous return would resolve the
        // Suspending wrap eagerly and never actually suspend the
        // wasm frame.
        await new Promise((r) => setTimeout(r, 1));
        return x * 2;
    },
};

const exports = await instantiate(module, imports);

// The generated `exports.call` wraps `_instance.exports.call` in
// argument/return marshalling. For JSPI to actually suspend, the raw
// wasm export must be invoked through WebAssembly.promising — the
// generated wrapper is sync. `_instance` is exposed as a
// non-enumerable escape hatch on the exports bag for exactly this
// kind of low-level plumbing.
const instance = exports._instance;
if (!instance) {
    console.error("FAIL exports._instance not exposed by generated instantiate()");
    process.exit(4);
}
const rawCall = instance.exports.call;
if (typeof rawCall !== "function") {
    console.error("FAIL missing wasm export: call");
    process.exit(5);
}
const promisingCall = WebAssembly.promising(rawCall);

try {
    const result = await promisingCall(21);
    if (observedArg !== 21) {
        console.error(`FAIL async impl received ${observedArg}, expected 21`);
        process.exit(6);
    }
    if (result !== 42) {
        console.error(`FAIL wasm returned ${result}, expected 42`);
        process.exit(7);
    }
    console.log(`OK ${result}`);
    process.exit(0);
} catch (e) {
    console.error(`FAIL ${e && e.stack ? e.stack : e}`);
    process.exit(8);
}
