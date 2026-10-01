// Vite config for the neat-viz Vela example (~/git/neat roadmap E3).
//
// Two wasm artifacts live outside this directory and must be served
// with `Content-Type: application/wasm`:
//
//   /runtime-guest.wasm
//     — @tegmentum/wasmos-browser's runtime-guest, from the
//       sibling wit-js-bindgen workspace.
//
//   /components/neat-viz.component.wasm
//     — built by `just build-neat-viz` from
//       crates/wasmos-neat-viz-component.
//
// Mirrors examples/counter/vite.config.mjs — only the wasm paths
// differ.

import { defineConfig } from "vite";
import { copyFileSync, mkdirSync, readFileSync, existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..");
const COMPONENT_WASM = resolve(
    REPO_ROOT,
    "target",
    "wasm32-unknown-unknown",
    "release",
    "neat-viz.component.wasm",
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
        name: "wasmos-neat-viz-example-wasm",
        configureServer(server) {
            server.middlewares.use((req, res, next) => {
                if (req.url === "/runtime-guest.wasm") {
                    return sendWasm(res, RUNTIME_GUEST_WASM);
                }
                if (req.url === "/components/neat-viz.component.wasm") {
                    return sendWasm(res, COMPONENT_WASM);
                }
                return next();
            });
        },
        closeBundle() {
            if (!existsSync(COMPONENT_WASM)) {
                throw new Error(
                    `wasmos-neat-viz-example: component wasm not found at ${COMPONENT_WASM}; run 'just build-neat-viz' first`,
                );
            }
            const outDir = resolve(HERE, "dist");
            mkdirSync(resolve(outDir, "components"), { recursive: true });
            copyFileSync(RUNTIME_GUEST_WASM, resolve(outDir, "runtime-guest.wasm"));
            copyFileSync(
                COMPONENT_WASM,
                resolve(outDir, "components", "neat-viz.component.wasm"),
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
            `wasmos-neat-viz-example: failed to read ${path}: ${err && err.message ? err.message : err}`,
        );
    }
}

export default defineConfig({
    root: HERE,
    plugins: [serveWasm()],
    server: {
        port: 5199,
        strictPort: true,
        headers: {
            "Cross-Origin-Opener-Policy": "same-origin",
            "Cross-Origin-Embedder-Policy": "require-corp",
        },
        fs: {
            allow: [REPO_ROOT, resolve(REPO_ROOT, "..", "wit-js-bindgen")],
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
            "@wasmos/elena",
        ],
    },
});
