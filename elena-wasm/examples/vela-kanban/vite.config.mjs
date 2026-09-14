// Vite config for the vela-kanban example.
//
// Pure client-side — no backend, no wasm blob. Vite serves the
// static HTML + the ES-module entry that mounts the demo. The seed
// JSON files under seed/ are imported directly (Vite transforms
// .json imports into ES modules).
//
// Port 5314 sits above the vela-dashboard example's :5312 and the
// vela-router-demo's :5313 in the "non-standard" range that
// tests/browser/global-setup.ts sweeps between runs.

import { defineConfig } from "vite";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..");

export default defineConfig({
    root: HERE,
    server: {
        port: 5314,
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
});
