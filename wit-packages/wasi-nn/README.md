# wasi:nn — vendored WIT from `WebAssembly/wasi-nn`

The interface definition for `wasi:nn@0.2.0-rc-2024-10-28` — the
WebAssembly CG's Phase-2 machine-learning inference proposal, and the
standard interface every non-cognition wasm-ML consumer already imports
against (wasmtime ships four host-linked backends: OpenVINO, ONNX
Runtime, PyTorch, TensorFlow-Lite; WAMR ships more; downstream
edge-inference / agent-framework stacks target it).

Cognition **vendors** this WIT rather than authoring its own — see
[`docs/milestone-16-plan.md`](../../docs/milestone-16-plan.md) for the
milestone shipping the first *browser-side* `wasi:nn` implementation
(a wasm satisfier atop the M14/M15 tvm-runtime-component + browser:webgpu
compute path). There should not be two wasi:nn WITs in the org.

## Source of truth

- Repo: [`WebAssembly/wasi-nn`](https://github.com/WebAssembly/wasi-nn)
- Pinned commit: `71320d95b8c6d43f9af7f44e18b1839db85d89b4`
- Interface version: `wasi:nn@0.2.0-rc-2024-10-28` (main HEAD as of
  2024-10-28; the spec has been quiet ~15 months at vendor time — a
  stable pin).
- Upstream file: `wit/wasi-nn.wit` (single-file WIT — all four
  interfaces + one world declaration in one file).
- Vendored at: 2026-08-08 (Milestone 16.1).

The pin is documentation of the exact source. Bumps land as a fresh
byte-copy of the pinned file, a SHA update in this README, and a
milestone-plan or completion-doc note recording the reason. Never
track HEAD. Wasi-nn is Phase-2 in the WebAssembly CG; the interface has
already gone through multiple shape iterations (early witx era → wit
era → current shape), and even inside the current wit era method
signatures + error-variant enumerations have moved. The pin is our
insulation.

## Interfaces contained

The single vendored file declares one package with four interfaces + a
spec-defined example world:

- `interface tensor` — `tensor` resource + `tensor-type` enum
  (`FP16, FP32, FP64, BF16, U8, I32, I64`) + `tensor-dimensions` +
  `tensor-data` type aliases.
- `interface graph` — `graph` resource + `graph-encoding` enum
  (`openvino, onnx, tensorflow, pytorch, tensorflowlite, ggml,
  autodetect`) + `execution-target` enum (`cpu, gpu, tpu`) + top-level
  `load(...)` and `load-by-name(...)` functions.
- `interface inference` — `graph-execution-context` resource with a
  single `compute(inputs: list<named-tensor>) -> result<list<named-tensor>,
  error>` method. `named-tensor = tuple<string, tensor>`.
- `interface errors` — `error` resource + `error-code` enum (nine
  arms: `invalid-argument, invalid-encoding, timeout, runtime-error,
  unsupported-operation, too-large, not-found, security, unknown`).
- `world ml` — spec-defined example world importing all four. The
  M16 satisfier declares a mirror world with `export` instead of
  `import` on the same four interfaces.

Verified with `wasm-tools component wit wit-packages/wasi-nn/wit/wasi-nn.wit`:
the package resolves cleanly with no unresolved transitive `use`
edges — wasi:nn's cross-interface `use` chains
(`graph` uses `errors.{error}`, `tensor.{tensor}`,
`inference.{graph-execution-context}`; `inference` uses
`errors.{error}`, `tensor.{tensor}`) all resolve within the single
file. **No wasi:io / wasi:clocks / wasi:filesystem transitive
vendoring required.**

## Ownership split

This directory ships **the WIT and nothing else** (mirrors the
`host-onnx-runtime` / `host-tvm-runtime` / `browser-webgpu` neutral-
package pattern). The runtime implementation is provided by a wasm
component:

- **cognition** — provides the wasm-side satisfier at
  [`crates/wasi-nn-tvm-component/`](../../crates/wasi-nn-tvm-component/)
  (M16 deliverable). Exports the four wasi:nn interfaces; imports
  `host:tvm-runtime/runtime@0.1.0`; composed via `wac plug` atop the
  M15 tvm-runtime-component + browser:webgpu pipeline. **Unlike the
  browser-webgpu case, there is no JS host implementation** — wasi:nn
  is satisfied entirely inside the wasm graph, so the JS router lane
  is unchanged from M15.
- **WebAssembly/wasi-nn** — is the authoritative WIT source, versioned
  there, bumped there. Cognition consumes; it does not author. See
  M16 §7.4 for the follow-up under which cognition may propose a
  `precompiled` / `tvm` encoding-arm extension upstream once the
  M16 satisfier ships production evidence for the compile-first-
  backend use case.

## Layout

```
wit-packages/
  wasi-nn/
    wit/
      wasi-nn.wit   — the vendored package definition (byte-copy of
                      WebAssembly/wasi-nn's wit/wasi-nn.wit at the
                      pinned SHA above)
    README.md       — this file
```

Cognition's `wit/deps/wasi-nn/wasi-nn.wit` is a symlink to the file
above so cargo-component path-deps and the
`crates/wasi-nn-tvm-component` build resolve the interface through the
existing `wit/deps/` walk (matches `host-onnx-runtime` /
`host-tvm-runtime` / `browser-webgpu`).

## Positioning inside ADR-0004

`wasi:nn` is an ADR-0004 Layer-3 surface — the standardized
consumer-facing interface that sits atop the Layer-2 portable
capability (`tegmentum:ai/inference`) and Layer-1 runtime primitive
(`host:tvm-runtime`). The M16 satisfier imports Layer-1 directly
(per M16.2's internal-seam decision: thinnest adapter, no
tegmentum-vocabulary leakage) and exports the wasi:nn surface. Two
consumer-facing surfaces coexist post-M16: `tegmentum:ai/inference`
(cognition-authored, owns bundle autodetect + shape reconciliation +
metadata sidecars) and `wasi:nn` (ecosystem-standard, additive; does
not deprecate the tegmentum surface — see M16 §1 non-goals).
