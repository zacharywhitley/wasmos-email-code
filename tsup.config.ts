import { defineConfig } from 'tsup'

export default defineConfig({
  // `./node` subpath entry ships the Node-only transport separately
  // so browser / Cloudflare Workers bundlers pulling only the default
  // entry never trip over the `node:worker_threads` import.
  //
  // `./browser` subpath entry ships the Web-Worker + SharedArrayBuffer
  // transport separately — no `node:` imports, so it's safe for
  // browser bundlers to pull in on its own. Kept separate from the
  // default entry so Cloudflare Workers builds (which stay on the
  // http-stub in the default entry) don't accidentally reach for
  // APIs (SharedArrayBuffer, Worker) that workerd doesn't support.
  entry: ['src/index.ts', 'src/node.ts', 'src/browser.ts'],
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
