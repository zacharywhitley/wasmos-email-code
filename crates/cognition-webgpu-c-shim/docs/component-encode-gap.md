# Component-encoding gap — CLOSED 2026-09-15

## TL;DR (final state)

**The gap is closed.** Every mainline `browser:webgpu/gpu@0.9.0`
and cabi_realloc-requiring extension import routes through
wit-bindgen 0.62 generated bindings. Strict component encoding
succeeds:

```
wasm-tools component embed <wit> --world shim <core> -o <embedded>
wasm-tools component new <embedded> -o <component>
wasm-tools validate <component>              # accepts
```

Result: a valid 5.3 MB `.component.wasm` with proper resource
types (`adapter`, `device`, `buffer`, `command-encoder`,
`compute-pass-encoder`, `command-buffer`, `shader-module`,
`pipeline-layout`, `bind-group`, `bind-group-layout`,
`compute-pipeline`, `sampler`, `texture`, `texture-view`,
`query-set`), full import wiring against `browser:webgpu/*`
+ `browser:webgpu-ext/*` + `wasi:*`, and 96 `wgpu*` C
exports.

Path D's component-encoding story is complete. `wac plug` and
`wasmos-compose` strict-validation flows now work on the shim's
output.

## Original framing (historical)

The shim's core wasm build (`cargo build --target
wasm32-wasip2`) uses `--skip-wit-component` in `build.rs` so
the module ships as plain core wasm. Attempting to
standalone-encode it as a component via
`wasm-tools component embed` + `component new` fails because
the shim's hand-rolled `#[link]` extern shapes diverge from
canonical WIT ABI for ~30 sites.

## Why this doesn't block Path D

**Standalone strict component encoding is NOT on the critical
path** for the actual browser deploy.  `scripts/js-load-smoke
.mjs` proves the shim's core wasm loads and instantiates
cleanly in JS with a hand-wired `importObject`. That's the
real deploy path: wasmos-browser will load the module the
same way, substituting real JS-backed satisfiers for
`browser:webgpu/*` + `wasi:*` in place of the smoke's stubs.

Strict encoding matters only for tools that expect a proper
Component Model artifact (`wac plug`, `wit-component new`
downstream). Runtime JS-side instantiation doesn't validate
imports against a WIT world.

## Four candidate fixes and their status

### #1 Adopt wit-bindgen for the sync surface — **exemplar shipped 2026-09-15**

`wit-bindgen 0.62` generates canonical-ABI Rust bindings. The
shim's Cargo.toml now depends on it (target-gated to
`wasm32`); `mod bindings` in lib.rs invokes
`wit_bindgen::generate!({world: "shim", path: "wit",
generate_all})`. First migration exemplar:
`adapter_get_limits_impl` at src/lib.rs uses
`bindings::browser::webgpu::gpu::Adapter::get_limits`
wrapped in `ManuallyDrop` so the resource's destructor
doesn't fire `[resource-drop]adapter` (shim's own refcount
owns lifecycle).

Migration pattern for the remaining ~30 sites (each is a
session-slice):

```rust
let resource = ManuallyDrop::new(unsafe {
    bindings::browser::webgpu::gpu::Adapter::from_handle(
        wit_handle as u32,
    )
});
let result = resource.some_method(args);
```

Delete the corresponding manual `#[link]` extern + `host_stub`
entry. Native path gets a `#[cfg(not(target_arch = "wasm32"))]`
fallback returning safe defaults (zero limits, null handles).

### #2 JS-dynamic-instantiation — **shipped 2026-09-15**

`scripts/js-load-smoke.mjs` validates the deploy path.  No
strict encoding needed; the module loads.  This retires the
implicit "must strict-encode standalone" assumption from
earlier framing.

### #3 Fork wit-bindgen with JSPI patch — **investigated; not needed**

Reading upstream `bytecodealliance/wit-bindgen#1609` (closed
"documentation issue"): JSPI itself works fine.  The deadlock
scenario the memory referenced only affects multi-task async
runtimes with **in-task sibling work** depending on the
suspended arm.  Our shim's callback-shape async operations
(`wgpuAdapterRequestDevice`, `wgpuBufferMapAsync`, etc.) block
the calling wasm task on a single Promise with no sibling work
— the "independent host I/O" pattern the same issue documents
as working.

wit-bindgen 0.62's default sync-form-canon.lower is compatible
with JSPI for our use case.  No fork required.  The "wit-bindgen
0.44 JSPI pin" from earlier memory was a phantom blocker —
0.44 was the `wit-bindgen-rt` version at the time; the main
crate was on a different track, and the JSPI concern
conflated the multi-task deadlock scenario with our simpler
single-task case.

### #4 Bridge extension proposals per site — **abandoned**

Filing a `browser:webgpu-ext/<verb>-decomposed` proposal per
mismatched extern doesn't scale.  With ~30 mismatched sites,
30 throwaway WIT files land then retire when wit-bindgen
adoption completes (per #1).  The `adapter-info-decomposed`
proposal filed earlier stays as the exemplar of what NOT to
do — a historical marker.  Any future contributor tempted to
add another `<verb>-decomposed` should read this section
first and prefer #1 (wit-bindgen adoption) instead.

## Recommended path

1. **Ship browser artifact via JS-dynamic-instantiation** (#2)
   — no strict encoding needed.  Spike D3 proceeds today.
2. **Incrementally migrate the sync surface to wit-bindgen**
   (#1 pattern) — one session per ~5-10 sites.  Each landing
   knocks another chunk off the component-encode error list.
   No new WIT proposals should be filed as bridges.
3. **Async surface stays hand-rolled** through the JSPI-sync-
   shape trampolines until Preview-3 `task.spawn` and
   `subtask.await` land in wit-bindgen upstream.  The
   callback-shape trampolines work under JSPI today per the
   analysis in #3.

## Sites remaining before component-encoding works

Partial list from iterating `wasm-tools component new`:

- `adapter.request-device` — 6 params + i32 return; canonical
  is 2 params + no return (async form future).
- `device.create-buffer`, `device.create-shader-module`,
  `device.create-compute-pipeline`, `device.create-bind-group`,
  `device.create-pipeline-layout` — descriptor param flattened.
- `device.submit`, `queue.write-buffer` — array param needs
  cabi_realloc read side.
- ~25 more sites; the full audit was not run.

Each resolves through the #1 pattern.  Full sync-surface
migration is ~1-2 sessions.
