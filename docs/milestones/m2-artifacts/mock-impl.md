All checks pass for the mock crate. Summary:

---

**Mock core engine landed in `adapters/mock/`.** Six source files (`lib.rs`, `engine.rs`, `module.rs`, `instance.rs`, `storage.rs`, `dispatcher.rs`) plus `tests/exit_criterion.rs`.

**Registration API.** `MockEngine::register_module(bytes, ModuleDescriptor)` keys descriptors off the exact byte contents passed to `compile`; `compile` returns `Error::Compile("mock: module not registered")` for unknown bytes. Descriptors are hand-authored via `ModuleDescriptor::builder().import(...).export_func(name, ty, |ctx, args| ...).export_memory(...).build()`. Function bodies are Rust closures with signature `Fn(&MockCallCtx, &[Value]) -> Result<Vec<Value>, TrapCode>`; the ctx exposes `export_func`, `export_memory`, `import_func` so bodies can call back into the engine to invoke other exports or imports.

**Dispatcher pattern.** Because the mock does not run guest Wasm, `ExternBinding::Func` bindings do not marshal through `wasmcm_alloc`/`wasmcm_dispatch`. Instead: `register_callback(id, closure)` binds a specific `callback_id` to a Rust closure (per-id takes priority); `register_dispatcher(closure)` installs a catch-all `Fn(u64, &[Value])`. Calling a `FuncEntry::Dispatched` handle looks the closure up (dropping the state lock first to avoid reentrancy deadlock) and invokes it. `dispatcher.rs` still ships `encode_frame`/`decode_frame` that round-trip against a `MemoryStore` using the frozen `wasmcm_host_api::dispatcher` constants, so future runtime code can verify wire-format conformance against the same mock.

**Tests passing.** 13 unit tests (storage/memory/table/global bounds, dispatcher-frame round trips including NaN payload bits, engine capability + compile/callback/import error paths) + 2 integration tests in `tests/exit_criterion.rs` + 1 doctest — 16 new. All 39 pre-existing tests and Agent A's 14 host-api tests still pass (69 total across `cargo test --workspace --exclude wasmcm-adapter-wasmtime-core`). Clippy pedantic clean under `-D warnings`; `cargo fmt --check` clean.

**M2 exit criterion.** `m2_full_story` in `adapters/mock/tests/exit_criterion.rs` boxes `MockEngine` behind `dyn HostEngine` after construction, then walks: register descriptor → compile → instantiate (no imports) → export lookup → `add(2,3) == 5` → bulk + typed memory round trip → capability report. Passing this proves M2 — WasmCM code can drive compile / instantiate / call / memory ops through the engine trait without depending on an engine.

**Out of scope.** `adapters/wasmtime-core/` was added to the workspace by another actor during my session and does not compile (16 rustc errors). It is off-limits per my scope, so I ran verification with `--exclude wasmcm-adapter-wasmtime-core`. Bare `cargo check --workspace` will fail until whoever owns that crate finishes it.

**Files:** `/Users/zacharywhitley/git/wasm-cm/adapters/mock/Cargo.toml`, `/Users/zacharywhitley/git/wasm-cm/adapters/mock/src/{lib,engine,module,instance,storage,dispatcher}.rs`, `/Users/zacharywhitley/git/wasm-cm/adapters/mock/tests/exit_criterion.rs`.