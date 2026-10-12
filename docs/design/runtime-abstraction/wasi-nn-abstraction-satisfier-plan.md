# wasi:nn Abstraction-Side Satisfier — Follow-On Plan

**Date opened:** 2026-10-12 (post-ADR-0029 cognition-arc close)

**Status:** **BOTH PATH A AND PATH B RESOLVED** 2026-10-12.
Path B (sibling raw-wasmtime runner `cognition-vit-runner-wasi-nn-w48`)
landed first to restore end-to-end driving of
`cognition-vit-component-wasi-nn`. Path A (full abstraction-side
satisfier `cognition-wasi-nn-abstraction-host`) then also
landed in the same session, resolving the resource-in-record
blocker by using plain Rust `(String, Resource<TensorResource>)`
tuples (which have a blanket `WitBridgeCtx` impl in
`wasmos-runtime-api`) instead of a `#[derive(WitRecord)]`
struct. The two paths coexist: Path A for consumers running on
the ADR-0029 abstraction surface, Path B for consumers who
need raw wasmtime for other reasons.

## 1. Why this exists

The ADR-0029 cognition migration arc (closed 2026-10-12 at tag
`cognition-adr-0029-complete`) left one explicit deferral:
`cognition-vit-runner`'s **wasi:nn guest variant**. Pre-migration
the Runner wired BOTH `host:onnx-runtime` and `wasi:nn/*` so a
single Runner could serve two guest shapes:

```
Guest A: cognition-vit-component-ort      (imports host:onnx-runtime)
Guest B: cognition-vit-component-wasi-nn  (imports wasi:nn)
```

The ADR-0029 migration ported Runner onto `SelectedSyncRuntime` +
`HostImports`. The ORT satisfier (`HostOrtRuntime`) ported cleanly
because it was already a `#[host_iface(sync)]` handler. The wasi:nn
satisfier (`wasmtime-wasi-nn`) is a trait-based wasmtime extension
with its own `WasiNnView` reach-into-the-store pattern — not
expressible as a `#[host_iface(sync)]` handler without
re-implementation.

The migration dropped the wasi:nn variant with a one-line note; the
`cognition-vit-component-wasi-nn` guest wasm continues to exist but
Rust-side has no in-tree host that drives it.

## 2. The three possible paths

**Path A — Full abstraction-side wasi:nn satisfier** — **LANDED 2026-10-12**.
`cognition-wasi-nn-abstraction-host::WasiNnHost` implements the
wasi:nn WIT as four `#[host_iface(sync)]` wrappers (TensorIface,
GraphIface, InferenceIface, ErrorsIface) sharing one side table.
ONNX encoding only in this slice (backed by the `ort` crate
directly, matching `wasmos-host-primitives::onnx`); other
encodings surface `error-code::invalid-encoding`. 5 unit tests
pass.

Key insight the implementation surfaced: `named-tensor =
tuple<string, tensor>` lands as a plain Rust `(String,
Resource<TensorResource>)` thanks to the blanket
`impl<T: WitBridgeCtx> WitBridgeCtx for (T, ...)` tuple impl
in `runtime/api/src/wit_enum.rs`. The initial attempt that used
`#[derive(WitRecord)]` on a named-field NamedTensor struct
failed because `Resource<T>` isn't `WitBridge` — bypassing the
derive with plain tuples routes through `WitBridgeCtx` where
`Resource<T>` is correctly implemented.

- **Covered:** tensor::{constructor, dimensions, ty, data,
  drop}, graph::{load, load-by-name, init-execution-context,
  drop}, inference::{compute, drop}, errors::{code, data, drop}.
- **Scope limits (future-arc):** OpenVINO/PyTorch/TF/TFLite/GGML
  backends not wired (invalid-encoding); non-FP32/I64 tensor
  dtypes not wired (unsupported-operation); `load-by-name`
  always returns NotFound (no registry).

**Path B — Raw-wasmtime sibling crate** (`cognition-vit-runner-
wasi-nn-w48`) — **LANDED 2026-10-12**.
Spun off the wasi:nn variant into a dedicated `-w48`-suffixed
sibling that keeps raw wasmtime + wasmtime-wasi-nn deps. The main
`cognition-vit-runner` stays abstraction-only (ORT path). The
preprocess/postprocess + Val-marshalling logic is duplicated
across the two Runners — small enough that a shared leaf
wasn't needed (~175 LOC of Val encode/decode + 7 unit tests).

- **Pros:** Scoped. No wasi:nn re-implementation needed. The
  `-w48` suffix per §25 sanctions the raw wasmtime dep.
- **Cons:** Two Runner crates to maintain. If/when Path A
  lands, the sibling retires.
- **Delivered:** 7 Val-marshalling unit tests pass; §6.5
  enforcement test green.

**Path C — Keep the deferral indefinitely.**
Document the wasi:nn variant as a wasm-component-only test
pathway: it compiles under `cargo build --target wasm32-wasip2
-p cognition-vit-component-wasi-nn`, but no Rust-side native
host drives it. Consumers who need wasi:nn can plug in via
`wasi-nn-native-host-w48` directly (which is still a `-w48`
direct-adapter per §25).

- **Pros:** Zero new work. Reflects actual usage: the
  cognition-vit-component-wasi-nn guest is a feasibility
  demonstration, not a hot path.
- **Cons:** Leaves the "two-variant Runner" shape incomplete.
- **Risk:** None; the arc already landed under this posture.

## 3. Recommendation

**Path C (keep deferral)** unless/until a concrete consumer
emerges that needs the wasi:nn Runner from Rust. The cognition
ORT lane covers the primary vit-component workflow; the
wasi:nn variant exists mostly to prove the composable architecture.

If demand materializes:

1. **Short-term (hours):** Path B — add
   `cognition-vit-runner-wasi-nn-w48` as a sibling crate.
   Share the preprocess code via a `cognition-vit-core` leaf.
2. **Long-term (days):** Path A — bring wasi:nn into the
   abstraction once the WIT settles at 1.0 and multiple
   consumers emerge.

## 4. Open design questions

- **Backend selection delegation**: Path A would need
  `WasiNnHost::new(backends: Vec<Backend>, registry: Registry)`
  to compose the specific backend set at consumer wire-up.
  Mirrors `wasmtime-wasi-nn::preload(&[])` return shape.
- **Resource lifecycle**: `graph-execution-context` lives
  across multiple `set_input`/`compute`/`get_output` calls.
  The side-table pattern used by `HostOrtRuntime` fits, but
  the per-execution state machine needs careful ownership.
- **Error marshalling**: wasi:nn's `error` resource carries
  severity + message via method accessors (`error.code()`,
  `error.data()`). A `#[host_iface(sync)]` `[method]error.code`
  needs to lift the stashed error state through the ctx —
  the current `Resource<T>` pattern handles this cleanly.
- **Resource-in-record limitation** (verified 2026-10-12):
  Path A was attempted and ripped out when `#[derive(WitRecord)]`
  rejected `Resource<T>` fields. The wasi:nn WIT uses
  `tuple<string, tensor>` for `named-tensor`, where `tensor`
  is a resource. The abstraction's `WitBridge` trait is not
  implemented on `Resource<T>` because resource marshalling
  routes through `HostCallCtxImpl::resource_rep` /
  `new_host_resource` rather than the plain-value `WitBridge`
  path. Path A requires one of: (a) `WitBridge for Resource<T>`
  landed in `wasmos-runtime-api` (adds a new seam into
  `HostCallCtxImpl`); (b) hand-marshalling the `named-tensor`
  tuple via `Value::Tuple { Value::String, Value::Resource }`
  outside the derive macro's reach. Both are substantive
  changes to the abstraction's resource contract; neither is
  tractable as a drive-by. Path A stays open as a formal
  future-arc.

## 5. If/when this ships

The `cognition-vit-runner` migration note at
`docs/design/runtime-abstraction/cognition-adr-0029-remaining-work.md`
Section "Deferred follow-ons" updates to reference the chosen
path's commit SHA. Add a session entry to the plan doc's commit
trail. If Path A, the memory file
`project_cognition_consolidation.md` gets a new line under
"Session-level migration commit trail" noting the Session 13 /
Session 14 commit SHA for the wasi:nn abstraction landing.
