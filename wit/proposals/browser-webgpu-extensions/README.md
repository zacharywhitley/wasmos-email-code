# `browser:webgpu@0.9.0` additive extension proposals

Eight proposals staged alongside the mainline
`wit/deps/browser-webgpu/webgpu.wit` (package `browser:webgpu@0.9.0`).
Each targets the next-version bump on that package —
`browser:webgpu@0.10.0` — and lives in this directory under the
sibling proposal package `browser:webgpu-ext@0.10.0` so
downstream tooling can preview them before upstream lands them.

These are **proposals**, not upstream landings. Every addition is
purely additive against `browser:webgpu@0.9.0` — no existing
signature or type changes shape. When the upstream repository
carrying `browser:webgpu` adopts a proposal, the caller migrates
from a `browser:webgpu-ext/<iface>.<free-fn>(borrow<resource>, …)`
free function to a `[method]<resource>.<verb>(…)` method call on
the mainline package. That migration is mechanical.

## Layout

Each file declares one interface in
`browser:webgpu-ext@0.10.0` and validates independently
with `wasm-tools component wit`. The `deps/browser-webgpu` symlink
resolves the `use browser:webgpu/gpu@0.9.0.{…}` imports back to
the mainline package.

## Proposals

| # | File                                     | Interface                          | Unblocks shim entry point(s)                                                                            |
|---|------------------------------------------|------------------------------------|---------------------------------------------------------------------------------------------------------|
| 1 | `error-scope.wit`                        | `error-scope`                      | `wgpuDevicePushErrorScope`, `wgpuDevicePopErrorScope`                                                   |
| 2 | `compute-pass-debug-groups.wit`          | `compute-pass-debug-groups`        | `wgpuComputePassEncoderPushDebugGroup`, `wgpuComputePassEncoderPopDebugGroup`                           |
| 3 | `timestamp-queries.wit`                  | `timestamp-queries`                | `wgpuComputePassEncoderWriteTimestamp` (+ future `wgpuDeviceCreateQuerySet` / `wgpuCommandEncoderResolveQuerySet`) |
| 4 | `buffer-map-state.wit`                   | `buffer-map-state`                 | `wgpuBufferGetMapState` (retires the shim-local `BufferState.map_state` cache)                          |
| 5 | `compute-pipeline-reflection.wit`        | `compute-pipeline-reflection`      | `wgpuComputePipelineGetBindGroupLayout`                                                                 |
| 6 | `shader-module-compilation-info.wit`     | `shader-module-compilation-info`   | `wgpuShaderModuleGetCompilationInfo`                                                                    |
| 7 | `adapter-has-feature.wit`                | `adapter-has-feature`              | `wgpuAdapterHasFeature` (single-feature membership test — sidesteps a `list<feature-name>` bulk return) |
| 8 | `buffer-mapped-range.wit`                | `buffer-mapped-range`              | `wgpuBufferGetMappedRange`, `wgpuBufferGetConstMappedRange`, `wgpuBufferUnmap` (scratch-buffer bridge)  |

Each `.wit` file's header comment carries the spec-style rationale
(three-to-five sentences) and names the shim entry point(s) in
`crates/cognition-webgpu-c-shim/src/lib.rs` that the addition
unblocks.

## Validation

```
$ wasm-tools component wit wit/proposals/browser-webgpu-extensions/
```

resolves the whole package plus the mainline
`browser:webgpu@0.9.0` dep and prints the merged tree — used at
authoring time to confirm every proposal parses cleanly and every
`use browser:webgpu/gpu@0.9.0.{…}` resolves against the mainline
resources / records / variants.

Per-file isolation validation (each proposal in an isolated
subdir with just its own `.wit` + a copy of the mainline
`webgpu.wit` under `deps/browser-webgpu/`) also passes for every
file.

## Async model

Every entrypoint that wraps a JS `Promise`
(`pop-error-scope`, `get-compilation-info`, and the future
async-resolve on timestamp queries if that lands) is declared
synchronous here, matching the file-level convention in the
mainline `webgpu.wit` header — the JS glue in
`tegmentum/wit-js-bindgen` blocks the guest thread until the
promise settles (JSPI-suspends on preview3-async hosts). When
preview3 async lands both packages, those returns become
`future<T>` mechanically.

## Out of scope

The seventh `TODO(browser:webgpu@0.9.0)` marker in the shim —
`wgpuCommandBufferSetLabel` at
`cognition-webgpu-c-shim/src/lib.rs` line 3040 — is not
represented here: the shim's current body is a no-op (labels
route through `wgpuCommandEncoderSetLabel` at record time), and a
`command-buffer.set-label` verb on the mainline resource is a
one-liner additive edit to the mainline `webgpu.wit` if a caller
ever needs post-finish labelling. Not worth its own proposal
file.

Symmetric reflection on render pipelines
(`wgpuRenderPipelineGetBindGroupLayout`) is also deliberately
omitted — the shim does not currently expose that entry point.
Trivial follow-up on the same shape as proposal 5 once needed.

Occlusion queries (the `occlusion` arm of `query-type` in
proposal 3) are out of scope on the compute-focused shim
consumer; landing them later is additive to a future
`render-pass-encoder` timestamp-writes proposal.
