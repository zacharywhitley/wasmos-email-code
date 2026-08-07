// vela-chart example — Vite dev server on port 5199.
//
// D-018 Phase-1 reference-component showcase. No wasm blobs to
// serve; the example is a static page rendered by the
// <vela-chart> custom element from @wasmos/visualization. Its
// only mutation surfaces are the (JS) toggle button that emits an
// apply-delta and the (DOM) click handler that writes to the
// selection relation.

import { defineConfig } from "vite";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..");

export default defineConfig({
    root: HERE,
    server: {
        port: 5199,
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
    optimizeDeps: {
        exclude: ["@wasmos/visualization"],
    },
});
