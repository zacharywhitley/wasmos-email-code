Here is my adversarial review of `adapters/mock/` (crate builds, all 15 tests pass, clippy clean at pedantic level — so these are semantic/coverage concerns, not compile failures).

---

**1. Null-collision for the first `FuncHandle` inserted into any handle table.**
- `crates/wasmcm-host-api/src/handle.rs:217` — the very first `insert()` on an empty `HandleTable` returns `Handle::new(0, 0)`.
- `crates/wasmcm-host-api/src/handle.rs:102-104` — `to_raw()` packs `(gen << 32) | slot`, so slot=0/gen=0 encodes as the literal `u64` value `0`.
- `adapters/mock/src/dispatcher.rs:111-116` — the wire format uses `0` to mean "null" per `docs/dispatcher-frame.md §Per-type layout` ("Zero is reserved for null and never assigned").
- **Failure mode:** put the first-ever installed `FuncHandle` into a `Value::FuncRef(Some(h))`, encode into a dispatcher frame, decode it back → `Value::FuncRef(None)`. Silent data loss on any funcref round-trip involving the first funcref. The `HandleTable::insert` contract must be tightened to never assign the sentinel raw value, or the frame encoding must add +1 / another bijection.

**2. `Value::ExternRef(Some(0))` is silently converted to `None` on decode.**
- `adapters/mock/src/dispatcher.rs:115` — `write_one` writes `id.unwrap_or(0)`, so `Some(0)` and `None` write the same byte pattern.
- `adapters/mock/src/dispatcher.rs:143-146` — `read_one` returns `None` for raw `== 0`.
- **Failure mode:** encoder never rejects `Some(0)`; the caller loses `Some(0)` without any error. The spec says "0 reserved for null and never assigned", but the adapter does not enforce that at the boundary.

**3. 32-bit memory can be grown past the core-Wasm 65536-page cap.**
- `adapters/mock/src/storage.rs:32-39` and `61-79` — `MemoryStore::new` and `grow` only enforce `ty.max_pages`. Neither consults `ty.is64` to cap a `is64=false` memory at 65536 pages.
- **Failure mode:** a caller declaring `MemoryType { is64: false, min_pages: 1_000_000, .. }` gets a 60-GB allocation and `memory_size_pages()` returning >`u32::MAX`, violating the core spec. This is exactly what `EngineCapabilities.memory64=false` on a real adapter is meant to prevent, and the mock has no policy for it.

**4. `Error::Unlinkable` is used for a *runtime* dispatch failure (wrong Error variant).**
- `adapters/mock/src/engine.rs:299-303` — `dispatch_callback` returns `Error::Unlinkable(...)` when no per-id callback and no catch-all dispatcher are registered. But this is called from `call()`, after `instantiate` has already succeeded and returned.
- **Failure mode:** downstream match arms that reserve `Unlinkable` for "linking failed at instantiate time" (per the type's docstring) see an Unlinkable arriving from a `call`, breaking that invariant. Should be `Trap(TrapCode::Other(_))` or `Invalid`.

**5. Mock function bodies that panic escape as Rust panics, not as canonical traps.**
- `adapters/mock/src/engine.rs:574-599` — `body(&ctx, args)` is invoked with no `catch_unwind` wrapper. Only explicit `Err(TrapCode::_)` returns become `Error::Trap`.
- **Failure mode:** a body that panics (index-out-of-bounds, `unwrap` on `None`, arithmetic overflow, an internal `assert!`) tears through the mock and out of `call()`. ADR-002's contract ("Adapters that cannot classify a trap emit `TrapCode::Other` and preserve the underlying message") is violated for the entire class of un-caught body panics, and downstream code that treats `HostEngine::call` as total-with-`Result` is wrong on the mock.

**6. Start-function signature mismatch is misclassified as `Error::Invalid`, not `Error::Uninstantiable`.**
- `adapters/mock/src/engine.rs:506-516` — the `map_err` only translates `Error::Trap` → `Error::Uninstantiable`. Any other error (notably `Error::Invalid` from `typecheck_call` if the start function is not `() → ()`) propagates as-is.
- **Failure mode:** a caller registering a module with `start = "init"` where `init` has signature `(i32) -> ()` gets `Error::Invalid("mock call: expected 1 args, got 0")` from `instantiate`, not the documented `Error::Uninstantiable`. This also silently accepts start functions that *aren't* exported as `() -> ()` — the mock never validates the signature separately.

**7. `EngineCapabilities` reports every core-Wasm proposal as available regardless of what the mock actually implements.**
- `adapters/mock/src/engine.rs:182-194` — `gc`, `exceptions`, `threads`, `memory64`, `tail_call`, `function_references` are all hard-coded to `true`.
- **Failure mode:** the mock has no GC value types, no exception values, no shared-memory semantics, no `MemoryStore` behaviour for `shared=true`, no true memory64 enforcement (see #3). A guest CM runtime doing feature negotiation against `engine_capabilities()` on the mock will proceed to instantiate a component that requires threads/gc/etc. and then hit undefined behaviour when it exercises those features. The docstring ("mock's semantics are not affected by the underlying real engine's feature gates") acknowledges this, which just means capability reporting is intentionally lying — which is exactly the reviewer's concern.

**8. Inconsistent trap taxonomy for memory OOB (arithmetic overflow → `Error::Io`, range overflow → `Error::Trap(MemoryOutOfBounds)`).**
- `adapters/mock/src/storage.rs:88-99` — `range_ok` classifies `offset+length` overflow as `Error::Io`, `offset > usize::MAX` as `Error::Io`, `end > bytes.len()` as `Error::Trap(TrapCode::MemoryOutOfBounds)`. Three semantically-identical OOB cases, two different `Error` variants.
- **Failure mode:** a caller matching `Err(Error::Trap(TrapCode::MemoryOutOfBounds))` to convert to a canonical Wasm memory trap misses the overflow cases and treats them as I/O errors. All three should be the same trap code.

**9. `encode_frame` / `decode_frame` never verify `base` alignment.**
- `adapters/mock/src/dispatcher.rs:50-88` — the reference algorithm in `docs/dispatcher-frame.md §Layout` presumes the caller has allocated at a base aligned to `frame_align(types)` (via `wasmcm_alloc(size, align)`). The mock accepts any `base` and computes offsets from it.
- **Failure mode:** a caller who miscomputes the alignment gets a frame that is legal (Wasm memory has no alignment traps) but disagrees with what a spec-conformant guest reads. The mock is meant to be the "peer" tests round-trip against; if it doesn't enforce the invariant, the invariant isn't a testable one.

**10. `encode_frame`'s offset arithmetic wraps silently in release builds.**
- `adapters/mock/src/dispatcher.rs:70-71` — `let off = base + u64::from(offset_of(types, i));` uses plain `+`, but the docstring at line 49 says "Panics if `base + frame_size(types)` overflows `u64`."
- **Failure mode:** in debug the promise holds; in release the addition wraps, and the ensuing `mem.write_*` may succeed at a wrapped-around offset or fail with `MemoryOutOfBounds` for the wrong reason. The docstring is a lie in release.

**11. The `Dispatched` func-import path never exercises the frozen wire format.**
- `adapters/mock/src/engine.rs:601-603` — `call()` on a `FuncEntry::Dispatched` invokes the Rust closure directly, bypassing everything in `adapters/mock/src/dispatcher.rs`.
- `adapters/mock/src/dispatcher.rs:1-15` — the module docstring frankly admits this ("The mock's fast path for function-import invocation is a direct Rust closure, so nothing in the mock's HostEngine implementation actually walks the wire format").
- **Failure mode:** the mock is not a faithful reference implementation of the ADR-002 dispatcher pattern. Any bug in the frame encode/decode that is not caught by the two round-trip unit tests in `dispatcher.rs::tests` (which only cover `(i32 f64 i32)` and an all-types tuple) survives into the wasmtime-core adapter unnoticed. Missing frame layouts from the spec's example table: `()`, `(i32)`, `(i32 i32)`, `(i32 i64)`, `(i32 v128)`, `(externref)` — each covered in `wasmcm_host_api::dispatcher::tests::frame_size_examples` for sizing, but *none* covered for encode/decode round-trip.

**12. Test coverage gap on the trait surface.** The `HostEngine` trait has ~38 methods; the mock's two integration tests (`m2_full_story`, `m2_dispatched_import_invocation`) exercise ~10. Zero trait-level coverage for:
- `module_imports`, `module_exports`
- `instance_export_table`, `instance_export_global`
- `table_type_of`, `table_size`, `table_grow` (success + failure), `table_get`, `table_set` (including wrong-element-type)
- `global_type_of`, `global_get`, `global_set` (mutable/immutable/type-mismatch)
- `memory_type_of`, `memory_size_pages`, `memory_grow` (success + past-max)
- Duplicate import supplied → `Error::Unlinkable` (implemented at `engine.rs:389-394`, but never tested)
- Start function that traps → `Error::Uninstantiable` (branch at `engine.rs:513`, never taken by a test)
- `EngineCapabilities::none()` blocking a required feature end-to-end
- `Value::FuncRef(Some(h))` round-trip through the frame with a real (installed) handle — coupled to finding #1, would surface the null-collision bug immediately.