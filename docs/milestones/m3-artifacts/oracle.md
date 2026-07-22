All three verification steps pass: `cargo check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` all green.

**Summary**

Files added / touched (scope confined to `tests/differential/` as required):
- `/Users/zacharywhitley/git/wasm-cm/tests/differential/Cargo.toml` — added `wasmtime = { version = "47.0.2", default-features = false, features = ["cranelift","runtime","std","component-model","gc","gc-drc"] }` and `thiserror` (workspace). Header comment notes the intentional second, component-model-ON usage of the pin (adapters/wasmtime-core stays component-model-OFF per ADR-002).
- `/Users/zacharywhitley/git/wasm-cm/tests/differential/src/oracle.rs` — new public module. Defines `ScalarValue` (12 arms mirroring `wasmcm_canonical::ComponentValue`'s scalar arms; `PartialEq` deliberately not derived so NaN handling stays explicit), `OracleError` (`Compile`/`Instantiate`/`MissingExport`/`TypeMismatch`/`RuntimeTrap`/`Wasmtime`), and `execute_scalar_export(bytes, func_name, args) -> Result<Vec<ScalarValue>, OracleError>`.
- `/Users/zacharywhitley/git/wasm-cm/tests/differential/src/lib.rs` — added `pub mod oracle;` with a short doc note pointing at ADR-002.

Wiring:
- `ScalarValue` ↔ `wasmtime::component::Val` is a flat pairwise match in `scalar_to_val` / `val_to_scalar`. Char uses `Val::Char` directly (natively supported). Floats use `Val::Float32`/`Val::Float64` — wasmtime carries native `f32`/`f64` so NaN bit-patterns are preserved on both sides. The function first snapshots `Func::ty()` into owned `Vec<(String, Type)>` / `Vec<Type>` so the immutable-store borrow drops before the `func.call(&mut store, …)` mutable borrow. Preflight arg-count and per-arg type checks route through `TypeMismatch`; return types are rejected up-front if non-scalar (M4+). Traps are downcast via `wasmtime::Error::downcast_ref::<wasmtime::Trap>` — kept as `wasmtime::Error` (not `anyhow::Error`) so we don't take a new direct dep.

Smoke fixture: `tests/fixtures/01-scalar/component.wasm` (`add: func(u32,u32) -> u32`). `oracle_add_u32` confirms `(2,3) -> U32(5)`.

Rough edges: `Func::post_return` is `#[deprecated]` in wasmtime 47 — `Func::call` runs post-return internally, so the oracle deliberately does not call it (comment in-source). `types::Component` vs `component::Component` was not actually needed here (we go straight through `component::{Component, Linker}` + `Instance::get_func` + `Func::ty`).