// Serves the counter demo on port 5190.
//
// Under PLAN.md §14.1 shipped, the SSE relay this dev server used to
// host is gone — the capsule lives inside a SharedWorker (see
// src/sw-host.mjs) and every tab reaches the same instance directly.
// The dev server's only job is to serve the two wasm blobs with
// `Content-Type: application/wasm`:
//
//   /runtime-guest.wasm            — @tegmentum/wasmos-browser's
//                                    runtime-guest, loaded from the
//                                    sibling wit-js-bindgen checkout.
//   /components/counter.component.wasm
//                                  — built by `just build-counter`
//                                    from crates/wasmos-ui-test-components.

import { defineConfig } from "vite";
import { copyFileSync, mkdirSync, readFileSync, existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..");
const COUNTER_WASM = resolve(REPO_ROOT, "target", "wasm32-unknown-unknown", "release", "counter.component.wasm");
const RUNTIME_GUEST_WASM = resolve(REPO_ROOT, "..", "wit-js-bindgen", "examples", "wasmos-browser", "runtime-guest", "wasmcm_runtime_guest.wasm");

function serveWasm() {
    return {
        name: "wasmos-multi-tab-example-wasm",
        configureServer(server) {
            server.middlewares.use((req, res, next) => {
                if (req.url && req.url.startsWith("/runtime-guest.wasm")) return sendWasm(res, RUNTIME_GUEST_WASM);
                if (req.url && req.url.startsWith("/components/counter.component.wasm")) return sendWasm(res, COUNTER_WASM);
                return next();
            });
        },
        closeBundle() {
            if (!existsSync(COUNTER_WASM)) throw new Error(`counter wasm not found at ${COUNTER_WASM}; run 'just build-counter' first`);
            const outDir = resolve(HERE, "dist");
            mkdirSync(resolve(outDir, "components"), { recursive: true });
            copyFileSync(RUNTIME_GUEST_WASM, resolve(outDir, "runtime-guest.wasm"));
            copyFileSync(COUNTER_WASM, resolve(outDir, "components", "counter.component.wasm"));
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
        port: 5190,
        strictPort: true,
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
            "@wasmos/dom-patcher",
            "@wasmos/elena",
            "@wasmos/protocol",
        ],
    },
});
