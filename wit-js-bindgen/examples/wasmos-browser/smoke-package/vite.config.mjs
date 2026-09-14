import { defineConfig } from 'vite'

// Standalone Vite consumer — proves the package's export map (both
// the `.` barrel and the `./runtime-guest.wasm` asset) works from a
// project that has `@tegmentum/wasmos-browser` as a plain dependency
// (via `file:..` here; in the wild it would be an npm version range).
export default defineConfig({
  root: '.',
  server: { port: 5177 },
  optimizeDeps: {
    // Never pre-bundle the scaffold: doing so would inline the wasm
    // asset import URL, which we want the browser to see as a real
    // static asset request. This mirrors what other consumers will
    // need in their own vite configs.
    exclude: ['@tegmentum/wasmos-browser'],
  },
  build: { target: 'esnext' },
})
