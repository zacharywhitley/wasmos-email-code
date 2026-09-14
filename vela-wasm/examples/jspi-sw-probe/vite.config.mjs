// PLAN.md §14.1 Gate 1 empirical probe — dev server on port 5195.
//
// Serves the runtime-guest.wasm + counter.component.wasm so the
// SharedWorker inside src/worker.mjs can boot the full runtime-guest
// stack (parseComponent + instantiateWithImports + a real suspending
// callExport) exactly the way `bootRuntimeGuest({ jspi: true })` does
// in the main-thread SDK path. Anything less than the real boot would
// not settle the gate — the concern is whether SharedWorker global
// scope can carry a `WebAssembly.promising`-wrapped export that
// suspends into a `WebAssembly.Suspending`-flagged host call.

import { defineConfig } from "vite";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..");
const COUNTER_WASM = resolve(
    REPO_ROOT,
    "target",
    "wasm32-unknown-unknown",
    "release",
    "counter.component.wasm",
);
const RUNTIME_GUEST_WASM = resolve(
    REPO_ROOT,
    "..",
    "wit-js-bindgen",
    "examples",
    "wasmos-browser",
    "runtime-guest",
    "wasmcm_runtime_guest.wasm",
);

function serveWasm() {
    return {
        name: "wasmos-jspi-sw-probe-wasm",
        configureServer(server) {
            server.middlewares.use((req, res, next) => {
                if (req.url && req.url.startsWith("/runtime-guest.wasm")) return sendWasm(res, RUNTIME_GUEST_WASM);
                if (req.url && req.url.startsWith("/components/counter.component.wasm")) return sendWasm(res, COUNTER_WASM);
                return next();
            });
        },
    };
}

function sendWasm(res, path) {
    try {
        const bytes = readFileSync(path);
        res.setHeader("Content-Type", "application/wasm");
        res.setHeader("Cache-Control", "no-store");
        res.end(bytes);
    } catch (err) {
        res.statusCode = 500;
        res.setHeader("Content-Type", "text/plain");
        res.end(`failed: ${err && err.message ? err.message : err}`);
    }
}

export default defineConfig({
    root: HERE,
    plugins: [serveWasm()],
    server: {
        port: 5195,
        strictPort: true,
        // JSPI + SharedWorker on Chromium requires a cross-origin
        // isolated context to be a strict subset of what production
        // hosts will demand — matching the counter-multi-tab example
        // means the probe's answer transfers directly to the eventual
        // SharedWorkerTransport.
        headers: {
            "Cross-Origin-Opener-Policy": "same-origin",
            "Cross-Origin-Embedder-Policy": "require-corp",
        },
        fs: { allow: [REPO_ROOT, resolve(REPO_ROOT, "..", "wit-js-bindgen")] },
    },
    build: { target: "esnext", outDir: "dist", emptyOutDir: true },
    optimizeDeps: {
        exclude: [
            "@tegmentum/wasmos-browser",
            "@wasmos/sdk",
        ],
    },
});
