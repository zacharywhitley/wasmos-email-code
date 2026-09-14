// Vite config for the auth-reactive-badge example.
//
// Pure client-side — no backend, no WasmOS, no real IdP. The point
// is to show a static HTML page adopting @vela/auth-reactive with
// an inline fake auth runtime and one `derive` binding.

import { defineConfig } from "vite";
import { dirname } from "node:path";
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
  // No custom aliases. pnpm's workspace linking + each package's
  // `exports` field resolves both `@vela/reactive` and
  // `@vela/reactive/graph` (used transitively by @vela/auth-reactive)
  // without any Vite-side wiring. Aliasing to a specific dist file
  // is what the reactive-counter example does, but that path breaks
  // subpath imports the moment a downstream package uses them.
});
