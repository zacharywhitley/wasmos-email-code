# executorch-runtime-native

Native implementation of the ADR-0004 Layer-1 primitive
`host:executorch-runtime/runtime@0.1.0`, wired against the
[`executorch`](https://crates.io/crates/executorch) crate (Barak Ugav's
cxx-based Rust bindings over the ExecuTorch C++ runtime, 0.12.0 / wraps
ExecuTorch 1.4.0, Apache-2.0).

Third sibling to cognition's `wasmos-host-primitives-w47::onnx` (ORT)
and `wasmos-host-primitives-w47::tvm`. Same shape — one `resource
session` per loaded program, sessions live in a
`wasmtime::component::ResourceTable`, `add_executorch_runtime_to_linker`
is the public entrypoint — differing only where ExecuTorch's semantics
force it (delegate selector on `load`, synthesized `input_N` / `output_N`
names because MethodMeta doesn't preserve exported PyTorch parameter
names).

The design notes and follow-up roadmap live in
`docs/host-executorch-runtime-plan.md`; this README is a compact
reference for what the crate does today.

## Supported tensor element types

The joint Layer-1 WIT `tensor-data` variant carries seven arms today
(see `wit/inference.wit`). Support in this crate:

| WIT arm                     | Executorch `ScalarType` | Input path (`wit_to_tensor_ptr`) | Output path (`evalue_to_wit`) | Notes |
|-----------------------------|-------------------------|----------------------------------|-------------------------------|-------|
| `float32(list<f32>)`        | `Float`                 | supported                        | supported                     | Default fp path. |
| `float16(list<u16>)`        | `Half`                  | supported (u16 → `half::f16` via `f16::from_bits`) | supported (`half::f16` → u16 via `f16::to_bits`) | Landed 2026-08-12. Bit-cast is pure — no rounding, no numeric conversion. Isolated in `f16_bits_from_wit` / `f16_bits_to_wit` for unit-testability without linking ExecuTorch. |
| `int32(list<s32>)`          | `Int`                   | supported                        | supported                     | |
| `int64(list<s64>)`          | `Long`                  | supported                        | supported                     | |
| `uint8(list<u8>)`           | `Byte`                  | supported                        | supported                     | |
| `int8(list<s8>)`            | `Char`                  | supported                        | supported                     | |
| `uint64(list<u64>)`         | `UInt64`                | not wired                        | not wired                     | Not part of v0.1 five-arm baseline; add when a caller shows up needing it. |

### Types deliberately not in the WIT contract

- `bfloat16` — no `bfloat16(list<u16>)` arm in the shared WIT variant.
  Adding it is a cross-primitive contract change (ORT / TVM siblings
  also see it); tracked in the design doc's blocker #4. Wiring on this
  crate would be trivial once the WIT arm exists: `executorch::scalar::bf16`
  (a re-export of `half::bf16` because the `half` feature is enabled)
  already implements `Scalar` with `ScalarType::BFloat16`, so the code
  mirrors the f16 arms exactly.
- `bool`, complex, quantized (`QInt8` / `QUInt8` / `QInt32`), and the
  fp8 variants — WIT `tensor-data` deliberately does not carry these.
  Callers needing them are documented in the WIT docstring as
  receiving `runtime-error::unsupported`.

## Build story

- **Wasm target** (`cargo build --target wasm32-wasip1 …`) — this crate
  compiles as an empty rlib. All native deps are gated behind
  `[target.'cfg(not(target_family = "wasm"))'.dependencies]` so a
  workspace-wide wasm build succeeds without an ExecuTorch install.
- **Native target** — needs the ExecuTorch C++ runtime built and
  `EXECUTORCH_RS_EXECUTORCH_LIB_DIR` pointed at it. Full recipe in
  `docs/host-executorch-runtime-plan.md` §5.
- **Docs-only / CI-without-C++** — set `EXECUTORCH_RS_LINK=0` for
  `cargo check` and `cargo test`. Compiles and links the test binary
  against the (link-disabled) sys crate; tests never call into the
  C++ layer.

## Tests

`EXECUTORCH_RS_LINK=0 cargo test -p executorch-runtime-native` — 13
tests as of 2026-08-12. All exercise pure Rust helpers (name synthesis,
input-index resolution, WIT variant walk, f16 bit-cast). None call into
ExecuTorch C++, per the "tests must run without a linked ExecuTorch"
discipline. A real end-to-end smoke against a `.pte` fixture is a
follow-up — see the design doc §7.

## Feature flags on the `executorch` dependency

- `std`, `module`, `ndarray` — default; needed for the high-level
  `Module` API and `TensorPtr::from_array` with runtime shapes.
- `tensor-ptr` — not implied by `module`; needed on the input path.
- `half` — re-exports `half::f16` / `half::bf16` as
  `executorch::scalar::{f16, bf16}`, giving them real IEEE-754 semantics
  instead of the fallback `#[repr(transparent)]` u16 wrapper. Enabled
  so `TensorPtr::from_array::<half::f16>(_)` compiles against a type
  whose bits are the same wire pattern the WIT `float16(list<u16>)`
  arm carries.

Not enabled: `data-loader`, `etdump`, `flat-tensor`, `num-complex`. See
`Cargo.toml` comments for the per-feature rationale.
