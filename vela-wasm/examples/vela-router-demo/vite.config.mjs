// Vite config for the vela-router-demo example.
//
// Pure client-side — no backend, no WasmOS, no real IdP. Static
// HTML + one <script type="module"> that boots the router, the
// bridge cells, and the derive bindings.

import { defineConfig } from "vite";
import { dirname } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));

export default defineConfig({
  root: HERE,
  server: {
    port: 5313,
    strictPort: true,
  },
  build: {
    target: "esnext",
    outDir: "dist",
    emptyOutDir: true,
  },
  // No custom aliases — pnpm's workspace linking + each package's
  // `exports` field resolves both `@vela/router` and its subpath
  // exports (`/guards`, `/browser-history`, ...) without any
  // Vite-side wiring.
});
