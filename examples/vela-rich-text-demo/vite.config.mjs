// Vite config for the vela-rich-text-demo example.
//
// Pure client-side - Lexical + Vela's block registry + an in-memory
// document store; no backend, no wasm.
//
// Port 5318 continues the "non-standard example range" pattern:
//   :5312 vela-dashboard
//   :5313 vela-router-demo
//   :5314 vela-kanban
//   :5315 vela-chat
//   :5316 code-render-demo
//   :5317 vela-github-viewer
//   :5318 vela-rich-text-demo   <- here

import { defineConfig } from "vite";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..");

export default defineConfig({
    root: HERE,
    server: {
        port: 5318,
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
