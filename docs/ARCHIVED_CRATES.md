# Archived crates

This doc is the canonical reference for cognition crates that have
been retired. Timestamped planning + retrospective docs (`docs/
milestone-*-plan.md`, `docs/milestone-*-completion.md`, `docs/
milestone-4-6-spike.md`, `docs/host-{onnx,tvm}-runtime-plan.md`,
`docs/architecture.md`, `wit/world.wit`) still describe these
crates in their contemporaneous state. That's correct — those
docs record what was true when written, not what's true today.
When reading them, cross-reference the entries below to know a
crate's current status.

## Retired 2026-09-02: `wasmos-artifact-service-host` wasmtime path

The `wasmtime::component::bindgen!`-based satisfier
(`add_to_linker`, `HostArtifactServiceCtx`, `HostArtifactServiceData`)
was retired in wasmos v0.3.0. The abstraction handler introduced in
wasmos v0.2.0 (`abstraction::HostArtifactServiceHost::install_on`)
is now the sole shipped shape.

Consumers who used the wasmtime bindgen path migrate via the
`wasmos_runtime_wasmtime_v48::sync_bridge_resource::install_host_call`
escape-hatch bridge. Reference implementation:
`crates/wasi-nn-native-host/src/native.rs::install_artifact_service_abstraction`
(commit `65aeecf`).

## Retired 2026-09-03: `wasmos-host-primitives-w47`

Renamed to `wasmos-host-primitives` (no version suffix — the crate
is now abstraction-only, and its handler is wasmtime-version-agnostic).

The wasmtime-47 bindgen paths (`onnx::add_onnx_runtime_to_linker`,
`tvm::add_tvm_runtime_to_linker`, `tvm::add_tvm_runtime_to_linker_with_tiered_vm`,
their state types) were deleted at the same time. The abstraction
paths (`abstraction::onnx::HostOrtRuntime`, `abstraction::tvm::HostTvmRuntime`)
moved from `crates/wasmos-host-primitives-w47/src/abstraction/{onnx,tvm}.rs`
to `crates/wasmos-host-primitives/src/{onnx,tvm}.rs` (flattened).

Consumers who used the wasmtime bindgen paths migrated to the
escape-hatch bridge pattern; see the sibling entries below for the
three ports that landed. Reference: `HostTvmRuntime::with_tiered_vm(SharedTvmHost)`
builder replaces `add_tvm_runtime_to_linker_with_tiered_vm`.

## Retired 2026-09-03: the four `*-wasmos-host` regression-control siblings

The Q3 dep-discipline revisit removed the regression-control
baseline crates that ran the same workloads through raw wasmtime
34 + the umbrella `wasmos-runtime` crate:

- `crates/detect-component-wasmos-host/`
- `crates/embed-component-wasmos-host/`
- `crates/embed-e5-component-wasmos-host/`
- `crates/inflect-component-wasmos-host/`

Plus the primitive shim they depended on:

- `crates/wasmos-host-primitives-w34/`

The abstraction-side siblings continue to serve as the single
embedder per workload:

- `crates/detect-component-wasmos-linked/`
- `crates/embed-component-wasmos-linked/`
- `crates/embed-e5-component-wasmos-linked/`
- `crates/inflect-component-wasmos-linked/`

The numerics-gate CI e2es that used to run on the `-host` crates
now run on the `-linked` crates (`ci.yml` test-with-models job).
The matryoshka truncation test unique to `embed-component-wasmos-host`
was ported into `embed-component-wasmos-linked/tests/e2e.rs` before
deletion.

## Retired 2026-09-03: `scripts/bench-ort-vs-tvm.sh`

Delete-alongside from the `-wasmos-host` retirement. The script's
ORT-vs-TVM comparison was scaffolded on the retired `inflect-component-
wasmos-host` baseline. There is no equivalent bench harness on the
`-wasmos-linked` side; if a comparison is needed again, add a
`bench_ort.rs` / `bench_tvm.rs` under `inflect-component-wasmos-linked/tests/`.

## References for the historical mentions

Every mention of a retired crate in the following docs is
correct-as-of-write-time and does not need rewriting; reading them
requires knowing this ARCHIVED_CRATES.md list:

- `docs/architecture.md` — architecture map (Part I §16, §14, etc.)
- `docs/host-onnx-runtime-plan.md`, `docs/host-tvm-runtime-plan.md`
- `docs/milestone-4-6-spike.md`
- `docs/milestone-7-plan.md`, `docs/milestone-7-completion.md`
- `docs/milestone-9-plan.md`, `docs/milestone-9-completion.md`
- `docs/milestone-9.7-completion.md`
- `docs/milestone-10-plan.md`, `docs/milestone-10-completion.md`
- `docs/milestone-11-plan.md`, `docs/milestone-11-completion.md`
- `docs/milestone-12-plan.md`, `docs/milestone-12-completion.md`
- `docs/milestone-13-plan.md`
- `docs/perf-ort-vs-tvm.md`
- `docs/tokenizer-component-artifact.md`
- `docs/wall-27-investigation.md`
- `docs/wasmos-integration-plan.md`
- `docs/wasmos-v0.2-phases/INTEGRATION_ORDER.md`
- `docs/wasmos-v0.2-phases/PHASE_5_6B_FINDINGS.md`
- `docs/tvm-tiered-vm-integration-plan.md`
- `web/test/adopt-tvm-wasm.test.mjs`
- `wit/world.wit` (doc-comments referencing embedder-crate consumers of specific imports)
