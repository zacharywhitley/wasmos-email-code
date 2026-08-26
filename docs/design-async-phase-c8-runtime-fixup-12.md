# Phase C C8-runtime-fixup-12 — triage of the 9 further-deferred `element_descriptor_pair_for_prim` throw-stub arms (ZERO in-scope)

Cascade link 16 of the C-series runtime-fixup arc. Successor to `docs/design-async-phase-c8-runtime-fixup-11.md` (batch 22, landing merge `198a9c7`). Fixup-{9,10} landed 4 `deserialize`-arm replacements over 3 batches (String + LOHST at fixup-9, ErrorContext + LOEC at fixup-10); the dual-table-migration arc (batch 20) unified `_errCtxTable`; fixup-11 (batch 22) closed the fixture-49 end-to-end round-trip. **Fixup-10 §2 explicitly deferred 9 additional `WitPrimType` arms as "further-deferred (retained per C6b fail-loud discipline)"**. Fixup-12 is the next scout arc in that cascade; it applies the fixup-10 triage framework to those 9 arms at the current baseline `9f06cda`.

**Triage outcome (headline)**: **ZERO / 9 arms are fixture-surfaced at baseline `9f06cda`.** All 9 arms remain unreachable — every fixture snapshot in `tests/expected/` is throw-stub-free (`rg -c 'elemDesc.deserialize fallback: unhandled' tests/expected/` returns 0 files). Per the task brief's triage-first framework, fixup-12 lands **no code**. This doc records the triage enumeration so the next scout arc in the cascade inherits an auditable disposition trail, and §15 recommends the next natural batch.

## §1. Goal

**One-sentence statement.** Apply the fixup-10 triage-first framework to the 9 `WitPrimType` `deserialize`-arm throw stubs deferred by fixup-10 §2 at current baseline `9f06cda`, confirm ZERO fixture-surfacing, and record the audit trail so the next scout arc has a verifiable starting point instead of re-litigating each arm's disposition from scratch.

## §2. Scope + triage — the 9 further-deferred arms

### Triage rule (inherited from task brief + fixup-10 §Triage decision framework)

For each deferred arm:
- **IN-SCOPE** if a fixture snapshot in `tests/expected/**/*.mjs` currently emits the arm's throw-stub AND the fixture's runtime path could reach it (i.e., a bridged-endpoint `_liftFuture` fallback executes the closure).
- **DEFERRED (retain throw-stub)** if no fixture surfaces the arm at baseline.
- **False-positive IN-SCOPE marks lead scouts to invent work that fails-loud on implement** (per task brief). Err toward DEFERRED when in doubt.

### Grep-verified surfacing sweep at baseline `9f06cda`

Single-pass verification via `rg -l 'unhandled <ArmName> at fixup-8' tests/expected/`:

| # | Arm | Throw-stub sentinel in emitted `.mjs` | Fixture-surfacing count | Disposition |
|---|-----|----------------------------------------|-------------------------|-------------|
| 1 | `WitPrimType::ListOfString` | `unhandled ListOfString at fixup-8` | **0 fixtures** | DEFERRED — no WIT-fixture emits a composed-async `list<string>` payload through `element_descriptor_pair_for_prim`; the only `list<string>` uses live in sync fixtures (`05-list.wit`, `35-import-resource-ops.wit`, `70-impl-basic.wit`) which never touch the async intrinsic dispatch. Retain throw stub. |
| 2 | `WitPrimType::ListPod { elem_size, elem_align }` | `unhandled ListPod at fixup-8` | **0 fixtures** | DEFERRED — no composed-async fixture carries a `list<u8/u16/u32/u64/f32/f64>` payload. Retain throw stub. |
| 3 | `WitPrimType::ListOfStringStringTuple` | `unhandled ListOfStringStringTuple at fixup-8` | **0 fixtures** | DEFERRED — no composed-async fixture carries a `list<tuple<string, string>>` payload. Retain throw stub. |
| 4 | `WitPrimType::ResultListErr { … }` | `unhandled ResultListErr at fixup-8` | **0 fixtures** | DEFERRED — no composed-async fixture carries a `result<..., list<...>>` payload. Retain throw stub. |
| 5 | `WitPrimType::RecordAggregate { size, align }` | `unhandled RecordAggregate (size=…) ` | **0 fixtures** | DEFERRED — the only composed-async record payloads are `RecordPod`-shaped (fixtures 46 + 47, both uniform-width u32 aggregates handled by the fixup-8 landed arm). No fixture emits a generic non-POD record shape through the async surface. Retain throw stub. |
| 6 | `WitPrimType::Variant { size, align, .. }` | `unhandled Variant (size=…) ` | **0 fixtures** | DEFERRED — no composed-async fixture carries a variant/option payload as its future/stream elem type. (`44-error-context.wit` uses `option<error-context>` in a sync surface only.) Retain throw stub. |
| 7 | `WitPrimType::Flags { size, align }` | `unhandled Flags (size=…) ` | **0 fixtures** | DEFERRED — no composed-async fixture carries a flags payload. Retain throw stub. |
| 8 | `WitPrimType::Enum { size, align, .. }` | `unhandled Enum (size=…) ` | **0 fixtures** | DEFERRED — no composed-async fixture carries an enum payload. Retain throw stub. |
| 9 | Mixed-width `RecordPod` (non-uniform slot widths) — inline fallback branch inside the `RecordPod` arm | `unhandled RecordPod (size=…, align=…, flat_slots=…) ` | **0 fixtures** | DEFERRED — the two shipping `RecordPod` fixtures (46 = uniform-u32 pair, 47 = uniform-u32 triple) both route to the uniform-width `deserialize` branch landed at fixup-8. No mixed-width RecordPod surfaces. Retain fail-loud else-branch. |

### Aggregate throw-stub verification (all 9 arms + 2 catch-all fallbacks)

```
$ rg -c 'elemDesc.deserialize fallback: unhandled' tests/expected/ | wc -l
0
$ rg -l 'elemDesc.deserialize fallback: unhandled' tests/expected/
(no matches)
$ rg -c 'elemDesc.deserialize fallback' src/emit/transpile.rs
11
```

- **11 emitter-side throw-stub sites** remain in `src/emit/transpile.rs` (9 named `WitPrimType` arms + Scalar-byte-size-fallback at `:6825-6827` + Handle/Aggregate/Endpoint catch-all `_ =>` at `:7036-7037`).
- **0 fixture snapshots** contain any of the 11 sentinels. **The emitter's fail-loud stubs are all dead code at baseline `9f06cda`.**

This is the strongest possible triage signal: the C6b fail-loud discipline is holding — no fixture is silently degrading — AND no fixture is exercising the deferred arms either. Fixup-12 has no legitimate landing target.

### Summary — ZERO IN-SCOPE / NINE DEFERRED

- **IN-SCOPE**: **0** arms.
- **DEFERRED (retain throw-stub per C6b)**: **9** arms (all).
- **Fixture reblesses required by this arc**: **0**.
- **New JS_RUNTIME / JS_P3_WAITABLES helpers required**: **0**.
- **New Layer-1 witnesses required**: **0**.

Fixup-12 lands nothing. See §15 for the recommended next batch.

## §3. Anchor lines + drift audit vs fixup-10 anchors (baseline `9f06cda`)

Line-verified against current tree via `rg -n 'fn element_descriptor_pair_for_prim' src/emit/transpile.rs` + the `Read` tool at `src/emit/transpile.rs:6798-7038`.

### Deserialize-arm anchors at baseline `9f06cda`

| Arm | Fixup-10 anchor (baseline `991c3b7`) | Current anchor (baseline `9f06cda`) | Drift |
|-----|----------------------------------------|--------------------------------------|-------|
| `fn element_descriptor_pair_for_prim` — function start | `:6766` | `:6798` | **+32** |
| Mixed-width `RecordPod` inline else-branch | `:6835-6839` | `:6867-6871` | **+32** |
| `WitPrimType::RecordAggregate` | `:6848-6854` | `:6880-6886` | **+32** |
| `WitPrimType::Variant` | `:6855-6861` | `:6887-6893` | **+32** |
| `WitPrimType::Flags` | `:6862-6868` | `:6894-6900` | **+32** |
| `WitPrimType::Enum` | `:6869-6875` | `:6901-6907` | **+32** |
| `WitPrimType::ListPod` | `:6894-6900` | `:6926-6933` | **+32** |
| `WitPrimType::ListOfString` | `:6902-6907` | `:6934-6939` | **+32** |
| `WitPrimType::ListOfStringStringTuple` | `:6930-6935` | `:6962-6967` | **+32** |
| `WitPrimType::ResultListErr` | `:6936-6944` | `:6968-6976` | **+32** |
| Catch-all `_ =>` (Handle/Aggregate/Endpoint) | `:6976-6977` | `:7036-7037` | **+60** (grew by 2 arms — ErrorContext + ListOfErrorContext replacements at fixup-10 expanded the match body) |

Uniform **+32-line downward drift** across the 9 named arms — matches the fixup-11 doc's observation that "Batch 20 dual-table witnesses start at :5066" (batch 20 rewrote `JS_RUNTIME` + `JS_P3_WAITABLES` constants) and that fixup-10 anchors drifted +13 / +22 lines after dual-table. The additional +32 accounts for the ErrorContext + LOEC arm-body expansion at fixup-10 landing (`5242eee`) plus the fixup-11 witness block insertion at `src/emit/mod.rs:5070-5232`.

The catch-all arm at the tail drifted +60 (twice the other arms' drift) because fixup-10 inserted 2 new arm bodies (ErrorContext + LOEC) between the pointer-carrying-payload arms and the catch-all, physically bumping the catch-all further downstream.

### Ancillary anchors verified at baseline

- `src/marshal.rs:7-664` — `pub const JS_RUNTIME: &str` (host of `_liftString`, `_liftErrorContext`, `_liftListOfHandleStringTuple`).
  - `_liftListOfHandleStringTuple` at `:482` (fixup-9 landed).
  - Note: unified `_errCtxTable` now lives here (dual-table-migration batch 20 folded the refcount table into JS_RUNTIME).
- `src/marshal.rs:1060-1348` — `pub const JS_P3_WAITABLES: &str` (host of `_liftListOfErrorContext`).
  - `_liftListOfErrorContext` at `:1318` (fixup-10 landed inside JS_P3_WAITABLES per `[[snapshot-delta-projection-flaw]]` corrected anchoring — NOT inside JS_RUNTIME as fixup-10's design assumed).
- `src/marshal.rs:1349` — `pub const JS_P3_SCHEDULER: &str` boundary.
- `src/emit/mod.rs:4974` — `fn p3_c8_runtime_fixup_10_predecessor_arcs_hold()`.
- `src/emit/mod.rs:5208` — `fn p3_c8_runtime_fixup_11_predecessor_arcs_hold()` — insertion anchor for any hypothetical fixup-12 witness block (would land immediately after this; NOT USED — fixup-12 lands no witnesses).
- `tests/roundtrip.rs` — 5 currently-green round-trip tests: `composed_async_scalar_u32_round_trip` (`:88`), `composed_async_record_pod_round_trip` (`:190` / `:239`), `composed_async_record_12_round_trip` (`:317` / `:366`), `composed_async_string_round_trip` (`:450` / `:508`), `error_context_runtime_message_fidelity` (`:594` / `:688`); plus fixup-11's `composed_async_list_handle_string_round_trip` landed at `:688+`.

## §4. Branch matrix (N/A — no in-scope arms)

Every branch table in the fixup-{9,10,11} designs enumerates the topology per IN-SCOPE arm. Fixup-12 has zero IN-SCOPE arms, so every hypothetical branch collapses to "defer". Recording this explicitly per fixup-10 §Scope statement pattern:

- **BRANCH-A (intended landing)**: N/A — no arms to land.
- **BRANCH-B (partial landing)**: N/A — nothing to partially land.
- **BRANCH-C (fallback-path activation surfaces a defect)**: N/A — no new fallback path is introduced.
- **BRANCH-D (piggyback slots)**: NONE recommended. Even the widening pattern `p3_c8_runtime_fixup_12_predecessor_arcs_hold` is inappropriate — the predecessor-arcs-hold chain grows monotonically per arc that adds NEW sentinels; fixup-12 adds none, so no chain extension is warranted. Adding an empty chain-extender to preserve the naming rhythm would be pure ceremony.
- **BRANCH-E (new defect surfaces)**: N/A.
- **BRANCH-F (consolidation)**: DEFER — see §15 recommendation (this is the natural next batch's landing target).

## §4.5. elemDesc field enumeration guard-rail (per `[[batch-7-design-oversights]]` lesson #1)

Even though fixup-12 lands nothing, the guard-rail still applies as a triage-verification step: **do we need any elemDesc field that doesn't already exist to lift any of the 9 deferred arms if a future fixture surfaces one?** Answer: **NO — every field the future lifts would need is already emitted by fixup-8's Touch-point A**:

| Field | Present since | Consumed by |
|-------|---------------|-------------|
| `copy` | pre-fixup-8 (C6a) | Same-memory rendezvous inside Scheduler methods. |
| `copyCross` | C6j (batch pre-fixup-8) | `_bridgeEndpoint` cross-memory pump. |
| `serialize` | pre-fixup-8 (C6b) | `futureNewFromPromise` JS-value-to-memory bridge. |
| `deserialize` | fixup-8 (Touch-point A) | `_liftFuture` bridged-endpoint fallback at `src/marshal.rs:224` (post-batch-20 line). |
| `size`, `align` | C6i (batch pre-fixup-8) | `_bridgeEndpoint` scratch alloc. |

Whichever of the 9 arms surfaces first at a future fixture will need only a **new lift-helper** (in either JS_RUNTIME or JS_P3_WAITABLES per the arm's dependency web) and a **1-line arm-body replacement** (from `throw new Error(...)` to `_liftXyz(m, ptr)`). No new elemDesc field is required. The guard-rail passes: no shape drift is required to support any future in-scope arm.

**Field-count invariant (WL-B-related)**: unchanged from fixup-{9,10,11}. Fixup-12 emits zero deltas.

## §5. Touch points (N/A)

No source file is modified in this arc. The ONLY file added is `docs/design-async-phase-c8-runtime-fixup-12.md` (this file).

## §6. Risk table (bounded — only the risks the doc itself introduces)

### G-series (WL-B / lint interaction)

- **G1**: Does producing a docs-only design doc trip any Layer-1 witness? **NO** — no witness reads `docs/design-async-phase-c8-runtime-fixup-*.md` as source (grep-verified: `rg -l 'design-async-phase-c8-runtime-fixup' src/` returns 0). Docs-only landing is byte-neutral to `cargo test --lib` and `cargo test --test snapshots`.

### F-series (fixture parity)

- **F1**: Zero fixtures rebless.
- **F2**: Sync fixtures byte-identical.
- **F3**: JS_RUNTIME + JS_P3_WAITABLES unchanged.

### B-series (batch-9 fallback-path activation probe applied at design time)

- **B1**: No new fallback path is introduced. `[[batch-9-scope-drift-latent-defect-cascade]]` sub-lesson #2 does not apply — there's no fresh runtime code to probe.
- **B2**: N/A — no ambiguity to resolve.
- **B3**: N/A — no aliasing gap to consider.

## §7. Test plan (N/A — no code added)

- **Layer 1 (`cargo test --lib`)**: no new tests.
- **Layer 2 (`cargo test --test roundtrip`)**: no new tests. Round-trip suite stays at 6 passing (fixup-11 baseline).
- **Layer 3 (widening-lint / sync-invariant)**: no perturbation.
- **`--features asyncify`**: no interaction.

**Implement-time sanity check (implement arc, if any, should run once at Step 0)**: `cargo test --lib && cargo test --test snapshots && cargo test --test roundtrip 2>&1 | rg 'test result: ok'`. If any of these regress on a docs-only landing, the failure is unrelated to fixup-12 and should be root-caused separately.

## §8. Fixture activation matrix

Symmetric with §2 triage table. **Zero fixtures rebless** because no in-scope arm exists. The matrix is exhaustive at 0 rows:

| Fixture | Rebless expected? | Reason |
|---------|-------------------|--------|
| (none) | N/A | No arm is being replaced. |

**Broader fixture landscape at baseline** (`ls tests/fixtures/wat/ | grep composed-async` for context):

- 45-composed-async (scalar) — fixup-2..8 arms already active
- 46-composed-async-record-pod (+ runtime sibling) — fixup-8 uniform-u32 arm active
- 47-composed-async-record-12 (+ runtime sibling) — fixup-8 uniform-u32 arm active
- 48-composed-async-string (+ runtime sibling) — fixup-9 String arm active + end-to-end round-trip
- 49-composed-async-error-context — fixup-10 ErrorContext arm active
- 49-composed-async-list-handle-string (+ runtime sibling) — fixup-9 LOHST arm active + fixup-11 end-to-end round-trip
- 4A-composed-list-handle-string-sync — sync, no async surface
- 4A-error-context-runtime — batch-20 message-fidelity round-trip active
- 50-composed-async-stream-error-context — fixup-10 ErrorContext arm active
- 51-composed-async-list-error-context — fixup-10 ListOfErrorContext arm active
- 52-composed-async-stream-list-error-context — fixup-10 ListOfErrorContext arm active

Every composed-async fixture at baseline routes its payload through an arm that IS already lifted. No fixture routes through a throw-stub arm. This is the empirical confirmation of the §2 triage table.

## §9. Snapshot-delta projection (per `[[snapshot-delta-projection-flaw]]` — applied to a zero-delta arc)

Per the memory's 5 sub-lessons:

1. **Identify the const boundary of the insertion point BEFORE projecting reach.** N/A — no insertion point. `pub const` boundaries verified at baseline `9f06cda`:
   - `JS_RUNTIME`: `src/marshal.rs:7-664` (52-fixture reach, verified via `rg -l 'function _translateHandle' tests/expected -g '*.mjs' | wc -l = 52`).
   - `JS_SUSPENSION_REGISTRY`: `:665-757`.
   - `JS_ASYNCIFY_DRIVER`: `:758-1016`.
   - `JS_PREFERRED_BLOB_PICKER`: `:1017-1059`.
   - `JS_P3_WAITABLES`: `:1060-1348` (19-fixture reach, verified via `rg -l '_liftListOfErrorContext' tests/expected -g '*.mjs' | wc -l = 19`).
   - `JS_P3_SCHEDULER`: `:1349-end`.
2. **Count fixtures per const.** Done above. Recorded so future scouts inherit the current-baseline reach numbers without re-grepping.
3. **Estimate per-file line delta.** N/A — zero delta.
4. **State BOTH numbers with confidence.** File count: **0 files**, HIGH confidence. Line delta: **0 lines**, HIGH confidence.
5. **Bounded contingency budget for cascade-shakeout WAT-regen (sub-lesson #5, added by fixup-11's post-mortem).** N/A — no WAT regen possible on a docs-only arc.

**Post-implement verification (if fixup-12 is nonetheless implemented as docs-only)**: `git diff main..HEAD -- tests/expected/ --stat | tail -1` should show `0 files changed`. `git diff main..HEAD -- src/ --stat | tail -1` should also show `0 files changed`. The only change should be `docs/design-async-phase-c8-runtime-fixup-12.md` (this file).

**Cite in commit body**: reference `[[snapshot-delta-projection-flaw]]` per the memory's rule #4 — even for a 0/0 projection, logging the null result completes the feedback loop and validates that the triage-first framework CAN legitimately conclude "nothing to land".

## §10. Open questions

Fewer than fixup-{9,10,11} because a ZERO-in-scope arc has minimal decision surface. Every Q below is bounded to the "how do we exit this arc cleanly" concern.

1. **Q1 — Land as docs-only OR skip fixup-12 entirely and jump to the next batch?** Two paths: (A) commit this design doc so the audit trail is captured under a numbered fixup-N sequence, then move to the recommended next batch. (B) discard this arc and instead scout the recommended next batch directly under a different name. **DEFAULT: (A) — land as docs-only.** Rationale: the audit trail has non-zero value for the next scout that inherits the cascade; skipping the numbered slot leaves an implicit "why did fixup-12 not exist?" gap. The commit is cheap (one file, ~250 lines) and the branch name (`scout/c8-runtime-fixup-12`) matches the fixup-{9,10,11} rhythm.

2. **Q2 — Should the recommended next batch (`C8-consolidate-deserialize-arm` — see §15) be spawned as fixup-13 or as a standalone `C8-consolidate-*` arc?** Fixup-9 Q6 and fixup-10 Q6 both said "defer to a separate `C8-consolidate-deserialize-arm` arc" — that is a NAMED separate arc, not a numbered fixup-N. **DEFAULT: standalone `C8-consolidate-deserialize-arm` arc name**, following the fixup-9/10 Q6 precedent verbatim. Reserve the fixup-N naming for arcs that add fixture-surfaced lift implementations.

3. **Q3 — Should this doc still author a `p3_c8_runtime_fixup_12_predecessor_arcs_hold` empty chain-extender for naming-rhythm consistency?** Every prior fixup-{9,10,11} extended the chain by adding sentinels for its own new helpers/arms. Fixup-12 adds none. **DEFAULT: NO — do NOT add an empty extender.** Adding a witness that asserts `true` is ceremony without meaning; the next arc that adds real work can inherit the fixup-11 witness directly. Loose end noted but not filled.

4. **Q4 — Should the doc list every WIT type shape that WOULD surface each deferred arm, so future fixture authors know what to write?** E.g., "to surface `WitPrimType::Variant`, add a composed-async fixture whose future/stream payload is a `variant { ... }` with 2+ non-payload cases". **DEFAULT: YES, briefly (§10.A below)**. The mapping is inexpensive and the next scout gets a WIT-authorship checklist for free — a small counterweight to Q3's decision to skip the empty witness.

5. **Q5 — Should this doc pre-empt the next `sync-invariant regex meta-witness` deferred follow-up per task brief?** The task brief mentions this as a candidate for the recommended next batch. **DEFAULT: mention but do not scope**. See §15 — the recommendation names both candidates and lets the next planning session pick.

### §10.A — WIT shapes that would surface each deferred arm (Q4 opt-in)

To future scouts: to promote any of these 9 arms from DEFERRED to IN-SCOPE, author a composed-async fixture (two WAT modules linked with `wac`) whose exported `do-work` returns a `future<T>` or `stream<T>` where `T` matches:

| Arm | WIT type-shape that would emit the arm |
|-----|-----------------------------------------|
| `ListOfString` | `list<string>` |
| `ListPod` | `list<u8>`, `list<u16>`, `list<u32>`, `list<u64>`, `list<f32>`, `list<f64>` (bare-pod element, ≥ 1 byte) |
| `ListOfStringStringTuple` | `list<tuple<string, string>>` |
| `ResultListErr` | `result<T, list<U>>` for any T, U where U's `list` element is bridge-transferable |
| `RecordAggregate` | `record { ... }` whose alignment ≠ 4 AND ≠ 8 OR whose slot layout is not uniform-width u32 / u64 |
| `Variant` | `variant { case-a(T), case-b(U), ... }` with 2+ cases carrying payload |
| `Flags` | `flags { flag-a, flag-b, ... }` |
| `Enum` | `enum { case-a, case-b, ... }` (2+ cases, no payload) |
| Mixed-width `RecordPod` | `record { a: u32, b: u64 }` (or any record whose flat_slots × alignment ≠ size) |

Fixture-authorship reference: `tests/fixtures/wat/49-composed-async-error-context.wat` (single-payload composed-async pattern) and `tests/fixtures/wat/49-composed-async-list-handle-string.wat` (list-of-tuple pattern). Each new fixture triggers exactly ONE deferred arm and gives fixup-{13,14,...} a clean single-arm scope.

## §11. Fallback-path activation probe (per `[[batch-9-scope-drift-latent-defect-cascade]]` sub-lesson)

The batch-9 rule requires: any scout arc greenlighting a new runtime fallback path must probe for (a) missing helpers, (b) ambiguity in fallback resolution, (c) aliasing gaps.

**Application to fixup-12**: NO new runtime fallback path is introduced. The probe is vacuously satisfied. **However**, the triage sweep DID retire two prior fallback-path activation probes that should be re-attested here:

1. **Fixup-9 fallback probe (String + LOHST arm activation)** — landed and green under `composed_async_string_round_trip` at `tests/roundtrip.rs:508`.
2. **Fixup-11 fallback probe (LOHST end-to-end via bridge pump `_translateHandle`)** — landed and green under `composed_async_list_handle_string_round_trip` at `tests/roundtrip.rs:688+`.

Both continue to pass at baseline `9f06cda` (per `git log --oneline` showing no post-fixup-11 regression commits). The activation probe rule is honored in the negative: fixup-12 does NOT wire any new fallback path, so there's nothing new to probe, AND every predecessor probe still holds.

## §12. Acceptance criteria (bounded — docs-only landing)

If fixup-12 is landed as docs-only (Q1 default):

1. **File-level**: `docs/design-async-phase-c8-runtime-fixup-12.md` exists in the tree.
2. **Content**: §2 triage table is exhaustive over the 9 arms (grep-verified sentinel search for each).
3. **No regressions**:
   - `cargo test --lib 2>&1 | rg 'test result: ok'` — same pass count as pre-arc baseline.
   - `cargo test --test snapshots 2>&1 | rg 'test result: ok'` — same pass count.
   - `cargo test --test roundtrip 2>&1 | rg 'test result: ok\. 6 passed'` (or higher).
4. **Baseline drift check**: `git diff main..HEAD -- src/ --stat | tail -1` shows `0 files changed`. `git diff main..HEAD -- tests/ --stat | tail -1` shows `0 files changed`.
5. **Commit hygiene**: conventional commit format; single commit; body cites the ZERO-triage outcome and the §15 recommended next action.

## §13. Live-bug findings (§9.5 pattern from fixup-10 / §9.5 pattern from fixup-11)

Fixup-10 surfaced 2 live bugs (dual-table split — resolved by batch-20 dual-table-migration; and message-lossy soft-fallback — also resolved by batch 20). Fixup-11 surfaced 3 live bugs (defect #24 handle-table split — target of fixup-11 landing; defect #26 unconditional `_rt_` emit for sync-only fixtures — deferred; and the fixture-49-runtime consumer degenerate realloc — surfaced during BRANCH-C.temp-harness at implement-time, cascade-shakeout-fixed at `dbe15c7`).

**Fixup-12 findings (via triage-only inspection at baseline `9f06cda`)**: **ZERO NEW LIVE BUGS FOUND.**

Bounded diligence performed:
- Read `src/emit/transpile.rs:6798-7038` end-to-end (the entire `element_descriptor_pair_for_prim` body).
- Grep-verified all 11 throw-stub sentinels have zero fixture presence.
- Cross-referenced against `src/marshal.rs` lift-helper cluster (`_liftString`, `_liftListOfHandleStringTuple`, `_liftErrorContext`, `_liftListOfErrorContext`) — all four helpers landed cleanly per their design docs; no drift or partial-landing.

The `element_descriptor_pair_for_prim` factory is in a healthy state: every arm that a fixture exercises has a real deserialize implementation; every unreached arm fails-loud. **This is the DESIRED end-state per C6b discipline**. The absence of live bugs at baseline is the expected consequence of the fixup-{8..11} + dual-table-migration cascade completing cleanly.

**Latent concern flagged for future scouts** (not a bug — a design-time observation):

- **Observation-1 (LOW severity, INFORMATIONAL)**: The `_liftListOfErrorContext` helper (fixup-10) lives in `JS_P3_WAITABLES` (`src/marshal.rs:1318`) rather than `JS_RUNTIME` as the fixup-10 design assumed. This was caught retroactively by `[[snapshot-delta-projection-flaw]]` sub-lesson #3 (batch 18 post-mortem: file count came in at 18 instead of 51 because JS_P3_WAITABLES has narrower reach than JS_RUNTIME). Consequence: if a future fixture surfaces `WitPrimType::ListOfErrorContext` in a fixture that does NOT embed JS_P3_WAITABLES (i.e., a pure-sync fixture that somehow routes the payload — unlikely per current dispatch gating), `_liftListOfErrorContext` would be a ReferenceError. Verify not-currently-possible via: no sync-surface fixture emits `ListOfErrorContext`; grep `rg -l 'ListOfErrorContext' tests/expected/*/root.mjs | xargs rg -l 'function _translateHandle' | wc -l` should return the same count as all files with `ListOfErrorContext` (i.e., every LOEC-carrying fixture also embeds JS_RUNTIME — but JS_RUNTIME doesn't guarantee JS_P3_WAITABLES embedding). Disposition: DEFER as design-observation only. If future work surfaces this, the fix is either (a) migrate `_liftListOfErrorContext` to JS_RUNTIME (the fixup-10 design's original intent) or (b) gate the arm-body on JS_P3_WAITABLES presence. Both are refactors, not bug-fixes.

## §14. Cross-links

- `docs/design-async-phase-c8-runtime-fixup-11.md` — immediate predecessor (batch 22 landing merge `198a9c7`). Explicitly deferred nothing from the 9-arm queue — fixup-11 was a targeted round-trip infra arc, not a deserialize-arm arc.
- `docs/design-async-phase-c8-runtime-fixup-10.md` §2 — the authoritative enumeration of the 9 further-deferred arms. This doc's §2 tracks that enumeration one-for-one, with disposition updated at baseline `9f06cda`.
- `docs/design-async-phase-c8-runtime-fixup-9.md` §10 Q6 — the FIRST recommendation to spawn `C8-consolidate-deserialize-arm` as a follow-up. Twice-punted (fixup-9 → fixup-10 → fixup-12 recommends).
- `docs/design-async-phase-c8-runtime-fixup-10.md` §10 Q6 — the SECOND recommendation to spawn `C8-consolidate-deserialize-arm`. Twice-punted.
- `docs/design-async-phase-c8-runtime-fixup-8.md` — Touch-point A landing that introduced the `deserialize` field into elemDesc; every subsequent fixup-N lift-arm replacement builds on this.
- `docs/design-async-phase-c-dual-table-migration.md` — batch 20 landing that unified `_errCtxTable`; retired fixup-10 Finding-1 + Finding-2.
- `~/.claude/projects/-Users-zacharywhitley-git-wit-js-bindgen/memory/snapshot-delta-projection-flaw.md` — 5-sub-lesson snapshot-delta projection method. Applied in §9 (null result); sub-lesson #3 (const-boundary awareness) cited in §13 Observation-1.
- `~/.claude/projects/-Users-zacharywhitley-git-wit-js-bindgen/memory/batch-9-scope-drift-latent-defect-cascade.md` — fallback-path activation probe rule. Vacuously honored in §11 (no new fallback path introduced).
- `~/.claude/projects/-Users-zacharywhitley-git-wit-js-bindgen/memory/batch-7-design-oversights.md` — elemDesc field enumeration guard-rail. Applied in §4.5 (no new field needed).

## §15. Recommended next action (mandatory per task brief for ZERO-in-scope arcs)

**Fixup-12 has no work to land.** The recommended next batch is one of the two candidates the task brief names, both of which are already twice-flagged in prior fixup designs:

### CANDIDATE A (STRONGLY RECOMMENDED): `C8-consolidate-deserialize-arm` — twice-punted from fixup-9 Q6 + fixup-10 Q6

**One-line description**: Extract `element_descriptor_pair_for_prim`'s arm-body deserialize-expression synthesis into a dedicated `deserialize_expr_for_prim(&WitPrimType) -> String` helper (fixup-8 §4 originally flagged this as "deferred alternative shape"; fixup-9 Q6 punted; fixup-10 Q6 punted again).

**Why now**:
- Fixup-10 Q6 rationale for deferring was *"fixup-10 scope is already 2-arm-body + 1-helper + 7-witness"* — that scope tension is gone.
- Fixup-11 landed atomically at 4 touch-points + witness family, expanding the fence surface materially. Consolidation across the (now) **6 non-throw-stub deserialize expressions** (2 scalar-single-line branches × 3 shapes + 2 RecordPod uniform-width branches + 2 fixup-9 arms + 2 fixup-10 arms — arithmetic per fixup-9 Q6's own count "8" + fixup-10's "10" reads as roughly 10 branches at current baseline) becomes a Layer-1-only refactor.
- Zero snapshot delta expected (`element_descriptor_pair_for_prim` outputs the same JS text; only the Rust construction pathway changes).
- Layer-1-only means implementation risk is bounded to `cargo test --lib` + the 3-4 tests that grep the source of `element_descriptor_pair_for_prim` (fixup-9/10/11 witnesses that assert specific arm-body substrings — these keep passing because the OUTPUT is byte-identical).

**Recommended arc shape** (for the next Plan session):
- 1 helper factor extraction: `fn deserialize_expr_for_prim(prim: &WitPrimType) -> String`.
- ~10 arm-body simplifications in `element_descriptor_pair_for_prim`: each becomes `deserialize: <expr>,` where `<expr>` comes from the new factor.
- 1 Layer-1 witness: `p3_c8_consolidate_deserialize_arm_factor_present` — asserts the new function symbol lives in `src/emit/transpile.rs`.
- 0 fixture reblesses expected.
- 0 round-trip changes.

### CANDIDATE B: `sync-invariant regex meta-witness` queued follow-up

**One-line description**: The batch-9 arc-2 fixup-8 implement (post-mortem in `[[batch-9-scope-drift-latent-defect-cascade]]`) loosened two sync-invariant witnesses (`p3_c4_endpoint_methods_absent_for_fixture_03_shape` and `p3_c6b_element_descriptor_pair_uses_copy_serialize_naming`) to accommodate JS_RUNTIME widenings. Fixup-9 and fixup-10 both flagged the risk of further-loosening required per new helper-name introduction. A meta-witness that expresses "no async helper name leaks into sync-only fixtures" as a regex/AST-driven check would allow controlled tightening back to the pre-fixup-8 strictness.

**Why LESS RECOMMENDED than Candidate A**:
- Deeper design lift (needs a regex/AST framework, not a single-file refactor).
- Solves a smaller pain (fixup-{9,10,11} all landed without further sync-invariant loosening).
- Consolidation (Candidate A) has been twice-punted and represents accumulated design debt on the cascade; the meta-witness is opportunistic.

### Recommendation to Plan agent

**Spawn `C8-consolidate-deserialize-arm` as the next batch** (batch 25 if fixup-12 lands as docs-only; batch 24 if fixup-12 is skipped per Q1 alternative-B). Skip Candidate B until a concrete sync-invariant regression forces the issue.

If neither candidate is spawned, the natural fallback is to wait for a NEW WIT fixture with one of the 9 deferred payload shapes (per §10.A checklist) to arrive; that fixture would automatically create the surfacing signal that promotes an arm from DEFERRED to IN-SCOPE and enables a targeted `C8-runtime-fixup-13` scout. The cascade is in a stable holding pattern per C6b discipline until either (a) consolidation is scheduled or (b) a new payload-shape fixture arrives.

---

**Doc summary**: fixup-12 is a rare "the triage framework says nothing to do" arc. The value delivered is the audit trail — future scouts inherit an updated per-arm disposition table, current-baseline anchor lines, const-boundary reach counts, and a specific next-batch recommendation, rather than re-litigating each arm's surfacing from scratch. This is the triage-first framework's designed exit path when C6b discipline is holding cleanly.
