import { defineConfig } from 'vite'
import { resolve } from 'node:path'

// S13 #2 walking-skeleton harness. Two sibling packages ship their own
// ESM + wasm and cannot be pre-bundled by esbuild:
//   * `@tegmentum/wasi-polyfill` — the jco-based runtime being migrated
//     off; still consumed by the slices that have not yet been ported
//     to wasmos-browser (BrowserRuntime, control.ts, worker.ts,
//     auto-component.ts). Removed when the last consumer migrates.
//   * `@tegmentum/wasmos-browser` — the runtime-guest boot scaffold
//     the migration is landing on; its ~1.7 MB
//     `wasmcm_runtime_guest.wasm` is served via the package's
//     `./runtime-guest.wasm` export map + Vite's `?url` transform.
// Both are `file:` deps to sibling repos, and each carries its own
// wasm assets outside the web/ root — the fs allow-list must include
// both sibling paths or vite 403s those fetches.
const here = import.meta.dirname

export default defineConfig({
  server: {
    port: 4319,
    fs: {
      allow: [
        here,
        resolve(here, '../../wasi-polyfill'),
        resolve(here, '../../wit-js-bindgen/examples/wasmos-browser'),
      ],
    },
  },
  preview: { port: 4319 },
  optimizeDeps: {
    exclude: [
      '@tegmentum/wasi-polyfill',
      '@tegmentum/wasmos-browser',
      '@bytecodealliance/jco',
    ],
  },
})
