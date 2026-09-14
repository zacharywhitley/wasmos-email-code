// Material-parity example — Vite dev server on port 5197.
//
// Phase 2 acceptance for the @vela/material adapter (Vela Styling
// IR third-party path, D-007 Tier 2 / partial fit). No wasm blobs
// to serve; the example is a static page rendered by two custom-
// element sources (Vela's <vela-button> and Material Web's
// <md-*-button> family) under a single active Vela theme.
//
// Port note: the delivery brief nominated 5197 (5196 already taken
// by the shoelace-parity example — see tests/browser/playwright.config.ts).
// 5197 was free at landing time.

import { defineConfig } from "vite";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..");

export default defineConfig({
    root: HERE,
    server: {
        port: 5197,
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
            "@vela/material",
            "@vela/theme-dark",
            "@vela/theme-high-contrast",
            "@vela/theme-light",
            "@wasmos/styling",
            "@wasmos/styling-css",
        ],
    },
});
