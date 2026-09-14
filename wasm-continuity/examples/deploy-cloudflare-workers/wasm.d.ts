// Ambient module declarations for the two wasm bundler paths.
//
// `.wasm`      — Wrangler `CompiledWasm` rule → `WebAssembly.Module`.
//                Used for the runtime-guest core module: we hand this
//                to `bootRuntimeGuest` which links it into a live
//                `WebAssembly.Instance` with the transport + embedder
//                callbacks imports satisfied.
//
// `.wasmbin`   — Wrangler `Data` rule → `ArrayBuffer` of raw bytes.
//                Used for componentized workloads (form-recovery here):
//                `wasmcm_parse_v2` inside the runtime-guest reads
//                bytes from guest memory to parse the component, and
//                a compiled `WebAssembly.Module` has no round-trip
//                back to its source bytes.
declare module '*.wasm' {
  const value: WebAssembly.Module;
  export default value;
}
declare module '*.wasmbin' {
  const value: ArrayBuffer;
  export default value;
}
// v3 compressed variants — the Wrangler `Data` rule (extended in
// `wrangler.jsonc`) matches these too. Bytes on disk are
// brotli-/gzip-compressed; the loader decompresses at boot via
// `DecompressionStream`.
declare module '*.wasmbin.br' {
  const value: ArrayBuffer;
  export default value;
}
declare module '*.wasmbin.gz' {
  const value: ArrayBuffer;
  export default value;
}
// `.wasmmod` — Wrangler `CompiledWasm` rule too, but disambiguated
// from the runtime-guest `.wasm` glob so wrangler.jsonc can hand
// the decomposed core-module sidecars (from wasmcm-decompose) to a
// per-file rule without every random `.wasm` in `wasm/` being
// re-classified. Same ambient module shape as `.wasm`.
declare module '*.wasmmod' {
  const value: WebAssembly.Module;
  export default value;
}
declare module '*.json' {
  const value: unknown;
  export default value;
}
