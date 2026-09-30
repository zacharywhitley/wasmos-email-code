# F1 fix plan — pass-4 cross-consumer WASI resource-identity mismatch

**Status (2026-09-29): CLOSED.** Slices 2–5 landed (`88649c1e2..e1ebaac56`); Slice 1 falsified with reason recorded; Slice 6 = docs closure + workload-alignment fix. F1's original failure signature — `resource types are not the same` on `wasi:cli/stdin.input-stream` — is no longer produced on the live s3-wasm + aws-sigv4-wasm workload. Two forces closed it:

1. **Wasmos-compose infrastructure** (Slices 2–5) — cross-consumer detection, `AdapterInsertion.consumers`, bundled `cli-stdio-0-2-6` + `cli-terminal-0-2-6` adapter blobs, Path B version-independence.
2. **Workload alignment** — aws-sigv4-wasm's declared WASI version bumped from 0.2.8 to 0.2.3 (matching s3-wasm's declaration), so wit-bindgen-rt's shim produces coherent 0.2.6 output across both consumers. F2's version-skew condition no longer applies to this workload. F2 remains open as its own ledger entry for anyone who hits the same shape without the ability to realign declarations.

**Successor findings landed.** Post-close follow-on 2026-09-29 added F2 and F3:

- **F2 (detection landed 2026-09-29, `437a00623`)**: version-family unification in `detect_cross_consumer_conflicts` — two consumers importing the same package + interface at different patch versions surface as `version_skew=true` cross-consumer tuples. Wire-in still doesn't act on skew tuples (needs cross-version adapter synthesis), but detection now traces them clearly.
- **F3 (CLOSED 2026-09-29, `7dba53110`)**: cross-consumer wire-in's wrapper-emission bug fixed via pre-emitting each adapter's outer-import declarations onto the wrapper before consumer reencoding. Fix cost: ~48 lines in `native.rs::emit_outer_import_wrapper_component`. Cross-consumer wire-in flipped default-on; `WASMOS_COMPOSE_DISABLE_CROSS_CONSUMER_SYNTH=1` opt-out. F1 workload composes with cross-consumer wire-in engaged: 281024-byte composed component (vs 246817 without).

**Reproducer test** `crates/wasmos-compose/tests/s3_wasm_f1_repro.rs` now asserts F1's *absence* (rather than presence) on the live workload — a regression guard. Verified passing with `WASMOS_S3_WASM_F1=1`.

**Companion documents:**
- [wasmos-compose-friction-ledger.md](wasmos-compose-friction-ledger.md) §F1 (partial fix) + §F2 (real blocker).
- [s3-wasm-consolidation-followup.md](s3-wasm-consolidation-followup.md) §2.6 — where F1 surfaced.

**Reproducer:**
- Test: `crates/wasmos-compose/tests/s3_wasm_f1_repro.rs`, opt-in via `WASMOS_S3_WASM_F1=1`.
- Prerequisite: build `s3-wasm/` + `aws-sigv4-wasm/` for `wasm32-wasip2` first.
- Scaffold: `crates/wasmos-s3-host/` (releases with diagnostic on F1 hit).

**Non-goals for this arc:**
- MinIO end-to-end for s3-wasm-host (still §2.6 workload-triggered, separate).
- Fixing wac-fork's own outer-wrapper emitter (out of tree).
- Retrofitting `wit-bindgen-rt`'s @0.2.6 adapter shim to declare the caller's WASI version. Upstream concern.

---

## 1. Root cause reprise

Two consumers (s3-wasm, aws-sigv4-wasm) each independently pull the wit-bindgen-rt 0.44 adapter shim, so both `.wasm` blobs' component-level imports carry `wasi:cli/*@0.2.6` regardless of what their `world.wit` declared. Neither consumer's world alone triggers Slice-11's `use X.T` cross-import detector (both return **0 conflicts** — verified during F1 investigation by inline debug in `synthesize_adapters`, since removed).

The failure is emergent from pass-4's outer-wrapper emit path (`emit_outer_import_wrapper_component`, `native.rs:2274-3400`ish). When both source imports declare `wasi:cli/stdin@0.2.6` with a nested resource reference to `wasi:io/streams.input-stream`, the reencoder's `known_canonicals` deduplication table (populated by `reencode_top_level_types_and_imports_with_options`, `native.rs:1345`) catches the outer duplicate but does **not** propagate the canonical resource identity down through the imported instance-type body.

Result: source A's contribution emits the outer import with resource `input-stream` at `contextually_unique_id: 6`; source B's subcomponent-instantiation arg still references the wasi:cli/stdin instance-type that was reencoded before dedup, whose local `input-stream` sits at `contextually_unique_id: 18`. `wasmparser::Validator` compares the two and rejects the composition.

**Failure surface** — `crates/wasmos-compose/src/native.rs:3337-3347`: the `wasmparser::Validator::new_with_features(all()).validate_all(&bytes)` guard.

---

## 2. Options considered

Three broad approaches, in increasing order of ambition:

### 2.A `wac plug` fallback path (rejected as long-term fix; possible stopgap)

Detect the F1 error shape at the compose boundary and fall back to shelling out to `wac plug`. Preserves the ADR-0030 wasmos-compose *interface* but gives up its emitter authority for this shape.

- **Pros:** unblocks s3-wasm-host + any similar workload in days.
- **Cons:** re-adds the `wac` shell dependency §2.4 explicitly moved away from; makes wasmos-compose two-behaviored (works normally / cheats through wac) with no automated way to notice when the cheat path becomes stale.
- **Verdict:** REJECTED as the arc's target. If a real workload arrives before the arc lands, revisit as a scoped-to-that-workload feature-flagged fallback.

### 2.B Bundled adapter blob at @0.2.6 + cross-consumer detection extension (partial fix)

Two coordinated changes:
1. **`crates/wasmos-compose/src/adapter_blobs.rs`** — parametrize the bundled blobs over WASI minor version. Today the roster is 0.2.3-only (`cli-stdio`, `http-streams`, `http-outgoing`, `filesystem-streams`, `cli-terminal`). Add 0.2.6 (the wit-bindgen-rt shim's version) variants. Longer-term, generate from a single `wit/adapters/*.wit` template at build time keyed on `(interface-pair, version)`.
2. **`crates/wasmos-compose/src/adapter_synth.rs::detect_conflicts`** — extend from single-consumer walk to cross-consumer walk. Signature grows an optional second argument (or a follow-on pass) that walks the plan's *set* of consumers and flags emergent tuples where two consumers each import the same resource-carrying interface `Y` whose types transitively reference the same globally-unique resource in `X`, without either individually tripping the intrinsic detector.

Then pass-4 embeds the appropriate 0.2.6 adapter blob and rewires both consumers' matching imports through the adapter's aliased exports — the same wiring Slice-11 already does for intrinsic conflicts.

- **Pros:** stays within Slice-11's mental model; incremental; reproducer flips green when both pieces land.
- **Cons:** requires new bundled blob variants for every WASI minor bump; doesn't fix the underlying reencoder canonicalization; adapter-blob synthesis for arbitrary version pairs (Path B in `adapter_synth_runtime.rs`) may need to gain 0.2.6-awareness too.
- **Verdict:** **RECOMMENDED as the target of this arc.** The reencoder rewrite (2.C) is a strictly larger commit; land 2.B first, keep 2.C as a follow-up if the fault class recurs.

### 2.C Reencoder canonicalization of nested resource references (deep fix)

Rewrite `reencode_top_level_types_and_imports_with_options` (`native.rs:1345`) so `known_canonicals` propagates canonical identity **through** the reencoded instance-type bodies, not just at the outer import boundary. When source B's wasi:cli/stdin import is dropped as a duplicate, its subcomponent instantiation arg's resource references must remap onto source A's canonical resource indices.

Touch surface:
- `analyze_source_drops` (`native.rs:~1370`) — extend the drop analysis to build a **resource remap** alongside the type / instance remaps: for each dropped import, walk its instance body and, for every resource declared inside, record `(source-resource-idx → canonical-outer-resource-idx)`.
- `OffsetTypeReencoder` (`native.rs:~1377`) — consume the resource remap during type-section rewrite of anything that references a nested resource by its outer alias.
- Subcomponent instantiation-args emit (`native.rs:~2870`+, wherever pass-4 wires plugged imports back through the aliased-provider-export path) — apply the resource remap when emitting the arg's resource-typed items.

- **Pros:** structural fix; no ongoing bundled-blob maintenance; removes the fault class rather than one instance.
- **Cons:** larger change (`native.rs` is already 10k+ lines and the reencoder is one of its more delicate zones); needs new tests for at least the `wasi:cli/stdin × wasi:io/streams` and `wasi:cli/stdout × wasi:io/streams` shapes; regression risk on every other pass-4 consumer (kanidm-wasm slice-2b, zenoh-wasm compose paths, all Slice-7 hosts).
- **Verdict:** **DEFERRED** to a follow-up arc, only if 2.B proves brittle (e.g., a workload arrives with pair-shapes not in the bundled set).

---

## 3. Recommended arc — Slice by slice (2.B)

Six slices total. Each is designed to land as a single reviewable commit and leave the tree in a green state.

### Slice 1 — Reproducer coverage widened (0.5 day) — FALSIFIED, RESHAPED

**Original goal:** protect the F1 shape with a WIT-only reproducer that doesn't depend on external `.wasm` blobs.

**Attempted 2026-09-29 and falsified.** Two shapes were tried:
1. Two bare consumers importing `test:cli/stdin@0.2.6` + `test:io/streams@0.2.6` (where `stdin.input-stream` uses `streams.input-stream`), no bindings. Compose SUCCEEDED — no F1.
2. Mirror-of-s3-wasm plan: root imports the shim-flavoured pair + `test:sigv4/signer`; provider exports the signer and independently imports the same shim pair; single binding wires signer through. Compose SUCCEEDED — no F1.

In both cases pass-4's outer-wrapper reencoder handled the shape cleanly. The real s3-wasm + aws-sigv4-wasm binaries produce F1 because they go through cargo-component + wit-bindgen-rt 0.44's adapter shim, whose emitted import alias-chain shape isn't reproduced by `wit_component::dummy_module`. Test attempted at `crates/wasmos-compose/tests/f1_cross_consumer_repro.rs`, removed after both shapes failed to reproduce.

**Revised approach:**
- Keep `crates/wasmos-compose/tests/s3_wasm_f1_repro.rs` as the sole F1 signal for now (opt-in via `WASMOS_S3_WASM_F1=1`; requires the two `.wasm` blobs to exist at wasmos/{s3-wasm,aws-sigv4-wasm}/target/wasm32-wasip2/release/).
- **Open question moved to §7.4:** what's the minimum WIT shape that reproduces F1 without cargo-component? Answering this unblocks CI-safe coverage. Candidates worth trying before Slice 4: (a) hand-craft the wit-bindgen-rt shim's shared-alias-chain output at the wasm-encoder level; (b) check in the two real `.wasm` blobs as fixtures (~237 KB). Neither is a Slice 1 blocker.
- Slice 4's success criterion becomes: BOTH the s3-wasm reproducer flips green AND the composition produces valid wasmparser bytes; the synthetic-shape reproducer stays deferred until §7.4 is answered.

**Verification:** none this slice — falsification captured here + in commit history.

**Risk:** low. Removed a test file that never worked; no code impact.

### Slice 2 — Cross-consumer detection pass (1-2 days)

**Goal:** teach adapter_synth to see the F1 shape.

**Work:**
- `crates/wasmos-compose/src/adapter_synth.rs`:
  - Add `pub(crate) fn detect_cross_consumer_conflicts(plan: &PlanV1, blob_bytes: &HashMap<String, Vec<u8>>) -> Result<Vec<CrossImportConflict>, Error>`.
  - For every pair `(consumer_i, consumer_j)` in `plan.components`, decode both worlds and enumerate their shared imports. For each shared import `Y`, walk its type-owners: if any type owner is an interface `X` that both consumers *also* independently import, produce a `CrossImportConflict` tuple.
  - Dedup by `(using_import, used_import, used_type_local_name)` — we don't need one per consumer pair, one per pair-shape is enough since the adapter blob serves all consumers.
- In `synthesize_adapters`, run the new pass alongside the existing per-consumer pass; append its results to the same `insertions` accumulator (but keyed on a fresh `adapter_id` prefix `x-consumer:` to avoid clashing with per-consumer adapters).

**Verification:**
- Unit test in `adapter_synth.rs::tests` exercising a synthetic 2-consumer plan; assert 1+ conflict returned.
- The Slice 1 repro test still passes (still failing at the wasmparser guard, since Slice 2 alone only detects).

**Risk:** medium. Detection changes could false-positive on legitimate single-consumer conflicts (Slice-11 already handles). Careful de-dup against the intrinsic detector's output.

### Slice 3 — Adapter blob table at @0.2.6 (1 day)

**Goal:** bundle `cli-stdio@0.2.6` (and any other pair the F1 shape needs) so Path A can serve the cross-consumer detection from Slice 2.

**Work:**
- `crates/wasmos-compose/wit/adapters/cli-stdio-0-2-6.wit` — mirror of the 0.2.3 fixture with the version bumped.
- `crates/wasmos-compose/build.rs` — add the new fixture to the build-time synthesis list.
- `crates/wasmos-compose/src/adapter_blobs.rs`:
  - Add the new `AdapterBlob` entry to `BUNDLED`.
  - Order matters — put 0.2.6 before 0.2.3 or vice versa depending on match-first semantics; probably fine to keep in source order and match on version explicitly.
- `find_blob_for_pair` — currently matches on `(using_import, used_import)` string names. Since import names already carry the version suffix, this should Just Work — but verify with a bench print.

**Verification:**
- `cargo build -p wasmos-compose` still builds all bundled blobs.
- `bundled_blobs()` now returns 6+ entries; new entry's `imports` list includes `wasi:cli/stdin@0.2.6` + `wasi:io/streams@0.2.6`.

**Risk:** low. Adds bytes; no existing consumers affected.

### Slice 4 — Wire Slice 2 detection into pass-4 (1-2 days)

**Goal:** connect cross-consumer detection output to the outer-wrapper embed + rewire.

**Work:**
- `crates/wasmos-compose/src/native.rs::emit_outer_import_wrapper_component`:
  - Currently takes `adapter_plan: &AdapterSynthPlan`. That already threads through to the emit path.
  - The cross-consumer `AdapterInsertion` entries produced by Slice 2 need slightly different wiring: the adapter's exports need to route args for *multiple* consumers, not just one. Extend the arg-rewrite loop (near `native.rs:2870+`) to handle a `consumer_id: None` marker (or a `consumers: Vec<ComponentId>` field on `AdapterInsertion`) meaning "apply to every consumer".
- Ensure the outer wrapper only lifts the shared import ONCE (the adapter satisfies both consumers), not once per consumer.

**Verification:**
- Slice 1's `f1_cross_consumer_repro` test **flips**: assertion inverts from "compose fails with these markers" to "compose succeeds and produces valid bytes". Commit that inversion in the same slice.
- All existing wasmos-compose tests (`cargo test -p wasmos-compose`) stay green.
- `WASMOS_S3_WASM_F1=1 cargo test -p wasmos-compose --test s3_wasm_f1_repro` — same flip: assertion inverts to success.
- `cargo run -p wasmos-s3-host --release` — output ends with `s3 host smoke OK` (no "compose-friction diagnosed" suffix).

**Risk:** high. Pass-4's arg-rewire loop is the most-touched, most-fragile part of `native.rs`. Regressions likely affect kanidm-wasm slice-2b + zenoh compose paths.

### Slice 5 — Path B (runtime synth) 0.2.6 support (0.5 day)

**Goal:** ensure workloads carrying pair-shapes not in the bundled set still get served via runtime adapter synthesis.

**Work:**
- `crates/wasmos-compose/src/adapter_synth_runtime.rs::synthesize_adapter_blob_for_pair` — verify it accepts the 0.2.6 versioned import names without needing a hardcoded version list. The function decodes the consumer's WIT and re-emits an adapter at whatever version the WIT carries, so this may already work. Add a test case at a made-up version (`0.2.99`) to prove it.

**Verification:** new synthetic test in `adapter_synth_runtime.rs` at version 0.2.99; adapter blob emitted; wasmparser-validates.

**Risk:** low. Additive; if the existing code needed a version bump it would show as a Slice 3 failure earlier.

### Slice 6 — Housekeeping + memory update (0.5 day)

**Goal:** close the loop.

**Work:**
- Update `docs/design/wasmos-compose-friction-ledger.md` §F1 — flip status to CLOSED with the closing commit range.
- Update `docs/design/s3-wasm-consolidation-followup.md` §2.6 row — flip status to CLOSED; note that the scaffold's diagnostic path is now dead code but retained as a defense against reintroduction.
- Update the `wasmos consolidation status` memory + add a `wasmos-compose-friction` memory entry recording that F1 was closed by this arc.
- Optionally: remove the `wasi:cli` + `resource types are not the same` diagnostic-catch branch in `crates/wasmos-s3-host/src/main.rs` — the scaffold now succeeds all the way through instantiation. If we keep it as belt-and-suspenders, add a compile-fail-if-this-fires marker.

**Verification:** memory readable; docs land; if scaffold's diagnostic-branch is removed, `s3 host smoke OK` prints on the happy path.

**Risk:** trivial.

---

## 4. Execution order + dependencies

```
Slice 1 (repro)  →  Slice 2 (detect)  →  Slice 3 (blob)  →  Slice 4 (wire)  →  Slice 6 (docs)
                                                   ↘
                                              Slice 5 (Path B) — can land in parallel with 4
```

- Slice 1 must land first — it locks the F1 signal so later slices can't accidentally hide it.
- Slices 2 + 3 can be parallelized between two sessions.
- Slice 4 is the risk-concentrating slice; land in isolation with the full test suite as a gate.
- Slice 5 is independent of Slice 4 once Slices 2-3 are in.
- Slice 6 is trailing cleanup.

**Total estimate:** 4-6 working days across the arc.

---

## 5. Success criteria

Arc CLOSED 2026-09-29. Each criterion verified:

1. ~~`cargo test -p wasmos-compose --test f1_cross_consumer_repro`~~ — **N/A**. Slice 1's synthetic reproducer was falsified (§3 Slice 1); replaced by strict success assertion on the live-workload reproducer (criterion 2).
2. `WASMOS_S3_WASM_F1=1 cargo test -p wasmos-compose --test s3_wasm_f1_repro` — **PASSES**, asserts `compose(...).is_ok()`. Verified 2026-09-29 at `0795a7ca1`.
3. `cargo run -p wasmos-s3-host --release` — **PASSES**, prints `s3 host smoke OK` (246817-byte composed component). Verified 2026-09-29 at `0795a7ca1`. Diagnostic branch removed.
4. All existing wasmos-compose tests green — **85 lib + 3 integration passing** (`cargo test -p wasmos-compose`).
5. `WASMOS_KANIDM_SLICE2B=1 cargo test -p wasmos-compose --test kanidm_wasm_slice2b_repro` — **PASSES** (1 test, 10.81s runtime).
6. Slice-7 host smoke tests still clean — **5/6 verified end-to-end** post-arc:
   - `zenoh-wasm-m5p2a-random-host` → `random roundtrip OK`
   - `zenoh-wasm-m5p2a-clock-host` → `clock roundtrip OK`
   - `zenoh-wasm-m5p1-host` → `link roundtrip OK`
   - `zenoh-wasm-m5p2a-wasi-tcp-host` → `wasi-tcp link roundtrip OK`
   - `zerofs-cli demo` → `OK: ZeroFS works over the ASYNC object-store import`
   - `zerofs-cli bench` → `LIST-MANY probe … 256 import calls`
   - `zenoh-wasm-m5p4-session-host` skipped (needs live patched zenohd; verified in prior bindgen arc).
7. F1 ledger entry marked CLOSED — done at `02f08c628` / `0795a7ca1`.

---

## 6. Rollback

Each slice is a single commit; standard `git revert <sha>` per slice is safe because:
- Slices 1, 3, 5, 6 are additive.
- Slice 2 changes non-load-bearing detection code (the returned conflicts vec is currently consumed only by Slice 4's wire-up).
- Slice 4 is the only slice with real behaviour change on the emit path; a revert restores the current F1-failing state, which the reproducer catches.

If Slice 4 lands and a regression surfaces in kanidm-wasm slice-2b or zenoh compose, the fallback is:
- Revert Slice 4 only.
- Keep Slices 1-3 + 5 in place (detection + blob exist but nothing consumes them).
- Refile F1 as blocked-on-follow-up.

---

## 7. Open questions worth naming

1. **Does the wit-bindgen-rt 0.44 adapter shim's `@0.2.6` pin drift when wit-bindgen updates?** If a `wit-bindgen-rt` 0.45 lands with a 0.2.7 adapter, Slice 3's bundled blobs need a matching version. Answer this before Slice 3 to decide: hardcode 0.2.6 or template-parameterize.
2. **Is the failure shape identical when both consumers are at the SAME declared WASI version?** **ANSWERED 2026-09-30** — no. Test `f2_no_skew_when_both_consumers_share_version` confirms that when both consumers declare identical versioned imports, `detect_cross_consumer_conflicts` produces a conflict tuple but WITHOUT the `version_skew` flag (matched via the direct name-equal path, not the version-family fallback). This is exactly what happened when the F1 workload's aws-sigv4-wasm was aligned from @0.2.8 → @0.2.3: wit-bindgen-rt's shim then produced coherent 0.2.6 output on both consumers, direct-name detection fired, and Slice 4 wire-in served the conflict via bundled adapters (Path A). Confirms the F2 detection is **additive** — it catches EMERGENT cross-version cases that would otherwise slip past the direct detector.
3. **Bundled-blob explosion.** If the ecosystem adopts a new WASI minor every quarter, the bundled table grows without bound. Slice 5's Path B (runtime synth) is meant to absorb the tail; verify empirically that it handles arbitrary versions before Slice 3 lands, or the maintenance burden becomes real. **ANSWERED 2026-09-30** — Path B verified version-independent via `runtime_synth_produces_valid_adapter_for_arbitrary_version` (test uses `test:*@0.9.9` — deliberately far from any bundled entry). The bundled table's role is fast-path optimization for common WASI versions (currently 0.2.3, 0.2.6, 0.2.8); anything else falls through to Path B without breaking. Maintenance burden: bounded — add a bundled entry only when a specific workload's Path A build time is a hot-path concern.
4. **Minimum synthetic-shape that reproduces F1 (new 2026-09-29).** Slice 1's two attempted shapes (bare-import pair; s3-wasm-mirror plan with a binding) did NOT reproduce F1 — both composed successfully under pass-4. The real s3-wasm binaries go through wit-bindgen-rt 0.44's adapter shim, whose emitted alias chains aren't matched by `wit_component::dummy_module`. Answering "what's the smallest WIT shape that hits F1 without cargo-component?" unblocks CI-safe coverage. Two candidate paths: (a) hand-craft at the `wasm-encoder` level using the real component-model alias-chain shape; (b) check in the two real `.wasm` blobs as ~237 KB fixtures. Not a Slice-N blocker.

Answers to these belong in the ledger entry's follow-up section as the arc progresses.
