// Vite config for the auth-passkeys Phase-1 auth-showcase example.
//
// Proxies `/identity/passkeys/*` to the passkey-server backend. The
// backend crate wire-up (`crates/identity-passkeys/examples/auth_passkeys_server.rs`)
// is a PR-7 follow-up; see README.md for the wiring outline the follow-up
// commits will implement.

import { defineConfig } from "vite";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));

export default defineConfig({
  root: HERE,
  server: {
    port: 5302,
    strictPort: true,
    proxy: {
      "/identity": {
        target: "http://127.0.0.1:8091",
        changeOrigin: false,
      },
      "/demo": {
        target: "http://127.0.0.1:8091",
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
