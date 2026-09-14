// Vite config for the code-render-demo example.
//
// Pure client-side — no backend, no wasm. Vite serves the static
// HTML + the ES-module entry that imports @vela/code-render and
// paints both panels.
//
// Port 5316 continues the "non-standard example range" pattern:
//   :5312 vela-dashboard
//   :5313 vela-router-demo
//   :5314 vela-kanban
//   :5315 vela-chat
//   :5316 code-render-demo   ← here

import { defineConfig } from "vite";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..");

export default defineConfig({
    root: HERE,
    server: {
        port: 5316,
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
