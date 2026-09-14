// Vite config for the auth-oidc Phase-1 auth-showcase example.
//
// Proxies /identity/oidc/* to the axum backend on :8092. The mock OP
// runs in-process alongside the backend (see the follow-up notes in
// README.md).

import { defineConfig } from "vite";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));

export default defineConfig({
  root: HERE,
  server: {
    port: 5303,
    strictPort: true,
    proxy: {
      "/identity": {
        target: "http://127.0.0.1:8092",
        changeOrigin: false,
      },
      "/demo": {
        target: "http://127.0.0.1:8092",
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
