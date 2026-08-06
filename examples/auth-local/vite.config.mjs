// Vite config for the auth-local Phase-1 auth-showcase example.
//
// Proxies `/identity/*` and `/demo/*` to the axum backend running on
// http://127.0.0.1:8090 so the browser sees a same-origin page and the
// SameSite=Strict session cookie the wasmos-auth session middleware
// stamps rides on every fetch. Start the backend in one terminal with
// `pnpm -F @wasmos-examples/auth-local server`; start Vite in another
// with `pnpm -F @wasmos-examples/auth-local dev`.

import { defineConfig } from "vite";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));

export default defineConfig({
  root: HERE,
  server: {
    port: 5301,
    strictPort: true,
    proxy: {
      "/identity": {
        target: "http://127.0.0.1:8090",
        changeOrigin: false,
      },
      "/demo": {
        target: "http://127.0.0.1:8090",
        changeOrigin: false,
      },
    },
  },
  build: {
    target: "esnext",
    outDir: resolve(HERE, "dist"),
    emptyOutDir: true,
  },
});
