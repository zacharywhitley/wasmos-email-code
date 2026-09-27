// @tegmentum/wasmos-browser — Slice 3 scaffold (2026-09-27).
//
// This file is a placeholder until the second-adapter Path B
// arc's Slice 3 wires the real wit-js-bindgen'd runtime-guest
// driver + the wasm-pack build output of wasmcm-runtime-guest.
//
// The eventual API surface (from second-adapter-path-b-recon.md
// §Q2) is:
//   * parseComponent(bytes) → ParsedComponent
//   * instantiateWithImports(parsed, imports) → Instance
//   * callExport(instance, name, args) → Promise<Value[]>
//
// Until Slice 3 lands, importing this package yields the sentinel
// below so a consumer can detect they're on a scaffold-only
// version.

export const SLICE = 3;
export const STATUS = "scaffold";
