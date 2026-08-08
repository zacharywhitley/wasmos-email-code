// vela-viz-ir example — Vite dev server on port 5202.
//
// D-018 Phase-3 visualization-IR showcase. The example loads a
// `.viz` source verbatim (Vite `?raw` import), compiles it in the
// browser via `@wasmos/visualization-ir`, and passes the compiled
// shape to a `<vela-chart>` via `setVisualization`.
//
// The same compiled shape would drive a canvas / WebGL / terminal
// renderer verbatim — the IR does not know about D3. Swapping the
// renderer is a Phase-4+ concern; this example shows the seam.

import { defineConfig } from "vite";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..");

export default defineConfig({
    root: HERE,
    server: {
        port: 5202,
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
        exclude: ["@wasmos/visualization", "@wasmos/visualization-ir"],
    },
});
