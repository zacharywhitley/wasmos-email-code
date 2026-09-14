// Shoelace-parity example — Vite dev server on port 5196.
//
// Phase 2 acceptance for the @vela/shoelace adapter (Vela Styling IR
// third-party path). No wasm blobs to serve; the example is a static
// page rendered by two custom-element sources (Vela's <vela-button>
// and Shoelace's <sl-button>) under a single active Vela theme.
//
// Port note: the Delivery brief called for 5195, but that port is
// already occupied by the jspi-sw-probe example (see
// tests/browser/playwright.config.ts). 5188 and 5196 were free at
// the time this example landed; 5196 preserves the "adjacent to
// existing Styling IR examples" locality.

import { defineConfig } from "vite";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..");

export default defineConfig({
    root: HERE,
    server: {
        port: 5196,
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
        exclude: [
            "@vela/components-core",
            "@vela/shoelace",
            "@vela/theme-dark",
            "@vela/theme-high-contrast",
            "@vela/theme-light",
            "@wasmos/styling",
            "@wasmos/styling-css",
        ],
    },
});
