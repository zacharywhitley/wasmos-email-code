// Workers-lane barrel for the runtime-guest scaffold. Mirrors the
// browser-lane barrel at
// `~/git/wit-js-bindgen/examples/wasmos-browser/src/index.mjs` — the
// only substantive delta is that on Workers we hand in a
// `WebAssembly.Module` (from Wrangler's `CompiledWasm` rule) rather
// than raw bytes fetched from a URL. `bootRuntimeGuest` in the loader
// now accepts either shape; the fetch-from-URL convenience helper is
// dropped here because Workers isolates cannot fetch their own
// bundled assets.

export {
  bootRuntimeGuest,
  RuntimeGuestError,
  // Build-time-bundled core-module pre-registration surface. On
  // Cloudflare Workers this is the only supported route into
  // `host-compile` — dynamic `new WebAssembly.Module(...)` calls
  // are banned by workerd. See wasmcm-decompose in wasm-cm for the
  // build-time half of the flow.
  preRegisterPrecompiledModules,
  hostRegisterPrecompiledModule,
  // v3 (Task-97) compression helpers. `decompressStrippedWithManifest`
  // reads the manifest's `compression` field and pipes the stripped
  // bytes through the matching `DecompressionStream`; returns raw
  // bytes ready for `driver.parseComponent`.
  decompressStrippedWithManifest,
  decompressWithStream,
} from './wasmcm-runtime-guest-loader.mjs';
