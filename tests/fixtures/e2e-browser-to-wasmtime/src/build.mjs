// One-shot esbuild bundle of the browser harness. Called from the Rust
// orchestrator's preflight (`ensure_bundle_built`) and manually via
// `npm run build`.
//
// # Aliasing
//
// The shared runtime-guest loader and embedder-callbacks under
// `~/git/wit-js-bindgen/examples/wasmos-embedder/src/` statically import
// two Node builtins (`node:fs/promises` for a `readFile` helper the
// browser flow never calls; `node:crypto` for `randomFillSync` inside a
// codepath the counter workload never exercises). We stub both with
// browser-safe shims so the bundle links; a `banner` polyfills
// `process.hrtime.bigint` so the unused `nowMonotonicNs` export can
// still be referenced without an undefined-global crash.
//
// The shared `../e2e-node-to-wasmtime/src/continuity-provider.mjs`
// imports the `/node` subpath of `@tegmentum/wasmos-host-js`. The class
// names are identical across `/node` and `/browser` — we alias one to
// the other so the file can be reused verbatim by the browser bundle.

import { build } from "esbuild";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const FIXTURE_ROOT = resolve(HERE, "..");

// Explicit-onResolve plugin — esbuild's `alias` field misroutes bare
// package specifiers that only appear inside `await import(...)`
// (specifically `@bytecodealliance/jco` in wasi-polyfill). Redirecting
// them via a plugin's `onResolve` hook works for both static and dynamic
// import specifiers uniformly.
function aliasPlugin(map) {
  return {
    name: "alias-shims",
    setup(pluginBuild) {
      for (const [specifier, target] of Object.entries(map)) {
        // Anchor to a start/end match so `fs/promises` doesn't clobber a
        // hypothetical `./fs/promises/foo`.
        const filter = new RegExp(
          `^${specifier.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}$`,
        );
        pluginBuild.onResolve({ filter }, () => ({ path: target }));
      }
    },
  };
}

const banner = `
// Injected by tests/fixtures/e2e-browser-to-wasmtime/src/build.mjs.
// Polyfills process.hrtime.bigint — the shared embedder-callbacks module
// references it statically (via a helper never called on the counter
// workload flow), and bundling for the browser drops \`process\` unless
// we hand-shim it. performance.now() has ms resolution; we scale to
// nanos so any accidental caller gets a monotonic-ish value.
if (typeof globalThis.process === 'undefined') {
  globalThis.process = { env: {}, hrtime: { bigint: () => BigInt(Math.round(performance.now() * 1e6)) } };
} else if (!globalThis.process.hrtime) {
  globalThis.process.hrtime = { bigint: () => BigInt(Math.round(performance.now() * 1e6)) };
}
`;

const result = await build({
  entryPoints: [resolve(FIXTURE_ROOT, "src/browser-main.mjs")],
  bundle: true,
  format: "esm",
  platform: "browser",
  target: "chrome120",
  outfile: resolve(FIXTURE_ROOT, "dist/bundle.mjs"),
  sourcemap: "inline",
  logLevel: "warning",
  metafile: true,
  alias: {
    "@tegmentum/wasmos-host-js/node": "@tegmentum/wasmos-host-js/browser",
  },
  plugins: [
    aliasPlugin({
      "node:fs/promises": resolve(FIXTURE_ROOT, "src/shims/fs.mjs"),
      // wasi-polyfill's `introspectFile` / `writeManifest` use the bare
      // `fs/promises` alias (no `node:` prefix); esbuild treats it as a
      // separate specifier, so alias it too.
      "fs/promises": resolve(FIXTURE_ROOT, "src/shims/fs.mjs"),
      "node:crypto": resolve(FIXTURE_ROOT, "src/shims/crypto.mjs"),
      // wasi-polyfill's `introspect()` dynamically imports jco; the counter
      // workload never reaches that codepath but esbuild still resolves the
      // literal specifier at bundle time.
      "@bytecodealliance/jco": resolve(FIXTURE_ROOT, "src/shims/jco.mjs"),
    }),
  ],
  banner: { js: banner },
});

const outSize = Object.values(result.metafile.outputs).reduce(
  (acc, o) => acc + (o.bytes ?? 0),
  0,
);
// eslint-disable-next-line no-console
console.log(`[build] bundle written -> dist/bundle.mjs (${outSize} bytes)`);
