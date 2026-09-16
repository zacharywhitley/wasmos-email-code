# security-model-predicate-fixture-verified-user

FC-0031 Phase 6 end-to-end predicate fixture. A cargo-component
guest exporting `security-model:predicate@0.1.0`. Answers `Allow`
when the caller's `verified` attribute is `Bool(true)`, `Deny`
otherwise.

## Purpose

Closes the last unproven end-to-end path in FC-0031: a real wasm
predicate loaded through `security-model-predicate-wasmos::WasmosRegistry`
onto a `wasmos-runtime-wasmtime-v48`-backed `Runtime`, marshalled
across the WIT boundary, evaluated, and lifted back to a
`security_model_iam::Decision`.

The fixture stays deliberately small — the point is to prove the
loop, not to demonstrate policy expressiveness. Richer predicates
layer on the same wire shape.

## Build

Excluded from the runtime workspace. Build with `cargo-component`
directly from this crate's directory:

```sh
cd fortunecookie/runtime/crates/security-model-predicate-fixture-verified-user
cargo component build --release
```

Output lands at
`target/wasm32-unknown-unknown/release/security_model_predicate_fixture_verified_user.wasm`.
The `live-predicate` integration test in the sibling
`security-model-predicate-wasmos` crate reads that path directly.

## Run the live end-to-end test

```sh
# from the runtime workspace root
cargo test -p security-model-predicate-wasmos --features live-predicate
```

Tests skip themselves when the built wasm is not on disk, so a
developer without `cargo-component` installed can still run the
default workspace test suite.
