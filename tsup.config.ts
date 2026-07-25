import { defineConfig } from 'tsup'

export default defineConfig({
  // `./node` subpath entry ships the Node-only transport separately
  // so browser / Cloudflare Workers bundlers pulling only the default
  // entry never trip over the `node:worker_threads` import.
  entry: ['src/index.ts', 'src/node.ts'],
  format: ['esm'],
  dts: true,
  clean: true,
  // Code-splitting on so shared modules (host-js.ts holds the mutable
  // `_httpFetchImpl` slot) resolve to a SINGLE chunk imported by both
  // `dist/index.js` and `dist/node.js`. Without splitting each entry
  // gets its own bundled copy of the state, and calling
  // `enableHttpForNodeWorker()` (in dist/node.js) leaves the fetch
  // impl referenced by `makeHttpImports()` (in dist/index.js) still
  // pointing at the stub.
  splitting: true,
  sourcemap: true,
  target: 'es2022',
  external: ['@tegmentum/wasi-polyfill', 'node:worker_threads'],
})
