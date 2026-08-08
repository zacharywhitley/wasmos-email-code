// Vite config for the vela-dashboard example.
//
// Pure client-side — no backend, no wasm blob. Vite serves the
// static HTML + the ES-module entry that boots @vela/dashboard over
// the pre-compiled dashboard manifest emitted by
// scripts/build-dashboard.mjs into ./dist/.
//
// The `dist/` directory is BOTH the build-time output for
// engineering-metrics.dashboard.compiled.json AND the vite build
// target. The dashboard manifest is committed into dist/ via the
// package's `build` script running the compile step before `vite
// build`; the `start` / `dev` scripts run the same compile step so
// a fresh checkout has the JSON available on the first Vite tick.

import { defineConfig } from "vite";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..");

export default defineConfig({
    root: HERE,
    server: {
        port: 5312,
        strictPort: true,
        fs: {
            allow: [REPO_ROOT],
        },
    },
    build: {
        target: "esnext",
        outDir: "dist",
        emptyOutDir: false,
    },
    optimizeDeps: {
        // Same rationale as the sibling vela-chart example: keep
        // the pre-bundled surface out of `@wasmos/visualization` so
        // the <vela-chart> element's own module graph loads through
        // pnpm's workspace-linked node_modules unchanged.
        exclude: ["@wasmos/visualization"],
    },
});
