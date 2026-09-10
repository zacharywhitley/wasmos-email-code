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
  //
  // `./jspi` subpath entry ships the WebAssembly JSPI transport —
  // the recommended path on any runtime with `WebAssembly.Suspending`
  // (Cloudflare Workers, Node 22+, Chrome 128+). No `node:` imports
  // and no SharedArrayBuffer requirement, so it's safe for every
  // bundler to pull in on its own; kept as a separate entry because
  // consumers shouldn't be forced to pull the JSPI-specific comments
  // into their bundle when they're on the SAB path.
  //
  // `./workers-ws` subpath entry ships the Cloudflare-Workers-
  // specialized WebSocket transport — thin wrapper over the JSPI
  // transport with subrequest counting and a Durable Objects sibling.
  // Kept separate from `./jspi` because Workers consumers may pair it
  // with a non-JSPI HTTP path (KV, service bindings) and shouldn't be
  // forced to pull HTTP-JSPI code they aren't using; also flags the
  // Workers-specific documentation to bundlers targeting workerd.
  //
  // `./browser/continuity-only` subpath entry ships ONLY the continuity
  // + KV surface a nested-component embedder needs. Kept separate from
  // `./browser` because the full entry re-exports `ComponentLinker` and
  // friends from `host-js.ts`, which transitively pulls in `caps.ts` →
  // `@tegmentum/wasi-polyfill` static imports (roughly 700 KB of dead
  // surface for embedders that only wire continuity + KV). Cutting the
  // import chain here lets those embedders drop the entire wasi-polyfill
  // tree from their bundle.
  entry: [
    'src/index.ts',
    'src/node.ts',
    'src/browser.ts',
    'src/browser-continuity-only.ts',
    'src/jspi.ts',
    'src/workers-ws.ts',
  ],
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
