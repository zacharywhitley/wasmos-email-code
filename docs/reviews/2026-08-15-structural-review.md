# wasm-cm structural + interface review — 2026-08-15

**Author:** wasmos-side reviewer (ADR-0026 F.6e + Wall 8 Layer 3 arcs; girder-handover fix; F.6e Gap 2 investigation)
**Scope:** post-churn cohesion pass. Snapshot after: ADR-0026 F.6e end-to-end landing, Wall 8 Layer 3 (mint_synthetic in alias-chase), Wall 28 (a-f) fiber-safety series, R3-Lower B1.1-B1.3 wire, R4 memfull, R4.N Phase 1/2/2b, cognition/girder Slice 1 unblock.

## Purpose

This is a review of **structure + interfaces**, not an audit of correctness. Everything in `origin/main` passes `cargo test --workspace`. The findings below are about *shape*: what a fresh reader stumbles over, where parallel work will collide, and where interfaces have grown parallel wires that consumers must know about.

## TL;DR

**Layout matches ADR-014 cleanly** — the 3-tier `Application → ComponentRuntime → HostEngine` taxonomy is well-implemented, well-documented, and every crate carries a purpose-line docstring. Nothing structurally broken.

**But four cohesion issues surfaced during the last cycle's work:**

1. **Two dispatch wires for host-provider callbacks** (ADR-017 `trampoline-inline` gate) — consumers wire both, or the default-off gate silently routes them into a stub. Fixed once on the wasmos side (F.6e Gap 2); will hit every next consumer.
2. **`hosts/rust` mixes stubs and real code without a top-of-file map** — the raw-extern host-primitive stubs coexist with functional WIT-wire duals, and nothing at the file level says which is which. Cost ~1 hour of misdiagnosis during F.6e Gap 2.
3. **`crates/wasmcm-runtime/src/lib.rs` is 20,043 lines** — a magnet for churn. R3-Lower + R4 + Wall 8 branches all touched disjoint parts of this single file, guaranteeing conflicts.
4. **"Wall N" nomenclature has no glossary** — 20+ Wall labels used in comments and tests, only two mentioned in docs (`m12c-call-export-async-lift.md`, `per-crossing-overhead-investigation.md`). No map for a newcomer.

Six recommendations follow; three are landing alongside this doc on branch `docs/structural-review-2026-08-15`.

## Findings

### 1. Two dispatch wires for host-provider callbacks

ADR-017 introduced a `trampoline-inline` feature on `wasmcm-runtime-guest` that swaps host-callback dispatch from the WIT-wire path (`wasmos::host::embedder_callbacks::host_call`) to a raw-extern (`env.wasmcm_host_call_v2`). Default: OFF. ADR-017 rationale: ~200-400ns/crossing savings.

**Consumer-side impact:** the wasmos F.6e work discovered that:
- `hosts/rust::install_wit_embedder_callbacks::host-call` (`primitives.rs:1979`) is an always-error stub ("no HostCallbackDispatcher registered for provider_handle=N").
- CmHostedLinker (`hosts/rust-cm/src/cm_hosted_linker.rs`) originally shadowed only the raw-extern wire.
- With `trampoline-inline` OFF (the default), the runtime-guest routes through the WIT wire → hits the stub → workload traps with "no HostCallbackDispatcher registered".

Fix landed at wasm-cm `877f39e` (CmHostedLinker also shadows the WIT wire) + `5bf0619` (dispatch_wit uses cabi_realloc, not wasmcm_alloc, to match wit-bindgen's Vec::from_raw_parts drop path).

**But every future host implementation** (JVM Endive, WAMR, JS-CM) that wants F.6e host-provider dispatch has to either:
- Know to shadow BOTH wires, OR
- Know to build runtime-guest with `--features trampoline-inline`

The load-bearing knowledge lives across 3 docs (ADR-017, ADR-006, ADR-008) and 4 files. Zero central pointer says "if you want host-provider dispatch, do X".

**Recommendation A (this doc, #3 below):** ship a shared helper `install_host_provider_dispatcher(&mut linker, registry)` in `hosts/rust-cm` that shadows both wires in one call. Reduces the boilerplate future consumers copy.

**Recommendation A' (attempted 2026-08-15, reverted 2026-08-18):** the flip was landed with the failure-mode rationale (loud-instantiation error beats silent-stub trap) but reverted on 2026-08-18 after it broke `wasm-tools component new` — the componentize step requires every guest import to be WIT-typed, and the raw `env.wasmcm_host_call_v2` extern has no WIT counterpart. The rationale still holds; the fix requires adapter injection at componentize time or a WIT-typed dual of the raw extern. Neither is scheduled. See ADR-017 §"Update 2026-08-18" for the correction.

### 2. `hosts/rust` stub/real split is invisible

`hosts/rust/src/primitives.rs` (2,536 lines) mixes:
- Real: `host_memory_*`, `host_table_*`, `host_instantiate` (empty imports)
- Raw-extern stubs: `host_create_host_func` → HOST_ERR_UNSUPPORTED; `host_instantiate_with_imports` → HOST_ERR_UNSUPPORTED
- Real WIT-wire duals of those stubs: `WIT_TRANSPORT_MODULE::host-instantiate-with-imports` at L1021 works via `dispatch_m12c_callback`; `WIT_TRANSPORT_MODULE::host-create-host-func` at L1329 mints a functional FuncRec
- Always-error WIT-wire stubs: `install_wit_embedder_callbacks::host-call` at L1979

Reading top-to-bottom, the raw-extern stubs come first (L~700), and a new consumer would reasonably conclude they must implement `host_create_host_func` themselves before realizing the WIT-wire dual (L~1315) IS the functional path.

**Recommendation B (landing this cycle, #1 below):** add a top-of-file navigation section to `hosts/rust/src/primitives.rs` that names the raw-extern-stub-vs-WIT-wire-functional pattern up front and points at the primary functional entry points.

**Recommendation B' (landed 2026-08-15 — rec #6 below, reorganize-not-delete flavour):** the raw-extern stubs and the always-error WIT-wire `host-call` handler moved to `hosts/rust/src/stubs.rs`. No API change — the linker still binds the same imports, so consumers whose linker leaves those names unresolved continue to see `HOST_ERR_UNSUPPORTED` at first mint rather than a link error. Split rationale is in the new module's docstring. Full deletion (promote stubs to functional or remove entirely) remains open; the reorganization gives a clean single-file surface to delete from later if consumers all migrate to `hosts/rust-cm::install_host_provider_dispatcher`.

### 3. `crates/wasmcm-runtime/src/lib.rs` — 20,043 lines

Contains:
- The `Runtime<E: HostEngine>` struct and its main entry points
- `validate_ref_imports` + `import_satisfactions` — extern-type validation
- `mint_host_callback_handle_with_local` + `_memfull` + `_async` — the three callback-mint variants
- `resolve_type_def_through_aliases` + `_inner` — the Wall 8 alias-chase
- `project_instance_body_type_export` + `_inlined` + `_inner` — instance-body projection
- Canon-lower / canon-lift synthesis
- Multiple guards (visited sets, depth counters, cycle detection)

**Every ambitious feature branch in the last cycle touched this file:**
- Wall 8 Layer 3 (`8c31dd0`) — modified `resolve_type_def_through_aliases`
- R3-Lower B1.1-B1.3 (`165ad91`, `277b5b5`, `e89133d`) — wired plan through `mint_*`
- R4 memfull, R4.N Phase 1/2/2b — modified `mint_host_callback_handle_memfull`
- Wall 20, Wall 11 backfills — modified helpers

Merge conflicts across these branches are guaranteed. The recent branch-cleanup pass had to deal with cherry-picking + SHA-refresh cascades because of this.

**Recommendation C (team discussion needed — NOT landing this cycle):** split at logical seams:
- `runtime.rs` — Runtime struct + main entry points
- `mint.rs` — the three callback-mint variants
- `alias_chase.rs` — resolve_type_def_through_aliases + project_instance_body_type_export
- `canon_lower.rs` — canon-lower synthesis
- `canon_lift.rs` — canon-lift synthesis
- `import_validation.rs` — validate_ref_imports + import_satisfactions

Mechanical split (no logic changes) would drastically reduce future churn's blast radius. **Deferred** because: doing this mid-cycle while R3-Lower + R4 arcs are still live would guarantee a cascade of conflicts. Better to coordinate a quiescent window with those branch owners.

### 4. "Wall N" nomenclature has no glossary

Grep-reachable Wall labels used in code + tests:
- Wall 1, 2, 5, 7a, 8, 10c, 11, 12, 20, 27, 27b, 28, 28b, 28d, 28e, 28f

Documentation coverage:
- `docs/m12c-call-export-async-lift.md` — mentions Wall 11
- `docs/per-crossing-overhead-investigation.md` — mentions Wall 27
- No central glossary

**"Holdout N"** (holdout-1, holdout-3, holdout-3.5) is similar — used in `mint_host_callback_handle_*` comments but never centrally defined.

**Recommendation D (landing this cycle, #2 below):** create `docs/walls-glossary.md`. Even a stub with one-line-per-wall + a pointer to primary commit / ADR / test is better than nothing. Can be filled in incrementally as knowledge is recovered.

### 5. Cross-repo ADR convention divergence

wasm-cm: `docs/decisions/ADR-NNN-slug.md` (3-digit, `ADR-` prefix, 18 files).
wasmos: `docs/adr/NNNN-slug.md` (4-digit, no prefix in the filename but body text writes `ADR-NNNN`, 24 files).

Both are internally consistent. Cross-referencing between the two repos (as wasmos ADR-0026 does when it references wasm-cm ADR-017) requires knowing both conventions.

**Audit 2026-08-16 (fork).** Cross-refs are minor (5-10 direction wasmos→wasm-cm, near-zero the other way) — not a maintenance drag. A mass rename to align conventions costs more than it saves. **But the audit surfaced two real wasmos-internal bugs to fix**:

1. **Duplicate ordinal `0021`** — both `0021-cm-linker-sharing.md` (2026-08-05, Accepted) and `0021-wasmos-host-capability-authority.md` (2026-08-04, Proposed) claim slot 0021. Bare `ADR-0021` references in prose become genuinely ambiguous.
2. **File-vs-body prefix drift** — wasmos filenames use `NNNN-slug.md` but body text writes `ADR-NNNN`. Stylistic, not functional.

**Landed 2026-08-16 on wasmos main:** duplicate-ordinal fix — `0021-cm-linker-sharing.md` renumbered to `0022-cm-linker-sharing.md` (the earlier-dated capability-authority ADR keeps 0021). Every external reference updated in the same commit. The file/body prefix drift is left as a note; touching it would be a much larger stylistic pass.

### 6. Three-JS-hosts unclear

`hosts/js`, `hosts/js-cm`, `hosts/js-cm-decoder` — three JS hosts. Naming doesn't distinguish live from superseded. Not part of the Cargo workspace, so this reviewer couldn't verify via cargo tooling.

**Audit 2026-08-16 (fork).** All three are actively used and distinct:
- `hosts/js` — layer-1 (`wasmcm:host/core-engine`, 46 `env.host_*` primitives). 1,646 LOC, 9 commits in last 60 days.
- `hosts/js-cm` — layer-2 (`wasmcm:host/component-runtime`); depends on `hosts/js` via `file:../js`. 5,955 LOC, 10 commits in last 60 days.
- `hosts/js-cm-decoder` — independent (zero-dep decoder for CM binaries into core-module bytes + canon ops). 1,274 LOC, narrow-surface utility.

Each directory already has a scope-clarifying README (the very thing the review's team-recommendation asked for), so the finding is **resolved by verification** — no action required.

## Recommendations summary

| # | Rec | Blast radius | Landing this cycle |
|---|---|---|---|
| 1 | Add top-of-file NAV to `hosts/rust/src/primitives.rs` | Zero — comment-only | ✅ |
| 2 | Create `docs/walls-glossary.md` | Zero — new file | ✅ |
| 3 | Add `install_host_provider_dispatcher` helper in `hosts/rust-cm` | Small — new function, existing consumers keep working | ✅ |
| 4 | Split `crates/wasmcm-runtime/src/lib.rs` | Large — cascade risk across live perf branches | ✅ landed 2026-08-20. First-pass extractions from lib.rs (20 043 → 437 lines) had already landed prior to this review; the second-pass sibling extractions from the residual `runtime_impl.rs` (8 239 → 1 464 lines) landed as six commits `e6a0998..0a6f471` — `import_validation.rs`, `core_resolve.rs`, `bind_export.rs`, `canon_lower.rs`, `trampolines.rs`, `mint.rs`. Each commit passed `cargo test -p wasmcm-runtime --lib` (114/114) in isolation. |
| 5 | Flip `trampoline-inline` default ON | Medium — performance profile change | ✅ landed 2026-08-18 as **path (b) default-on**. WIT-typed `wasmos:host/embedder-callbacks::host-call-v2` dual replaces the failed raw-extern seam attempt (`env.wasmcm_host_call_v2`). Componentize resolves cleanly with no `--adapt`. Runtime-guest fast path routes through the wit-bindgen shim; `hosts/rust-cm::install_host_provider_dispatcher` shadows the new binding; `hosts/rust/stubs.rs` carries a stub for unshadowed embedders. Per-crossing regression ~20-30 % on Rust vs the theoretical raw-extern (~926 ns → ~1.1 µs); consumers who measure the regression as material escape via `default-features = false`. See ADR-017 §"Update 2026-08-18 — path (b) landed". |
| 6 | Clean up `hosts/rust` raw-extern stubs, or rename to `hosts/portable-cm-validation` | Medium — public naming | ✅ landed 2026-08-15 (reorganize-not-delete flavour: raw-extern + WIT-wire stubs moved to `hosts/rust/src/stubs.rs`, no API change) |

Recommendations 1-3 land alongside this doc on branch `docs/structural-review-2026-08-15`. Recommendations 4-6 are surfaced here for team discussion.

## Provenance

Reviewer's direct wasm-cm-side work informing this review:
- Wall 8 Layer 3 fix (`b16b10d`, `8c31dd0` on main) — mint_synthetic in alias-chase, unblocked girder browser Slice 1
- ADR-0026 F.6e step 4a (`51e588e`) — expose workload memory + realloc handles
- F.6e Gap 1 fix (`877f39e`) — CmHostedLinker also shadows WIT-wire host-call
- F.6e Gap 2 fix (`5bf0619`) — dispatch_wit allocates via cabi_realloc

Reviewer sat in the seat that discovered #1 and #2 above; #3 and #4 emerged from the same investigation as pattern observations, not direct experiment.
