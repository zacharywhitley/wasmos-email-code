import { defineConfig } from 'vite'
import { resolve } from 'node:path'

// S13 #2 walking-skeleton harness. `@tegmentum/wasmos-browser` ships its own
// ESM + a ~1.7 MB `wasmcm_runtime_guest.wasm` and cannot be pre-bundled by
// esbuild; its wasm is served via the package's `./runtime-guest.wasm` export
// map + Vite's `?url` transform. The package is a `file:` dep to a sibling
// repo whose assets live outside the web/ root, so the fs allow-list must
// include that sibling path or vite 403s those fetches.
const here = import.meta.dirname

export default defineConfig({
  server: {
    port: 4319,
    fs: {
      allow: [
        here,
        resolve(here, '../../wit-js-bindgen/examples/wasmos-browser'),
      ],
    },
  },
  preview: { port: 4319 },
  optimizeDeps: {
    exclude: ['@tegmentum/wasmos-browser'],
  },
})
