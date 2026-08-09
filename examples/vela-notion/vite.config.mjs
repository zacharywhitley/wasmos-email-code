// Vite config for the vela-notion example.
//
// Pure client-side — no backend, no wasm-component blob. Vite serves
// the static HTML + the ES-module entry that mounts the demo. The
// seed JSON files under seed/ are imported directly (Vite transforms
// .json imports into ES modules). The loro-crdt npm dep pulls in a
// wasm binary; Vite's default asset handling emits it into the
// bundle.
//
// Port 5320 sits above vela-rich-text-demo's :5318 in the
// "non-standard" range tests/browser/global-setup.ts sweeps between
// runs. Kept distinct from :5317 (github-viewer), :5318 (rich-text-
// demo), :5319 (reserved for CMS) so a concurrent worktree agent
// doesn't race for the same port under strictPort:true.

import { defineConfig } from "vite";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..");

export default defineConfig({
    root: HERE,
    server: {
        port: 5320,
        strictPort: true,
        fs: {
            allow: [REPO_ROOT],
        },
    },
    build: {
        target: "esnext",
        outDir: "dist",
        emptyOutDir: true,
    },
    // loro-crdt ships a wasm blob via ESM. Vite's optimizeDeps
    // sometimes chokes on wasm-shaped deps; excluding it forces the
    // native ESM path.
    optimizeDeps: {
        exclude: ["loro-crdt"],
    },
});
