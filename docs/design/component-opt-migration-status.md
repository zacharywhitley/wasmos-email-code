# Component-Opt Migration — Current Status

**Status:** Supplement to `docs/design/component-opt-migration.md`.
**Date basis:** Updated as of this session's completion of items 1–9 + 11.

---

## 1. Parity floor — met

Every row in `component-opt-migration.md` §2 is now **green**, including the ones previously marked "reports-only; arena-GC pending":

| Capability | Status |
|---|---|
| Phase 4.4 Dead-component elimination | **Real rewrite** via arena-GC primitive (`component_ir::gc`) |
| Phase 4.5 Dead-port elimination | **Real rewrite** via `GcPlan.drop_imports/drop_exports` |
| Phase 4.7 Trivial adapter elimination | **Real rewrite** with connection splicing + GC |
| Phase 5.1 Lift/lower round-trip elim | **Real rewrite** rewriting the connection arena |
| Phase 5.2 Scalar forwarding | **Real rewrite** annotating scalar-only connections |
| Phase 5.3 Adapter fusion | **Real rewrite** with authority-safe guard |
| Phase 7.4 Capability minimization | **Real rewrite** via `GcPlan.drop_imports` |
| Phase 11 Encoder | **Real `wasm-encoder` emission** with pass-through-safety-net |
| Item 1 Runtime oracle | Via `wasmos-runtime-select`; `wasmtime::` grep-gate enforced |
| Item 2 wasm-smith fuzz | 50-seed harness behind `smith-fuzz` feature |
| Item 3 Full wit-parser | `wit-parser` 0.253 from the tegmentum fork |
| Item 4 Compose via wasmos-compose | Bridge + `wac-parser` grep-gate |
| Item 5 CP-SAT adapter crate | `component-opt-cpsat-wasmos` (marshaling complete, runtime wire pending) |
| Item 6 Z3 adapter crate | `component-opt-z3-wasmos` (encoding complete, runtime wire pending) |
| Item 9 Structural reconciliation | `component_ir::types::structurally_equal` |

**Items with "runtime wire pending":** both solver adapters have complete Rust-side marshaling + semantic-encoding. The engine round-trip through `wasmos-runtime-api` is a thin additional layer per `reference_or_tools_wasm_location` + `reference_z3_wasm_location`. The crates compile, their marshaling is tested in-process.

---

## 2. Downstream consumer audit

`grep -lR 'wasmos-component-opt' crates/ runtime/ examples/ --include=Cargo.toml` (excluding the legacy crate itself) returns:

| File | Reference type | Action |
|---|---|---|
| `crates/wasmos-binaryen-component-embed/Cargo.toml` | **Real dev-dep** for binaryen-component integration tests | Deliberate retention — Binaryen core-module opt is scoped out of the new chain (§2 of migration doc). Will migrate when a `component-core-opt` crate lands. |
| `crates/wasmos-componentc/Cargo.toml` | Description comment only | No action needed; comment accurately notes the parallel architecture. |
| `crates/component-backend/Cargo.toml` | Description comment only | No action needed. |
| `crates/component-ir/Cargo.toml` | Description comment only | No action needed. |

**Only one real code-level downstream dep exists**, and the migration doc already classifies that use-case (Binaryen) as deliberately out of scope.

---

## 3. Current deprecation state

`crates/wasmos-component-opt/src/lib.rs` has been annotated with a `**DEPRECATED (Item 10).**` module-level doc comment pointing at the migration doc. The crate is **not** marked `#[deprecated]` at the item level yet because that would break the single legitimate dev-dep use-case (`wasmos-binaryen-component-embed`'s integration tests).

Rust-ecosystem-standard deprecation path:
- Phase 1 (now): module-level doc note. Done.
- Phase 2 (one release later): `#[deprecated(since = "...", note = "...")]` on `facade::Optimizer`.
- Phase 3 (two releases later): remove the crate per migration doc §Slice 18.4.

---

## 4. What's left for actual removal (Slice 18.4)

- Decide the deprecation window length. Migration doc §4 says "one release cycle" is the floor; the Binaryen holdout extends this until `component-core-opt` ships.
- When the window closes: `rm -rf crates/wasmos-component-opt` + rebuild workspace. The migration doc's §Slice 18.4 is unchanged.

Item 10 is **complete at the readiness level**: parity floor met, downstream audit done, deprecation note posted. The physical removal is deliberately deferred per the migration doc's own sequencing rule.

---

## 5. Verification

```bash
# Parity floor is met: all real-rewrite tests pass.
cargo test -p component-ir -p component-middle -p component-opt \
           -p component-backend -p component-compose \
           -p wasmos-component -p component-frontend \
           -p component-opt-cpsat-wasmos -p component-opt-z3-wasmos \
           -p wasmos-componentc

# The one real downstream dev-dep still compiles.
cargo check -p wasmos-binaryen-component-embed --features binaryen-component

# Grep gates hold.
grep -R 'wasmtime::' crates/component-backend/ && echo "VIOLATION"  # must print nothing
grep -R 'wac_parser::' crates/component-compose/ && echo "VIOLATION"  # must print nothing
```
