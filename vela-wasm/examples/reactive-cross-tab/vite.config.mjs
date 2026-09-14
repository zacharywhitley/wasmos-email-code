// Vite config for the reactive-cross-tab example.
//
// Pure client-side. The whole point is to demonstrate that a page
// can adopt @vela/reactive's cross-document sync helper with one
// script tag — no backend, no wasm.

import { defineConfig } from "vite";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));

export default defineConfig({
  root: HERE,
  server: {
    port: 5311,
    strictPort: true,
  },
  build: {
    target: "esnext",
    outDir: "dist",
    emptyOutDir: true,
  },
  resolve: {
    alias: {
      // Point at the compiled dist so the workspace-topological
      // pnpm build order (which builds @vela/reactive first) can
      // resolve the subpath imports without a TypeScript loader.
      "@vela/reactive": resolve(HERE, "..", "..", "packages", "reactive", "dist", "index.js"),
    },
  },
});
