// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Vite config for @tegmentum/zenoh-wasm.
//
// Config knobs learned the hard way while wiring this up:
//
//   1. `optimizeDeps.exclude` — Vite's dep-optimizer (esbuild-based) tries
//      to pre-bundle every dependency for the dev server. If it grabs
//      @tegmentum/zenoh-wasm it rewrites `new URL('./session.core.wasm',
//      import.meta.url)` into an esbuild-generated stub and the wasm
//      files never reach the browser. Excluding forces Vite to serve the
//      package's files as-is; production `vite build` (rollup) handles
//      the `new URL(..., import.meta.url)` shape natively.
//
//   2. `assetsInclude: ['**/*.wasm']` — Vite already knows about .wasm,
//      but this makes the intent explicit and belt-and-suspenders for
//      Rollup's asset pipeline (`emitFile({ type: 'asset' })`).
//
//   3. `build.target: 'esnext'` — the wrapper uses top-level await AND
//      calls `new WebAssembly.Suspending(...)`. Vite's default target
//      lowers TLA when browsers support it natively; forcing esnext
//      keeps the output flat and matches the JSPI browser floor
//      (Chrome 137 / Firefox 141 / Node 22.4) exactly.
//
//   4. `server.fs.allow` — the package is installed via `file:../../..`,
//      which in modern npm becomes a symlink into
//      `node_modules/@tegmentum/zenoh-wasm/` (target: the wrapper
//      package). Vite's default fs-allow is the project root, but the
//      symlink target is OUTSIDE that root, so Vite refuses to serve
//      the runtime/*.wasm files. Widening fs.allow to the workspace
//      root fixes it. Registry-installed (non-file:) consumers won't
//      hit this — node_modules would live inside the project root.
//
//   5. `server.headers` — cross-origin isolation is NOT required for
//      JSPI, but is required for `SharedArrayBuffer`. This wrapper
//      does not need SAB today; the headers are commented for future
//      reference only.

import { defineConfig } from 'vite';

export default defineConfig({
    // Force Vite to skip the wrapper (and its runtime) in dep-pre-bundle
    // so `new URL('./session.core.wasm', import.meta.url)` stays intact.
    optimizeDeps: {
        exclude: [
            '@tegmentum/zenoh-wasm',
            '@bytecodealliance/preview2-shim/cli',
            '@bytecodealliance/preview2-shim/clocks',
            '@bytecodealliance/preview2-shim/filesystem',
            '@bytecodealliance/preview2-shim/io',
            '@bytecodealliance/preview2-shim/random',
        ],
    },
    assetsInclude: ['**/*.wasm'],
    build: {
        target: 'esnext',
        // Emit each wasm file uncompressed alongside the JS bundle.
        // Default is fine but pinned for clarity.
        assetsInlineLimit: 0,
        rollupOptions: {
            // Silence a Rollup warning about the wrapper's dynamic
            // `import('../runtime/wasm/session.js')` — the target IS in
            // the graph; we just don't want it split into a chunk we
            // then have to name.
            output: {
                inlineDynamicImports: false,
            },
        },
    },
    server: {
        port: 5173,
        strictPort: true,
        fs: {
            // Allow serving files from the workspace root so the symlinked
            // wrapper (via `file:` dep) can hand back its wasm siblings.
            // Four levels up: bundlers/vite → bundlers → examples →
            // zenoh-wasm-npm-package → crates → workspace root.
            allow: ['../../../../..'],
        },
        // Uncomment if you later need SharedArrayBuffer (JSPI does not):
        // headers: {
        //     'Cross-Origin-Opener-Policy': 'same-origin',
        //     'Cross-Origin-Embedder-Policy': 'require-corp',
        // },
    },
});
