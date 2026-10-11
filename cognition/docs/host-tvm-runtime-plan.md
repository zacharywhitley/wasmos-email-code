# `host:tvm-runtime` — Native-capability interface plan

> **Reader note (2026-09-03):** this document mentions crates that
> have since been retired or renamed. See
> [`ARCHIVED_CRATES.md`](ARCHIVED_CRATES.md) for the current shape.
> The body below is preserved unmodified as a historical record of
> the state at the time it was written.

Scope: pair to `host:onnx-runtime` per `docs/host-onnx-runtime-plan.md`. Unblocks the composed path for `inference-provider-tvm` — currently the wasm side stubs `invoke` with `execution-failed` and only the partial-plug native path (via `inflect-tvm-kernel::invoke` + `provider-tvm` feature) is wired. Reads on top of `docs/milestone-9-completion.md` §5 followup #3 and `docs/milestone-9-plan.md` §3.4.

## 1. Surface (compared to `host:onnx-runtime`)

`host:onnx-runtime@0.1.0` exposes `resource session { load(bytes); input-names; output-names; run(list<named-tensor>) }` — four methods, one resource. TVM demands the same shape but a different mechanic:

- **`session::load`** — TVM's real loader is `ffi.Module.load_from_file.so`, which takes a filesystem path. Two shapes: (a) `load(so-bytes: list<u8>)` and host writes a temp file to feed the loader — matches the ORT symmetry, pays one extra copy per model (~5–40 MB, once at startup); (b) `load-from-path(path: string)` — matches TVM's actual API, breaks the ADR-0004 no-filesystem-coupling rule that `host:onnx-runtime` §4.1.3 enforced. Recommend (a) for symmetry.
- **`session::invoke`** — TVM's Relax VM `main` takes **positional** tensors, ORT's `run` takes **named**. Two shapes: (a) `run(list<named-tensor>) -> list<named-tensor>` and the host reorders using metadata it holds (requires host also owning positional order); (b) `run(list<tensor>) -> list<tensor>` and the wasm provider maps name↔position from its own copy of `graph-io.json`. Recommend (b) — it keeps the host generic (raw TVMFFI + DLPack primitive, no Inflect knowledge).
- **`session::input-names` / `output-names`** — TVM has no built-in enumeration on a Module; the sidecar is the only source. Under recommendation (b) above, drop these entirely — the wasm provider is authoritative. Simpler surface than ORT's.
- **DLPack tensor marshalling** — WIT surface remains `record tensor { shape: list<u32>, data: tensor-data }` byte-identical to `host:onnx-runtime`. Host translates once into `DLManagedTensor` via the same `build_tensor_from_generic` path in `tvm.rs`.
- **New: `session::load` returns `input-count`** — so the wasm provider validates its positional-list length host-side without a separate call.

Net: one interface, one resource, two functions (`load`, `run`), same three record types, same five-case `runtime-error` — narrower than `host:onnx-runtime` because TVM's IO isn't self-describing.

## 2. Shape-generality reconciliation — component-side (load-bearing)

The current `invoke_native` in `crates/inflect-tvm-kernel/src/tvm.rs:694-894` does three Inflect-specific things: auto-pad inputs to compiled shapes (`pad_to_expected`, 898-952), truncate encoder outputs whose last axis matches the compiled frame axis via `y_mask` sum (847-859), truncate decoder waveform via `y_mask * hop` (861-882).

**Recommendation: all three move to `inference-provider-tvm` (component-side).** Rationale: same principle as `host:onnx-runtime` §4.3 — the wasm provider owns bundle-shaped policy; the host is the raw C++-edge primitive. `y_mask`, "frame axis", "waveform hop" are Inflect vocabulary the host has no business knowing. `graph-io.json` becomes a wasm-side artifact read off WASI preopen (already the M7 pattern). `pad_to_expected`, `sum_last_axis_f32`, `truncate_last_axis`, `copy_padded` — all pure Rust, compile fine to `wasm32-wasip1`. Trade-off: ~200 lines migrate from `inflect-tvm-kernel` into `inference-provider-tvm`; host impl shrinks to pure TVMFFI/DLPack plumbing.

## 3. Migration — `inference-provider-tvm/` + `inflect-tvm-kernel/`

**`inflect-tvm-kernel/`**: splits along the seam. The TVMFFI/DLPack/VM-lifecycle half (`load_tvm_runtime`, `register_relax_intrinsics`, `open_graph`, `GraphSession`, `build_tensor_from_generic`, `tensor_from_ffi_handle`, `tvm_ffi_sys`, `build.rs`) becomes the raw substrate the host impl links. The bundle-policy half (`GraphIo` sidecar, pad/truncate, per-graph orchestration, subprocess fallback) becomes wasm code in `inference-provider-tvm`. The kernel crate could stay as a `native` crate consumed by the host impl, or be dissolved into a new `crates/inflect-component-wasmos-host/src/host/tvm_runtime.rs`. Recommend keeping the kernel — it's already a shared surface used by tests.

**`inference-provider-tvm/`**: wasm-side `invoke` (currently the stub at `src/lib.rs:137-152`) grows the real body. Reads model dir via WASI preopen; passes `encoder.so`/`decoder.so` bytes to `runtime::session::load`; parses `graph-io.json`; on each `invoke` pads inputs, calls `session::run(positional-tensors)`, applies the y_mask reconciliation.

**`inflect-component-wasmos-host/`**: adds `src/host/tvm_runtime.rs` mirroring `onnx_runtime.rs` (259 lines) plus a `provider-tvm` composed-path variant, removes the "Composed path not available" branch in `inspect.rs:257`. The partial-plug native path stays intact and provider-agnostic.

## 4. Cross-cutting — `inflect-component-wasmos-linked/`

Yes. Path A's `src/host/onnx_runtime.rs` (259 lines) is a near-verbatim clone of the M7.5 embedder's version. A parallel `src/host/tvm_runtime.rs` is required for the composed TVM path to run under Path A. Suggest deferring until either (a) a caller actually wants Path A × TVM, or (b) we invest one commit in extracting `onnx_runtime.rs` into a shared crate to avoid the third copy.

## 5. Top 3 open questions

1. **`load(bytes)` vs `load-from-path(path)`** — TVM's loader is inherently filesystem-shaped. Accept the temp-file copy for symmetry with `host:onnx-runtime`, or admit a path variant now and revisit the ADR-0004 rule?
2. **Positional vs named `run` at the WIT boundary** — do we surface TVM's positional-input truth directly (simpler host, more work for wasm) or preserve ORT-shape symmetry with named tensors (host reorders, needs sidecar host-side)?
3. **Where does shape-generality reconciliation live?** — the load-bearing decision. Recommend component-side; opposite call would keep the wasm provider thinner but couple the host to Inflect-specific `y_mask` semantics.
