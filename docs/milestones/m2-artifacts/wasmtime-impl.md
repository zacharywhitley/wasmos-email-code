All green. Let me finalize my summary.

---

Wasmtime-core adapter (`adapters/wasmtime-core/`) is now scaffolded, wired into the workspace, and green under `check`/`clippy`/`test`.

**Files:**
- `/Users/zacharywhitley/git/wasm-cm/Cargo.toml` — added `adapters/wasmtime-core` to `members` (only touched file outside adapter dir).
- `/Users/zacharywhitley/git/wasm-cm/adapters/wasmtime-core/Cargo.toml` — wasmtime pinned to `46.0.1` (46.0.2 does not exist on crates.io as of writing; used latest 46.x line and noted this in a comment) with `default-features = false, features = ["cranelift", "runtime", "std", "gc", "gc-drc"]`. `component-model` is off; the comment explains that `gc` was needed because reference-types are part of the WIT value surface and wasmtime 46's `Val::ExternRef` only exists when `gc` is on.
- `src/lib.rs` — crate doc + re-exports (`WasmtimeCoreEngine`, `GuestDispatch`, trap constants).
- `src/handle.rs` — a `Tables` struct holding six `HandleTable<T, K>`s (reusing the generation-checked slab from wasmcm-host-api) with `module/instance/func/memory/table/global` resolvers that produce `Error::InvalidHandle` on stale lookups.
- `src/engine.rs` — `WasmtimeCoreEngine` = `Engine + RefCell<{Store<StoreData>, Tables}>`. Interior mutability is unavoidable because `HostEngine` methods take `&self` while every wasmtime store operation needs `&mut`. Full `HostEngine` impl (~38 methods), value/type/trap conversion, plus classifiers that pattern-match `wasmtime::Trap` into `TrapCode` (with `Other(msg)` fallback).
- `src/dispatcher.rs` — trampoline for func imports plus the `GuestDispatch` companion. For M2 the trampoline always traps with a documented message: `GUEST_DISPATCH_TRAP_NOT_REGISTERED` when no dispatcher is installed, `GUEST_DISPATCH_TRAP_UNIMPLEMENTED` when one is (marshalling deferred to M3).
- `tests/smoke.rs` — six tests: hand-encoded `add` module compile/call, capability report, bad-magic rejection, stale handle rejection, memory read/write roundtrip, and the trampoline-not-registered trap using a second hand-encoded module with a single `(host, cb)` func import.

**Trait-impl approach.** Single-store interior-mutability: one `RefCell<EngineState>` holds the wasmtime `Store` plus the six handle tables together, so any given host operation takes at most one `borrow_mut` and doesn't nest borrows. Handles are the wasmcm-host-api generation-checked `Handle<K>`; the adapter stores wasmtime's `Copy` externs (`Instance`/`Func`/`Memory`/`Table`/`Global`) or `Clone` `Module` inside `HandleTable<T, K>`.

**Dispatcher trampoline.** `build_extern` walks the imports at `instantiate` time; each func binding becomes a `wasmtime::Func::new` closure capturing `callback_id` and the declared `FuncType`. The closure body (`import_trampoline`) inspects `caller.data().dispatch`: `Some(_)` traps with the "unimplemented in M2" message, `None` with "guest dispatcher not registered". `GuestDispatch` is a public struct + `install_guest_dispatch` method on the engine — deliberately not on the `HostEngine` trait, matching the note at the bottom of `crates/wasmcm-host-api/src/engine.rs`.

**Wasmtime API rough edges I had to work around:**
1. Wasmtime 46 exposes its own `wasmtime::Error` (not `anyhow::Error`) throughout the public API even with the `anyhow` feature off — closures return `Result<(), wasmtime::Error>` and errors are constructed via `WtError::msg(...)`.
2. Host-raised trap messages arrive on the outside as wasmtime's `"error while executing at wasm backtrace..."` wrapper; the actual `Error::msg` string is in the chain's root cause. `runtime_error` uses `err.root_cause().to_string()` for the `TrapCode::Other` payload so the trampoline's documented text survives.
3. `wasmtime::Table` uses `u64` indices/size in 46; the wasmcm WIT declares them as `u32`. A small `u32_saturating` helper does the cast; unreachable in v0.1 host workloads.
4. `RefType` no longer has `is_extern_ref()` / `to_val_type()`; I walk `heap_type()` manually with the funcref-vs-anything-else split, which matches ADR-002's two-arm ref taxonomy.
5. `ExternType` acquired a `Tag(_)` arm (exceptions proposal) that clippy's `match_wildcard_for_single_variants` flags; handled explicitly.

**Verification.** `cargo check --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` all pass. The six new adapter tests pass; every pre-existing test still passes (nothing regressed).