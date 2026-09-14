All checks pass. 168 tests total, 0 failing. Let me finalize with a quick review of what was built.

Files created in `/Users/zacharywhitley/git/wasm-cm/crates/wasmcm-canonical/`:
- `Cargo.toml` — added `thiserror` and `wasmcm-ir` workspace deps
- `src/lib.rs` — module tree + re-exports (replaced stub)
- `src/error.rs` — `CanonError` (5 variants per spec)
- `src/core_ty.rs` — `CoreFlatType`, `CoreValue` (crate-local 4-arm flat vocab)
- `src/value.rs` — `ComponentValue` (12 scalar arms, `#[non_exhaustive]`)
- `src/layout.rs` — `alignment`, `size_of`, `flatten`, `align_up`, `MAX_FLAT_PARAMS`, `MAX_FLAT_RESULTS`
- `src/flat.rs` — `flat_lift`, `flat_lower`, `validate_char`
- `src/mem.rs` — `load_scalar`, `store_scalar`
- `tests/layout.rs` — 16 tests
- `tests/flat.rs` — 32 tests
- `tests/mem.rs` — 26 tests

---

**Milestone 3 — Canonical ABI scalar arms — complete.** Scoped strictly to `crates/wasmcm-canonical/`; no other crate touched. Workspace: `cargo check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --workspace` all pass. 168 total tests, 0 failing (91 pre-existing all still green, 74 new tests added: 16 layout + 32 flat + 26 mem).

Files: `Cargo.toml` (added `thiserror`, `wasmcm-ir`), `src/lib.rs`, `src/error.rs`, `src/core_ty.rs`, `src/value.rs`, `src/layout.rs`, `src/flat.rs`, `src/mem.rs`, plus three integration test files.

**Design decisions.**
1. `ComponentValue` is `#[non_exhaustive]` with only the twelve scalar arms — M4 grows aggregate variants without a semver bump; downstream matches must use a wildcard arm.
2. `CoreValue` / `CoreFlatType` are crate-local 4-arm enums, deliberately distinct from `wasmcm_host_api::Value` (7 arms with V128/FuncRef/ExternRef). Rationale: the Canonical ABI's flat vocabulary is strictly 4 arms per §Flattening; keeping a local enum makes matches exhaustive, avoids an upward dep on host-api, and preserves `no_std` cleanliness.
3. `CanonError` is exactly the 5-variant contract the task specified. Aggregate/deferred types (`String`, `ErrorContext`) that reach a scalar entry point are rejected via `TypeMismatch { expected: "scalar prim", found: "string" | "error-context" }` rather than by introducing a new variant.
4. Layout functions (`alignment`, `size_of`, `flatten`) accept the full `PrimValType` per the specified signature; `String`/`ErrorContext` return placeholder values (4/0/empty-vec) since the public flat/load/store paths already reject them.
5. NaN payloads are preserved verbatim via `f32/f64::from_bits`/`to_bits`, per `docs/dispatcher-frame.md` (canonical NaN forcing is a deferred canon-opt).
6. Memory helpers do not enforce alignment — Rust `[u8]` and core-Wasm both permit unaligned access; alignment is a canon-opt static-layout concern.
7. OOB uses `checked_add` on offset+need so near-`u32::MAX` offsets do not wrap.

**Spec deviations.** One material one: `bool` lift/load is strict (0 or 1 only) rather than "any non-zero as truthy". Documented in `error.rs` and marked `SPEC NOTE:` at each call site — chosen to catch guest lowering bugs early during M3–M5.

**Tests written (74).** Layout: constants (2), alignment (4), size_of (4), flatten (3), align_up (3). Flat: per-type round-trips (12), signed/unsigned/bit-pattern lowering shape (4), invalid bool (2), invalid char (3) + boundary accept (1), wrong arity (2), wrong flat type (4), out-of-scope types (2). Mem: aligned round-trips (10), NaN preservation (2), misaligned round-trips (4), endianness (3), invalid byte/codepoint (3), OOB (4), out-of-scope types (2).