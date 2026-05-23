import { defineConfig } from 'vite'
import { resolve } from 'node:path'

// S13 #2 walking-skeleton harness. jco's browser transpiler (pulled in by the
// polyfill's RuntimeBindgen) and the polyfill itself ship their own ESM + wasm;
// excluding them from dep pre-bundling lets vite serve them as-is rather than
// having esbuild choke on the embedded wasm.
//
// `@tegmentum/wasi-polyfill` is a symlinked sibling repo (file: dep), and jco's
// own bindgen `.core.wasm` lives under that repo's node_modules — outside the
// web/ root — so the fs allow-list must include it or vite 403s those fetches.
const here = import.meta.dirname

export default defineConfig({
  server: {
    port: 4319,
    fs: { allow: [here, resolve(here, '../../wasi-polyfill')] },
  },
  preview: { port: 4319 },
  optimizeDeps: {
    exclude: ['@tegmentum/wasi-polyfill', '@bytecodealliance/jco'],
  },
})
