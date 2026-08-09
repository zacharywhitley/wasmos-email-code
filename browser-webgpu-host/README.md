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

`browser:webgpu@0.8.0` declares every function synchronous —
`future<T>` return types are avoided by design so the same WIT
surface can be satisfied by both a browser and a native host
without splitting the guest ABI. Underneath the synchronous
signature, however, four WebGPU operations are inherently
asynchronous: `request-adapter`, `request-device`,
`on-submitted-work-done`, and `map-async`. This host reconciles
those two facts with a **block-on-completion** model on the host
side.

**Choice.** Every call that would return a `Promise` in the
JavaScript WebGPU API runs to completion synchronously on the
caller thread before the host returns. Implementation shape:

- `request-adapter` / `request-device`: `pollster::block_on(...)`
  around `wgpu::Instance::request_adapter` and
  `wgpu::Adapter::request_device`. These futures complete in a
  bounded time on any live wgpu backend.
- `on-submitted-work-done`: `queue.on_submitted_work_done(cb)` is
  fired-and-driven via `device.poll(PollType::Wait)`; the host
  parks on the callback and returns `success` once wgpu signals.
- `map-async`: `buffer.slice(..).map_async(mode, cb)` is paired
  with an `mpsc::channel`; the host calls
  `instance.poll_all(true)` to drive the device queue, then
  `rx.recv()` to block until the callback fires. Same shape as
  the compute smoke test in `tests/compute_smoke.rs`.

**Why this works for the standalone host.** wasmtime hosts a
wasm component in a native thread the host controls; blocking
that thread on a wgpu future is invisible to the guest — from
inside the wasm, the WIT call is a plain sync function that
takes a while. There is no cooperative scheduler to starve. The
JSPI-suspend browser lane is the mirror image of this: JS awaits
the same underlying `Promise` and unwinds the wasm stack via
JSPI, so from the guest's point of view *both* lanes look
identical (a sync WIT call that eventually returns).

**Why this decision was safe.** The choice was locked in at
M15.5 (see `docs/milestone-15-api-mapping.md §5.5` in the
cognition repo) and the M18.5 compute-path implementation
confirmed the wgpu API surface actually supports it — the
compute smoke test round-trips a real GPU submission using
exactly this pattern.

**Follow-up (not needed today).** If a future wgpu backend
starts requiring futures that cannot complete without the host
also driving a real event loop (unlikely on native but possible
on some browser-adjacent backends), the escape hatch is to
switch this host to `wasmtime::Config::async_support(true)`,
regenerate the WIT with `future<T>` return types on the four
async operations, and adopt an async runtime (tokio) for the
host trait bodies. That change would break WIT compatibility
with the browser lane, so it is a last resort — the browser
lane's JSPI approach lets the sync-typed WIT keep working
against real async GPU work today.
