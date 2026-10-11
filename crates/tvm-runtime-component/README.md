# `tvm-runtime-component` (SCAFFOLD — Milestone 13.5)

This crate is preparatory scaffolding for
[`docs/milestone-13-plan.md`](../../docs/milestone-13-plan.md) sub-task
13.5. It exists so the crate layout, workspace membership,
`cargo-component` metadata, WIT world, and vendored-source submodule
are in place before the real integration lands.

## Shape

A `wasm32-wasip1` component that exports
`host:tvm-runtime/runtime@0.1.0` — the ADR-0004 Layer-1 primitive the
native host currently satisfies via `inflect-tvm-kernel` +
`libtvm_runtime`. Once real, it lets `wac plug` compose the
`inflect.composed.tvm-wasm.wasm` variant §3.6 describes with no
host-side TVM linkage.

Physical layout mirrors
[`crates/phonemizer-provider-piper/`](../phonemizer-provider-piper/)
(vendored C source under `vendor/` linked in via `build.rs` cmake).
Code idiom mirrors
[`crates/inference-provider-tvm/`](../inference-provider-tvm/)
(wasm-gated `Guest` impls, `RuntimeError` variants sourced from the
layer-1 primitive) — that crate is the *importing* side of the same
interface this crate *exports*.

## What the scaffold does today

- Compiles under `cargo build --workspace` as an empty rlib on native
  targets (no bindings needed; `mod component` is `cfg(target_family =
  "wasm")`-gated).
- Compiles under `cargo component build --release
  -p tvm-runtime-component` to a validating `.wasm` whose exports
  include `host:tvm-runtime/runtime` (verifiable with `wasm-tools
  component wit`).
- Traps at runtime — every WIT method body is `unimplemented!()` or
  returns `RuntimeError::Unsupported`.

## What lands in 13.5 proper

1. `port/tvm-0.25` branch of the vendored submodule holds the actual
   ported code (13.1 → 13.4).
2. `build.rs` invokes `cmake` against `vendor/tvm-rt-wasm/` and emits
   `cargo:rustc-link-lib=static=tvm_rt_wasm` (or whatever the ported
   CMake calls the artifact).
3. `src/lib.rs` replaces the `unimplemented!()` bodies with real FFI
   calls into the ported runtime — same shape as
   `inflect-tvm-kernel::host_session` but producing a WIT-facing
   surface.
4. `cargo test -p tvm-runtime-component` runs a smoke test that loads
   the Inflect encoder through wasmtime.

## Vendored source

`vendor/tvm-rt-wasm/` is a git submodule pointing at
[`tegmentum/tvm-rt-wasm`](https://github.com/tegmentum/tvm-rt-wasm).
Initial pin is upstream `main` (commit `5f65881`, 2023-08-03) — the
"confirmed dead" snapshot M13's desk-research pass identified. 13.5
proper repoints the submodule at the `port/tvm-0.25` branch's HEAD
once 13.1's port work lands.

Fresh clones need `git submodule update --init --recursive` to
populate `vendor/`. The scaffold's `build.rs` intentionally does not
error when `vendor/tvm-rt-wasm/` is empty — the crate compiles
without the vendored source; only the real 13.5 body will require it.
