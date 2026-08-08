// Vite config for the vela-chat example.
//
// Pure client-side — no backend, no wasm blob. Vite serves the
// static HTML + the ES-module entry that mounts the demo. The seed
// JSON files under seed/ are imported directly (Vite transforms
// .json imports into ES modules).
//
// Port 5315 sits above vela-kanban's :5314 in the "non-standard"
// range tests/browser/global-setup.ts sweeps between runs. Kept
// distinct from :5312 (dashboard), :5313 (router-demo), and :5314
// (kanban) so a concurrent worktree agent doesn't race for the
// same port under strictPort:true.

import { defineConfig } from "vite";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..");

export default defineConfig({
    root: HERE,
    server: {
        port: 5315,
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
