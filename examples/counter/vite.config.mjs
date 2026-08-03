// Vite config for the Phase 1 counter example.
//
// Two wasm artifacts live outside this directory and must be served
// with `Content-Type: application/wasm`:
//
//   /runtime-guest.wasm            — @tegmentum/wasmos-browser's
//                                    runtime-guest, loaded from the
//                                    workspace's node_modules.
//   /components/counter.component.wasm
//                                  — built by `just build-counter`
//                                    from crates/wasmos-ui-test-components.
//
// Rather than copying at build time (which risks stale bundles), we
// serve both via a tiny middleware. In `build` mode the same plugin
// copies the two files into `dist/` so the static bundle is
// self-contained.

import { defineConfig } from "vite";
import { copyFileSync, mkdirSync, readFileSync, existsSync } from "node:fs";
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
        name: "wasmos-counter-example-wasm",
        configureServer(server) {
            server.middlewares.use((req, res, next) => {
                if (req.url === "/runtime-guest.wasm") {
                    return sendWasm(res, RUNTIME_GUEST_WASM);
                }
                if (req.url === "/components/counter.component.wasm") {
                    return sendWasm(res, COUNTER_WASM);
                }
                return next();
            });
        },
        closeBundle() {
            if (!existsSync(COUNTER_WASM)) {
                throw new Error(
                    `wasmos-counter-example: counter component wasm not found at ${COUNTER_WASM}; run 'just build-counter' first`,
                );
            }
            const outDir = resolve(HERE, "dist");
            mkdirSync(resolve(outDir, "components"), { recursive: true });
            copyFileSync(RUNTIME_GUEST_WASM, resolve(outDir, "runtime-guest.wasm"));
            copyFileSync(
                COUNTER_WASM,
                resolve(outDir, "components", "counter.component.wasm"),
            );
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
        res.end(`wasmos-counter-example: failed to read ${path}: ${err && err.message ? err.message : err}`);
    }
}

export default defineConfig({
    root: HERE,
    plugins: [serveWasm()],
    server: {
        port: 5178,
        strictPort: true,
        // Cross-origin isolation. The runtime-guest doesn't require
        // SharedArrayBuffer today, but keeping COOP/COEP on aligns
        // with @tegmentum/wasmos-browser's own scaffold and avoids
        // surprises if the runtime-guest ever moves to threads.
        headers: {
            "Cross-Origin-Opener-Policy": "same-origin",
            "Cross-Origin-Embedder-Policy": "require-corp",
        },
        fs: {
            allow: [
                REPO_ROOT,
                resolve(REPO_ROOT, "..", "wit-js-bindgen"),
            ],
        },
    },
    build: {
        target: "esnext",
        outDir: "dist",
        emptyOutDir: true,
    },
    optimizeDeps: {
        // These packages ship untransformed ESM sources; letting Vite
        // pre-bundle them removed a source map and confused the wasm
        // import graph in early runs.
        exclude: [
            "@tegmentum/wasmos-browser",
            "@wasmos/browser",
            "@wasmos/dom-patcher",
            "@wasmos/protocol",
        ],
    },
});
