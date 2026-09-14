// D-019 Phase-4 host-component JSPI probe — dev server on port 5200.
//
// Purely browser-side; no wasm sidecar to serve — the probe builds
// a 66-byte core-Wasm module inline via WebAssembly.instantiate.
// Port 5200 sits at the top of the 5178–5199 example range the
// counter/data-table siblings occupy; the JSPI-in-SharedWorker
// probe already claimed 5195, so 5200 keeps the two JSPI-related
// probes visibly adjacent without collisions.
//
// Cross-Origin-Opener-Policy / Cross-Origin-Embedder-Policy are
// set to match the SharedWorker JSPI probe — JSPI itself does not
// require cross-origin isolation, but keeping the two probes on
// the same COOP/COEP profile means Playwright config surprises
// (a caller assuming shared headers) stay uniform.

import { defineConfig } from "vite";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..");

export default defineConfig({
    root: HERE,
    server: {
        port: 5200,
        strictPort: true,
        headers: {
            "Cross-Origin-Opener-Policy": "same-origin",
            "Cross-Origin-Embedder-Policy": "require-corp",
        },
        fs: { allow: [REPO_ROOT] },
    },
    build: { target: "esnext", outDir: "dist", emptyOutDir: true },
    optimizeDeps: {
        exclude: [
            "@wasmos/host-component",
        ],
    },
});
