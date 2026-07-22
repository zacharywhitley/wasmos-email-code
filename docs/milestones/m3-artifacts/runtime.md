All checks pass. Here is the summary:

---

**M3 runtime orchestration — implementation summary**

`crates/wasmcm-runtime` now contains `Runtime<E: HostEngine>` and `RuntimeInstance`, wired through `wasmcm-canonical`'s scalar flat lift/lower and `wasmcm-host-api`'s `HostEngine` trait. The crate stays `#![no_std] + alloc`, matching the surrounding wasmcm-* crates; the integration test alone pulls in `wasmcm-parser` (dev-dep) and `wasmcm-adapter-wasmtime-core` (dev-dep, path). Workspace `Cargo.toml` needed no new lines — `wasmcm-canonical` was already listed under `[workspace.dependencies]`.

**State carried between `instantiate` and `call_scalar_export`.** `RuntimeInstance` owns three things:
- `modules: Vec<ModuleHandle>` — the compiled core modules, indexed by `CoreModuleIdx`, kept alive so the engine's handle-table entries do not get released between calls.
- `core_instances: Vec<InstanceHandle>` — instantiated core instances, indexed by `CoreInstanceIdx`.
- `exports: BTreeMap<String, ExportBinding>` — one entry per canon-lift-backed component export, keyed by the plain export name. Each `ExportBinding` holds the resolved core `FuncHandle` plus a `SignatureCache` (a digest of the IR `FuncType` where every param/result is classified `Scalar(PrimValType)` or `NonScalar { kind: &'static str }`, so mixed-shape signatures still let the M3-supported subset call cleanly and the M4 shapes surface a specific diagnostic at call time).

**Canon-lift bookkeeping.** `Runtime::instantiate` refuses nested components, component-instance definitions, root-level imports, and any deferred-feature bit (`Async`, `Stream`, `Future`, `ErrorContext`, `Threads`, `SharedThreads`, `Values`, `MapType`, `FixedLengthList`) before touching the engine. It then compiles every `core_module`, instantiates every `core_instance` (only the `Instantiate { args: [] }` shape at M3), and walks `component.exports`. For each `SortIdx::Func` export whose `component.funcs[..]` entry has `Origin::Canon(k)`, `try_bind_export` reads `component.canon[k]`, expects `Canon::Lift { core_func, ty, .. }`, and `resolve_canon_lift_target` follows `core_funcs[core_func] → Origin::Alias → aliases[..] → Alias::CoreInstanceExport { sort: CoreFunc, instance, name }`, uses the interned name to call `engine.instance_export_func(core_instances[instance], name)`, and finally looks up `component.types[ty]` as `TypeDef::Func(&FuncType)` to build the signature cache. Canon opts `memory` / `realloc` are ignored per the task — the scalar path does not touch them.

**Fixtures actually reached.** Both `01-scalar` (`add(u32,u32)->u32`) and `02-multi-param` (`sum9((u32)*9)->u32`) reach `call_scalar_export` cleanly and return the expected results (5 and 45); `01-scalar` also verifies wrap-on-overflow. `03-string-in` is exercised as the aggregate-bail companion — either its `instantiate` returns `Unsupported(...)` (if the fixture's canon opts / core-instance args fall outside M3's tolerance) or its `call_scalar_export` returns `Unsupported("export '...' has a non-scalar param (string)...")`; both outcomes are asserted non-panicking with a diagnostic. `RuntimeInstance` derives `Debug`; `HostEngine`, `ComponentValue`, and `CanonError` are re-plumbed via `#[from]` on `RuntimeError`.

**Tests added (13 new, 181 total workspace).**
- Unit (`src/lib.rs`, 6): `feature_label_covers_every_deferred_arm`, `is_scalar_prim_admits_the_twelve_scalar_arms`, `core_and_host_value_round_trip`, `host_value_to_core_rejects_non_flat_variants`, `signature_cache_extracts_scalar_shape`, `signature_cache_records_non_scalar_reason`.
- Integration (`tests/m3_exit_criterion.rs`, 7): `scalar_add_end_to_end`, `multi_param_sum9_end_to_end`, `call_missing_export_returns_missing_export_error`, `call_with_wrong_arity_bails_with_unsupported`, `string_in_bails_cleanly_at_call_time`, `instantiate_rejects_nested_components`, `instantiate_rejects_deferred_features`.

`cargo check --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` all pass with zero failures across 181 tests.

Files touched:
- `/Users/zacharywhitley/git/wasm-cm/crates/wasmcm-runtime/Cargo.toml`
- `/Users/zacharywhitley/git/wasm-cm/crates/wasmcm-runtime/src/lib.rs`
- `/Users/zacharywhitley/git/wasm-cm/crates/wasmcm-runtime/tests/m3_exit_criterion.rs`