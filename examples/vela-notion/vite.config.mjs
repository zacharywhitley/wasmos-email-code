// Vite config for the vela-notion example.
//
// Pure client-side — no backend, no wasm-component blob. Vite serves
// the static HTML + the ES-module entry that mounts the demo. The
// seed JSON files under seed/ are imported directly (Vite transforms
// .json imports into ES modules). The loro-crdt npm dep pulls in a
// wasm binary; Vite's default asset handling emits it into the
// bundle.
//
// Port 5320 sits above vela-rich-text-demo's :5318 in the
// "non-standard" range tests/browser/global-setup.ts sweeps between
// runs. Kept distinct from :5317 (github-viewer), :5318 (rich-text-
// demo), :5319 (reserved for CMS) so a concurrent worktree agent
// doesn't race for the same port under strictPort:true.

import { defineConfig } from "vite";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import wasm from "vite-plugin-wasm";
import topLevelAwait from "vite-plugin-top-level-await";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..");

// loro-crdt's default entry uses the ESM wasm proposal — vite dev
// refuses to load it without `vite-plugin-wasm` (see the pre-transform
// error "ESM integration proposal for Wasm is not supported currently").
// The plugin handles both the `?init` shape and top-level-await
// invocation the loro bundler build relies on.
//
// vite-plugin-top-level-await is required because loro-crdt awaits
// the wasm instantiation at module scope; without it, the transform
// injects a top-level `await` into a chunk that targets a runtime
// which doesn't support it.
export default defineConfig({
    root: HERE,
    plugins: [wasm(), topLevelAwait()],
    server: {
        port: 5320,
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
