// Vite config for the reactive-counter example.
//
// Pure client-side — no backend, no wasm to serve. The whole point
// is to demonstrate that a page can adopt @vela/reactive with one
// script tag and no build system beyond "serve the file."

import { defineConfig } from "vite";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));

export default defineConfig({
  root: HERE,
  server: {
    port: 5310,
    strictPort: true,
  },
  build: {
    target: "esnext",
    outDir: "dist",
    emptyOutDir: true,
  },
  resolve: {
    alias: {
      // Point at the compiled dist so `pnpm build` in the workspace
      // (which runs after @vela/reactive builds via topological
      // ordering) can resolve the subpath imports without ts-loader.
      "@vela/reactive": resolve(HERE, "..", "..", "packages", "reactive", "dist", "index.js"),
    },
  },
});
