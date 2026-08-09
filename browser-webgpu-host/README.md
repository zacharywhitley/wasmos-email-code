# browser-webgpu-host

Standalone [wasmtime](https://github.com/bytecodealliance/wasmtime)
host that provides the `browser:webgpu@0.8.0` interfaces defined in
[`../webgpu.wit`](../webgpu.wit), backed by native GPU adapters
through the [`wgpu`](https://github.com/gfx-rs/wgpu) crate.

Purpose: give WebAssembly components that were compiled against
`browser:webgpu@0.8.0` a way to run outside a browser — on native
Linux/macOS/Windows via wasmtime + wgpu — with the *same* WIT
contract they satisfy in the browser lane. That symmetry is what
makes the WIT surface a portable one: a component authored once
runs unchanged against either host.

## Status

Scaffold — the crate compiles, the wit-bindgen macro expands, the
resource handle table maps to `wgpu` handles, and every WIT method
has a stub. **No method is implemented yet.** Per-method
implementation lands in a follow-up milestone.

## Layout

```
browser-webgpu-host/
├── Cargo.toml
├── README.md
├── TOOLCHAIN.md          Pinned toolchain versions + rationale
├── src/
│   ├── lib.rs            Public API — HostState, run() entry
│   ├── main.rs           Standalone binary — wasi:cli/run consumer
│   ├── bindings.rs       wasmtime::component::bindgen! expansion
│   ├── handle_table.rs   wgpu Instance/Adapter/Device/… table
│   └── impls/            Per-interface host trait implementations
│       └── mod.rs
└── tests/
    └── smoke.rs
```

## Sibling references

- WIT contract: [`../webgpu.wit`](../webgpu.wit) —
  `browser:webgpu@0.8.0`
- Sibling browser-lane implementation (JS): the cognition project
  ships a hand-written JS satisfier of the same WIT against the
  browser's own WebGPU. This crate is the *native* counterpart of
  that satisfier — different backend, identical contract.
- `wgpu` API docs: <https://docs.rs/wgpu/26.0.1>

## Build

```sh
cargo build -p browser-webgpu-host
```

## Run

```sh
cargo run -p browser-webgpu-host -- <path/to/component.wasm>
```

The binary loads a wasm component that imports
`browser:webgpu/gpu@0.8.0` (typically composed alongside a
`wasi:cli/run` export), constructs a wgpu-backed host, links the
imports, and runs it to completion.

## Async model

WebGPU exposes several async operations (`buffer.mapAsync`,
`queue.onSubmittedWorkDone`, `adapter.requestDevice`). This host
uses a **block-on-completion** model via `pollster::block_on` —
each WIT call runs to completion synchronously on the caller
thread. This matches the ergonomics of a WIT world whose functions
are declared sync (as `browser:webgpu@0.8.0` is) and avoids the
JSPI-style suspension complexity of the browser lane. Cost: the
guest thread blocks on GPU work rather than yielding; acceptable
for the current inference / rendering workloads this host targets.
