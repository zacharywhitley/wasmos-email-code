// Vite config for the vela-github-viewer example.
//
// Pure client-side — no backend, no wasm blob. Vite serves the
// static HTML + the ES-module entry that mounts the demo. The seed
// JSON files under seed/ are imported directly (Vite transforms
// .json imports into ES modules).
//
// Port 5317 sits above the prior Phase-3 rewrite demos (:5312
// dashboard, :5313 router-demo, :5314 kanban, :5315 chat, :5316
// reserved) in the "non-standard" range that
// tests/browser/global-setup.ts sweeps between runs. Kept distinct
// so a concurrent worktree agent doesn't race for the same port
// under strictPort:true.
//
// Vite dev + preview both honor SPA fallback (any 404 falls to
// index.html) which is what makes deep-links like
// `/wasmos/vela/blob/main/src/greet.ts` land on the client router
// instead of 404'ing at the server.

import { defineConfig } from "vite";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..");

export default defineConfig({
    root: HERE,
    appType: "spa",
    server: {
        port: 5317,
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
