// Vite config for the D-009 cancel-test example. Mirrors the
// counter example's setup — serve two out-of-tree wasm artifacts
// with `Content-Type: application/wasm`, copy them into `dist/` on
// build:
//
//   /runtime-guest.wasm
//     @tegmentum/wasmos-browser's runtime-guest, loaded from the
//     workspace's sibling wit-js-bindgen checkout.
//   /components/cancel-test.component.wasm
//     Built by `just build-cancel-test` from
//     crates/wasmos-cancel-test-component.

import { defineConfig } from "vite";
import { copyFileSync, mkdirSync, readFileSync, existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..");
const CANCEL_TEST_WASM = resolve(
    REPO_ROOT,
    "target",
    "wasm32-unknown-unknown",
    "release",
    "cancel-test.component.wasm",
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
        name: "wasmos-cancel-test-example-wasm",
        configureServer(server) {
            server.middlewares.use((req, res, next) => {
                if (req.url === "/runtime-guest.wasm") {
                    return sendWasm(res, RUNTIME_GUEST_WASM);
                }
                if (req.url === "/components/cancel-test.component.wasm") {
                    return sendWasm(res, CANCEL_TEST_WASM);
                }
                return next();
            });
        },
        closeBundle() {
            if (!existsSync(CANCEL_TEST_WASM)) {
                throw new Error(
                    `wasmos-cancel-test-example: cancel-test component wasm not found at ${CANCEL_TEST_WASM}; run 'just build-cancel-test' first`,
                );
            }
            const outDir = resolve(HERE, "dist");
            mkdirSync(resolve(outDir, "components"), { recursive: true });
            copyFileSync(RUNTIME_GUEST_WASM, resolve(outDir, "runtime-guest.wasm"));
            copyFileSync(
                CANCEL_TEST_WASM,
                resolve(outDir, "components", "cancel-test.component.wasm"),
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
        res.end(
            `wasmos-cancel-test-example: failed to read ${path}: ${err && err.message ? err.message : err}`,
        );
    }
}

export default defineConfig({
    root: HERE,
    plugins: [serveWasm()],
    server: {
        port: 5193,
        strictPort: true,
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
        exclude: [
            "@tegmentum/wasmos-browser",
            "@wasmos/sdk",
            "@wasmos/dom-patcher",
            "@wasmos/protocol",
        ],
    },
});
