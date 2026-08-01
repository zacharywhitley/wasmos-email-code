import { defineConfig } from 'vite'

export default defineConfig({
  root: '.',
  // The runtime-guest wasm lives under `runtime-guest/` so it is
  // both the package's `./runtime-guest.wasm` export (see
  // package.json) AND the file Vite serves from `/` during dev — a
  // consumer bundling this package with Vite hits it via
  //   import runtimeGuestUrl from
  //     '@tegmentum/wasmos-browser/runtime-guest.wasm?url'
  // and the scaffold's own smoke page (index.html + src/smoke.mjs)
  // fetches it from the dev server root.
  publicDir: 'runtime-guest',
  server: {
    port: 5175,
    headers: {
      // Cross-origin isolation — required for SharedArrayBuffer and for
      // BigInt-in-imports in older browsers. The runtime-guest uses
      // regular WebAssembly.Memory (not SAB), but keeping the headers
      // on prevents surprises when someone enables threads.
      'Cross-Origin-Opener-Policy': 'same-origin',
      'Cross-Origin-Embedder-Policy': 'require-corp',
    },
  },
  build: {
    target: 'esnext',
    outDir: 'dist',
    rollupOptions: {
      // Two entry HTMLs — the scaffold smoke page at `/` and the
      // form-recovery demo at `/form-recovery/`.
      input: {
        smoke: new URL('./index.html', import.meta.url).pathname,
        'form-recovery': new URL('./form-recovery/index.html', import.meta.url).pathname,
      },
    },
  },
  optimizeDeps: {
    // Never let Vite try to pre-bundle any component-transpiled
    // artifacts — this scaffold is jco-free by design.
    exclude: ['@bytecodealliance/jco'],
  },
})
