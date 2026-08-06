// Vite config for the auth-enterprise-sso Phase-1 auth-showcase example.
//
// Proxies /identity/saml/* to the axum backend on :8093. The in-process
// SAML IdP + backend binary are a PR-7 follow-up (see README).

import { defineConfig } from "vite";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));

export default defineConfig({
  root: HERE,
  server: {
    port: 5304,
    strictPort: true,
    proxy: {
      "/identity": {
        target: "http://127.0.0.1:8093",
        changeOrigin: false,
      },
      "/demo": {
        target: "http://127.0.0.1:8093",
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
