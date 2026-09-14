# Phase C C8-stacking-b — 12-byte POD-aggregate runtime companion (fixture 47-composed-async-record-12-runtime)

Scope-focused distilled design for the C8 wasmtime round-trip harness's second stacking follow-on (see `docs/design-async-phase-c8-stacking-a-pod-aggregate-runtime.md` §9 "Follow-up — C8-stacking-b: fixture 47-composed-async-record-12-runtime"). C8-stacking-a landed the 8-byte `tuple<u32,u32>` companion (`46-composed-async-record-pod-runtime`) whose payload happens to equal the `?? 8` fallback in the runtime's dynamic-scratch allocator — so the C6i-guarded elemDesc-driven allocation path (`elemDesc.size` / `elemDesc.align` read into `realloc(0, 0, _elAlign, _elSize)` at `src/marshal.rs:1019-1022` and `src/marshal.rs:1940-1942`) is functionally indistinguishable from the pre-C6i hardcoded shape on that fixture. C8-stacking-b widens the same harness discipline to a **12-byte POD-aggregate payload**: authors a new functional companion WAT `47-composed-async-record-12-runtime.wat` whose producer writes a 12-byte `tuple<u32,u32,u32>` payload, adds a sibling driver `run-composed-async-record-12.mjs` that asserts a three-field record survives the cross-memory pump, adds two new `#[test]` items on `tests/roundtrip.rs` (`composed_async_record_12_transpile_ok` non-ignored; `composed_async_record_12_round_trip` `#[ignore]` awaiting Task #45 / C8-runtime-fixup-2), wires the fixture through the existing `run_transpile_wasm` snapshot harness at `tests/snapshots.rs:40-55`, and blesses a fresh snapshot at `tests/expected/47-composed-async-record-12-runtime/root.mjs`. Zero changes to `src/emit/transpile.rs`, `src/marshal.rs`, `Cargo.toml`, or any pre-existing fixture snapshot. Zero un-ignoring of the pre-existing C8 / C8-stacking-a round-trip tests. Baseline: `phase-c-c8-stacking-b` at `580de9f` (top of `origin/main`). Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c8-stacking-b/`.

## §0. Load-bearing audit (five questions with cited answers)

### Q1. Does the 12-byte payload actually exercise a distinct code path relative to the 8-byte C8-stacking-a fixture?

**Answer: YES at the runtime, NO at the emit factory itself — but the delta on the snapshot BYTES is load-bearing and asserted via new Layer-1 tests.** The RecordPod arm of `element_descriptor_pair_for_prim` at `src/emit/transpile.rs:6564-6568` is size-parametric:

```rust
WitPrimType::RecordPod { size, align, .. } => format!(
    "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, {size}), \
        serialize: (m, val, dst) => _copyBytes(m, val, m, dst, {size}), \
        size: {size}, align: {align} }}"
),
```

There is no `if size > 8` branch and no discrete `_dynScratch` / `_allocScratch` helper — the "dynamic-scratch code path" is realized at the RUNTIME by `_bridgeEndpoint` at `src/marshal.rs:1019-1022`:

```javascript
const _elSize  = elemDesc.size  ?? 8;
const _elAlign = elemDesc.align ?? 8;
const srcPtr = srcScheduler.realloc(0, 0, _elAlign, _elSize);
const dstPtr = dstScheduler.realloc(0, 0, _elAlign, _elSize);
```

and the symmetric write-side in `futureNewFromPromise` at `src/marshal.rs:1940-1942` / `streamNewFromAsyncIterable` at `src/marshal.rs:1990-1992`. On the 8-byte C8-stacking-a fixture, `elemDesc.size = 8` collapses into the `?? 8` fallback and produces byte-identical behaviour to a pre-C6i hardcoded shape. On the 12-byte fixture the `elemDesc.size = 12` DIVERGES: `realloc(0, 0, 4, 12)` allocates a 12-byte slot, and `_copyBytes(..., 12)` transfers 12 bytes rather than 8. **A hypothetical regression that reverts `elemDesc.size ?? 8` to a hardcoded `8` would silently truncate the third u32 field on this fixture but pass on every scalar and 8-byte fixture.** That is precisely the coverage this arc adds.

Prior Layer-1 test `p3_c6i_element_descriptor_pair_for_prim_record_pod_12_dispatches_copy_bytes` at `src/emit/mod.rs:2960` factory-tests the emit arm at size=12, and `p3_c6i_composed_async_fixture_47_snapshot_emits_12byte_bridge_site` at `src/emit/mod.rs:3055` snapshot-tests the STUB fixture `47-composed-async-record-12` (bodies are `i32.const 0`; deadlocks on execution — see §Q2). Neither existing test proves the imported-memory + intrinsic-call runtime topology round-trips 12 bytes. Adding a runtime companion at 12 bytes closes the last elemDesc arm required for the C6i contract.

### Q2. Which fixture 47 already exists, and how does the new runtime variant coexist with it?

**Answer: `tests/fixtures/wat/47-composed-async-record-12.wat` (107 lines) is the STUB fixture — bodies are `i32.const 0`, `(memory (export "memory") 1)` inside each main module (NOT the imported-memory pattern), no canon intrinsic imports. Its blessed snapshot at `tests/expected/47-composed-async-record-12/root.mjs` (2028 lines) already carries the 12-byte bridge shape (line 2019 has `_copyBytes(m, src, m, dst, 12)` + `size: 12, align: 4`).** The new runtime companion is a DIFFERENT `.wat` (imported-memory + intrinsic-call bodies matching the 46-runtime pattern) that will produce a DIFFERENT snapshot (memory-host modules produce additional core-instances; expect ~2077 lines like 46-runtime, not 2028). Coexistence is by-filename — the stem `47-composed-async-record-12-runtime` never collides with `47-composed-async-record-12`. Fence #SB-2 forbids any modification to the pre-existing stub or its snapshot.

### Q3. What payload shape does wasm-tools 1.254 accept, and what are the concrete WAT deltas from fixture 46-runtime?

**Answer: `tuple<u32,u32,u32>` — same wasm-tools 1.254 constraint as C8-stacking-a's Q3 ruling. The existing STUB fixture uses `(type $rec_triple (tuple u32 u32 u32))` at `tests/fixtures/wat/47-composed-async-record-12.wat:47`; the runtime fixture reuses the same type declaration.** Sentinel: producer writes `(42, 100, 7)` at offsets 16 / 20 / 24 (little-endian tightly-packed u32s). The choice of `42, 100` preserves 46-runtime's first two sentinel values for grep-continuity across the stacking arcs; the third field `7` is chosen as an unambiguous small prime that refutes silent truncation / duplication / uninitialized-read regressions.

**Delta from `tests/fixtures/wat/46-composed-async-record-pod-runtime.wat` (each line-cited to that fixture; verify by `diff` after Step 1 authoring):**

| Location (in 46-runtime) | Change for 47-runtime |
|---|---|
| L40 `(type $rec_pair (tuple u32 u32))` | `(type $rec_triple (tuple u32 u32 u32))` |
| L41 `(type $fut_rec (future $rec_pair))` | `(type $fut_rec (future $rec_triple))` — alias name unchanged |
| L70 `Fixed scratch slot at offset 16 (8 bytes wide` | comment update: `(12 bytes wide, 4-aligned — matches tuple<u32,u32,u32>'s size:12/align:4 layout)` |
| L77 `i32.const 0 i32.const 0 i32.const 8 i32.const 4` | `i32.const 0 i32.const 0 i32.const 12 i32.const 4` — payload byte-width |
| L86-91 two `i32.store`s at offsets 0 / 4 with values 42 / 100 | THREE `i32.store`s at offsets 0 / 4 / 8 with values 42 / 100 / 7 |
| L104 `[future.write](writable, scratch) — deliver the 8-byte payload` | comment: `deliver the 12-byte payload` |
| L145 `(type $rec_pair (tuple u32 u32))` (consumer) | `(type $rec_triple (tuple u32 u32 u32))` |
| L146 `(type $fut_rec (future $rec_pair))` (consumer) | `(type $fut_rec (future $rec_triple))` |
| L172 comment `elemDesc.copy = (m, src, dst) => _copyBytes(m, src, m, dst, 8)` | update to `..., 12)` |
| Header block L1-37 comments | Update every `8-byte` → `12-byte`; every `(42, 100)` → `(42, 100, 7)`; every `tuple<u32,u32>` → `tuple<u32,u32,u32>`; every `size: 8, align: 4` → `size: 12, align: 4`. |

Consumer's `$do_work` is UNCHANGED byte-for-byte (still reads a single u32 readable-future handle from `[scratch]` and forwards via `task-return`). The bridge pump on the emitted `.mjs` handles the byte-width difference via the emitted elemDesc's `size: 12`; the consumer WAT never sees the payload directly.

**LoC estimate:** ~218 WAT lines (one added `i32.store` block adds ~4 lines vs. 46-runtime's 217 lines).

### Q4. Is runtime coverage for a 12-byte POD payload already sufficient — will C6i / C6j carry the round-trip?

**Answer: YES at every runtime seam, once Task #45 (C8-runtime-fixup-2) resolves the `task.return in state 0` defect blocking all round-trip execution.**

Transpile stage: `element_descriptor_pair_for_prim` (src/emit/transpile.rs:6564-6568) has been size-parametric since C6i; the existing Layer-1 test `p3_c6i_element_descriptor_pair_for_prim_record_pod_12_dispatches_copy_bytes` (src/emit/mod.rs:2960-2988) locks size=12 emission. The existing snapshot-anchored test `p3_c6i_composed_async_fixture_47_snapshot_emits_12byte_bridge_site` (src/emit/mod.rs:3055-3105) locks the 12-byte bridge on the STUB fixture's snapshot. Adding the runtime companion exercises the same emit arm on the imported-memory topology WAT — the emitted `.mjs` will contain byte-identical `_copyBytes(m, src, m, dst, 12)` and `size: 12, align: 4` fragments as the stub's snapshot.

Runtime stage: `_bridgeEndpoint` at `src/marshal.rs:979-1078` is the C6j dual-scratch pump. For a 12-byte POD payload with `elemDesc.copyCross` UNDEFINED (RecordPod arm emits no `copyCross`), the pump takes the fallback branch at `src/marshal.rs:1036-1039`: `_copyBytes(srcScheduler.memory, srcPtr, dstScheduler.memory, dstPtr, _elSize)` with `_elSize = 12`. This is EXACTLY the same code path as C8-stacking-a's 8-byte fixture, but with 12 bytes copied instead of 8. The dynamic-scratch allocator at lines 1021-1022 reads `elemDesc.size = 12` and `elemDesc.align = 4`, allocating `realloc(0, 0, 4, 12)` in each memory. **A byte width larger than 8 is the first fixture where this arc's coverage diverges from the pre-C6i hardcoded `realloc(0, 0, 8, 8)` shape (removed at src/marshal.rs:880 per Fence #14).**

Task #45 blocker: per `docs/design-async-phase-c8-runtime-fixup-1.md:368`, C8-runtime-fixup-2 (Task #45) will resolve the `task.return in state 0` defect that blocks all round-trip execution today. Un-ignoring `composed_async_scalar_u32_round_trip` + `composed_async_record_pod_round_trip` + (this arc's new) `composed_async_record_12_round_trip` becomes atomic on that arc.

**Fence-consequence:** C8-stacking-b MUST NOT touch `src/marshal.rs` (Fence #SB-2). The runtime coverage is already there; the round-trip test is `#[ignore]`d citing Task #45.

### Q5. Does the transpile-ok non-ignored test surface anything the C6i Layer-1 tests don't?

**Answer: YES — it proves the imported-memory topology + intrinsic-call bodies round-trip cleanly through the emitter with a 12-byte payload, distinct from the pre-existing STUB fixture 47 (which uses self-exported main-module memory and `i32.const 0` bodies).** The existing `p3_c6i_composed_async_fixture_47_snapshot_emits_12byte_bridge_site` anchors on the STUB snapshot; it never sees the imported-memory topology that C8-wat-fixup introduced. A hypothetical regression to `compute_ci_predecessors` that misorders memory-host instantiation on a 12-byte-payload variant would slip past that test but fail on this new transpile-ok test. This mirrors C8-stacking-a's Q5 ruling verbatim, extended to the 12-byte size class.

### Gating conclusion

Q1 (emit factory size-parametric; runtime dynamic-scratch path exercised for the first time at size ≠ 8) + Q2 (STUB fixture 47 stays byte-identical; runtime fixture is a distinct .wat / .wasm / expected triple) + Q3 (payload is `tuple<u32,u32,u32>`; sentinel `(42, 100, 7)`; concrete delta from 46-runtime is a 10-line change concentrated on the payload type declaration and the store-count) + Q4 (transpile-stage coverage exists via C6g/C6i; runtime-stage blocked on Task #45 / C8-runtime-fixup-2 like every prior round-trip test) + Q5 (transpile-ok test independently locks imported-memory topology on 12-byte payload). **C8-stacking-b proceeds with ONE new fixture, ONE new driver, ONE new snapshot, ONE new snapshot-suite wiring line, TWO new `#[test]` items on `tests/roundtrip.rs`, and THREE new Layer-1 tests in `src/emit/mod.rs`.** All prior C8 / C8-emit-fixup / C8-wat-fixup / C8-stacking-a / C6g / C6i / C6j fences held vacuously.

## §1. Fences (numbered — referenced by later steps)

C8-stacking-b carries every earlier fence forward UNCHANGED. New fences below are additive discipline over the fixture + harness surface.

**#SB-1. Zero changes to `src/emit/**` outside additive Layer-1 tests.** Tripwire: `git diff main..HEAD -- src/emit/transpile.rs | wc -l` == 0; `git diff main..HEAD -- src/emit/mod.rs` shows only additive `p3_c8_stacking_b_*` `#[test] fn` items.

**#SB-2. Zero changes to `src/marshal.rs`.** Tripwire: `git diff main..HEAD -- src/marshal.rs | wc -l` == 0.

**#SB-3. Zero changes to any pre-existing test-file body OR pre-existing fixture snapshot.** In particular:
- `tests/roundtrip.rs::composed_async_scalar_u32_*` bodies BYTE-IDENTICAL post-arc.
- `tests/roundtrip.rs::composed_async_record_pod_*` bodies BYTE-IDENTICAL post-arc.
- `tests/expected/47-composed-async-record-12/root.mjs` (the STUB fixture snapshot) BYTE-IDENTICAL — the RecordPod emit arm is size-parametric; adding a new fixture at a different size must NOT re-emit any existing fixture.
- `tests/expected/46-composed-async-record-pod-runtime/root.mjs` BYTE-IDENTICAL.
- Every other `tests/expected/*/*.mjs` BYTE-IDENTICAL.

Tripwire: `git status tests/expected/` after Step 4 shows exactly ONE new directory `47-composed-async-record-12-runtime/` and ZERO modifications.

**#SB-4. Additive-only file surface.** The commit set is EXACTLY:
- NEW `tests/fixtures/wat/47-composed-async-record-12-runtime.wat` (~218 LoC).
- NEW `tests/fixtures/wasm/47-composed-async-record-12-runtime.wasm` (~3 KB blob from `wasm-tools parse`).
- NEW `tests/expected/47-composed-async-record-12-runtime/root.mjs` (~2100 lines).
- NEW `tests/roundtrip/run-composed-async-record-12.mjs` (~90 LoC).
- MODIFIED `tests/snapshots.rs` — ONE additive `#[test] fn composed_async_record_12_runtime()` line.
- MODIFIED `tests/roundtrip.rs` — TWO additive `#[test] fn` items (`composed_async_record_12_transpile_ok`, `composed_async_record_12_round_trip`).
- MODIFIED `src/emit/mod.rs` — THREE additive Layer-1 `#[test] fn` items (`p3_c8_stacking_b_*`).
- NEW `docs/design-async-phase-c8-stacking-b-pod-aggregate-12byte-runtime.md` (this file).

Tripwire: `git diff main..HEAD --name-only` returns exactly the eight paths above.

**#SB-5. Snapshot IS blessed for fixture 47-composed-async-record-12-runtime.** Rationale mirrors C8-stacking-a Fence #SA-5. The snapshot lives at `tests/expected/47-composed-async-record-12-runtime/root.mjs`; snapshot-suite wiring uses `run_transpile_wasm(...)` (helper at `tests/snapshots.rs:40-55`); `.d.ts` is NOT emitted. Tripwire post-Step 1: `ls tests/expected/47-composed-async-record-12-runtime/` returns exactly `root.mjs`.

**#SB-6. Round-trip test `#[ignore]`d awaiting Task #45.** The new sibling `composed_async_record_12_round_trip` adopts the ignore-attribute wording:
```
#[ignore = "blocked on Task #45 (C8-runtime-fixup-2 — `task.return in state 0` \
             defect surfaced after C8-runtime-fixup-1 resolved the BigInt \
             defect). Same blocker as the scalar-u32 sibling \
             composed_async_scalar_u32_round_trip and the 8-byte POD \
             sibling composed_async_record_pod_round_trip. See design \
             §11 POST-VERIFY OUTCOME."]
```
Un-ignoring is C8-runtime-fixup-2's arc, not this one; that arc will un-ignore ALL THREE round-trip tests atomically. Tripwire: `rg -c '#\[ignore.*Task #45' tests/roundtrip.rs` returns 1 (this arc adds the first Task #45 citation; the two pre-existing `#[ignore]`s cite C8-runtime-fixup-1 with wording that stays byte-identical per Fence #SB-3).

**#SB-7. Payload is `tuple<u32,u32,u32>` NOT `record<u32,u32,u32>`.** wasm-tools 1.254 rejects the record shape at `canon lift` result position (same constraint C8-stacking-a Fence #SA-7 documents). Tripwire: `rg -c '\(type \$rec_triple \(tuple u32 u32 u32\)\)' tests/fixtures/wat/47-composed-async-record-12-runtime.wat` >= 1 AND `rg -c '\(record ' tests/fixtures/wat/47-composed-async-record-12-runtime.wat` == 0.

**#SB-8. Producer bodies invoke every canonical intrinsic; three-field sentinel writes.** Fence carries from C8-stacking-a #SA-8 extended to three fields. Tripwire: `rg -c 'call \$task_return' tests/fixtures/wat/47-composed-async-record-12-runtime.wat` >= 1 AND `rg -c 'call \$future_new' ...` >= 1 AND `rg -c 'call \$future_write' ...` >= 1 AND `rg -c 'i32.const 42' ...` >= 1 AND `rg -c 'i32.const 100' ...` >= 1 AND `rg -c 'i32.const 7' ...` >= 1 AND `rg -c 'i32.store' ...` >= 3 (payload + scratch may share the count; asserted-as-lower-bound).

**#SB-9. Emitted snapshot MUST carry the C6i dynamic-scratch elemDesc for the 12-byte case.** Tripwire (asserted by Layer-1 test `p3_c8_stacking_b_record_12_emits_bridge_endpoint`):
- `rg -c '_copyBytes\(m, src, m, dst, 12\)' tests/expected/47-composed-async-record-12-runtime/root.mjs` >= 1
- `rg -c '_copyBytes\(m, val, m, dst, 12\)' tests/expected/47-composed-async-record-12-runtime/root.mjs` >= 1
- `rg -c 'size: 12, align: 4' tests/expected/47-composed-async-record-12-runtime/root.mjs` >= 1
- Negative: `rg -c 'size: 12, align: 8' tests/expected/47-composed-async-record-12-runtime/root.mjs` == 0
- Negative: `rg -c 'copy: \(\) => \{\}, serialize: \(\) => \{\}' tests/expected/47-composed-async-record-12-runtime/root.mjs` == 0

Note on the prompt's "grep for `_dynScratch`" phrasing: there is NO such helper. C6i's "dynamic-scratch code path" is realized inline at `src/marshal.rs:1019-1022` (in `_bridgeEndpoint`) and `src/marshal.rs:1940-1942` (in `futureNewFromPromise`) as `realloc(0, 0, _elAlign, _elSize)` where `_elSize = elemDesc.size ?? 8`. The observable proof that the C6i path fires is the presence of `elemDesc.size` reads in the emitted `_bridgeEndpoint` prelude AND a bridge call site whose elemDesc arg literal has `size: 12` (rather than defaulting to 8). Both are asserted.

**#SB-10. Fixture .wasm regeneration boundary (mirrors C8-stacking-a #SA-9).** The `.wasm` blob is BUILT ONCE via `wasm-tools parse` and FROZEN. Rebuild recipe is a header comment on the WAT file. Tripwire: `.wasm` byte-identical on subsequent commits within this arc.

**#SB-11. Node driver script has zero deps and uses only Node built-ins (mirrors #SA-10).** Tripwire: `rg -n "from ['\"](?!node:)" tests/roundtrip/*.mjs` returns zero hits.

**#SB-12. Round-trip harness sentinel discipline.** Driver prints `ROUNDTRIP_OK 42,100,7` on stdout — comma-separated payload emphasizes the three-field POD shape and refutes silent field-order regressions.

**#SB-13. Diagnostic distinct-memory fence carries from C8-stacking-a #SA-12.** Layout-independent (`memHolders`/`distinct >= 2`).

**#SB-14. Bounded wall-clock on the driver: 5000ms per await (matches C8-stacking-a #SA-14 explicitly).**

**#SB-15. Skip-clean without `node` and without the .wasm blob (matches #SA-13).**

**#SB-16. Layer-1 tests robust to missing .wasm blob (matches #SA-15).** Each Layer-1 test that reads the snapshot uses `.expect("... bless via BLESS=1 cargo test --test snapshots composed_async_record_12_runtime")` with actionable messaging.

## §2. Public / internal API surface after C8-stacking-b

**Public library API — UNCHANGED.** `transpile_component_with_options`, `EmitOptions`, `Role` all keep pre-arc signatures. Fence #SB-1 covers.
**Internal API — UNCHANGED.** Zero changes to `src/emit/**` (#SB-1). Zero changes to `src/marshal.rs` (#SB-2).
**Test surface — additive only** (Fence #SB-4).
**Cargo.toml / Cargo.lock — UNCHANGED.** Zero new dev-deps.

## §3. Step 1 — Author WAT fixture + wasm build + minimal snapshot bless

**Files:**
- NEW `tests/fixtures/wat/47-composed-async-record-12-runtime.wat` (~218 LoC).
- NEW `tests/fixtures/wasm/47-composed-async-record-12-runtime.wasm` (~3 KB).
- NEW `tests/expected/47-composed-async-record-12-runtime/root.mjs` (~2100 lines, fresh bless).
- MODIFIED `tests/snapshots.rs` — ONE `#[test]` line after `composed_async_record_pod_runtime` at `tests/snapshots.rs:135`.

**Structure**: base on `tests/fixtures/wat/46-composed-async-record-pod-runtime.wat` (checked in on `main` at `580de9f`). Apply the delta table from §Q3 verbatim. Header block MUST reference this design doc AND `docs/design-async-phase-c8-stacking-a-pod-aggregate-runtime.md` for the imported-memory pattern rationale. The producer `$produce` body carries THREE `i32.store` blocks; every other WAT construct (canon aliases, memory-host modules, canon lift signatures with `(callback ...)` clause, consumer forward-only body) is byte-identical.

**Snapshot-suite wiring** — insert immediately after `tests/snapshots.rs:135`:
```rust
#[test] fn composed_async_record_12_runtime() { run_transpile_wasm("47-composed-async-record-12-runtime", "47-composed-async-record-12-runtime", Some("root")); }
```

**Build the .wasm blob** (single manual command, checked in per Fence #SB-10):
```
wasm-tools parse tests/fixtures/wat/47-composed-async-record-12-runtime.wat \
  -o tests/fixtures/wasm/47-composed-async-record-12-runtime.wasm
```
Verify: `wasm-tools validate --features all tests/fixtures/wasm/47-composed-async-record-12-runtime.wasm` prints nothing on success.

**Bless snapshot** — SINGLE `BLESS=1` invocation:
```
BLESS=1 cargo test --test snapshots composed_async_record_12_runtime
cargo test --test snapshots     # confirm zero drift on every other fixture (Fence #SB-3)
```

**Expected drift matrix (post-bless):**

| File | Byte drift | Assertion |
|---|---|---|
| tests/expected/45-composed-async/root.mjs | 0 | pre-existing |
| tests/expected/46-composed-async-record/root.mjs | 0 | pre-existing stub |
| tests/expected/46-composed-async-record-pod-runtime/root.mjs | 0 | Fence #SB-3 |
| tests/expected/47-composed-async-record-12/root.mjs | 0 | Fence #SB-3 (existing STUB) |
| tests/expected/47-composed-async-record-12-runtime/root.mjs | FULL FRESH (~75 KB) | Fence #SB-5 fresh bless |
| every other tests/expected/*/*.mjs | 0 | Fences #SB-1 / #SB-2 |

**cargo test rubric:** `BLESS=1 cargo test --test snapshots composed_async_record_12_runtime` succeeds; subsequent `cargo test --test snapshots` (no BLESS) passes on every fixture including the freshly blessed 47-runtime and the untouched pre-existing snapshots.

**Commit subject:** `test(async-c8-stacking-b): Step 1 — add fixture 47-composed-async-record-12-runtime WAT + .wasm blob + blessed snapshot (tuple<u32,u32,u32> functional companion)`

## §4. Step 2 — Author Node driver + wire round-trip tests

**Files:**
- NEW `tests/roundtrip/run-composed-async-record-12.mjs` (~90 LoC).
- MODIFIED `tests/roundtrip.rs` — TWO additive `#[test] fn` items after `composed_async_record_pod_transpile_ok` at `tests/roundtrip.rs:364`.

**Driver script** — mirror `tests/roundtrip/run-composed-async-record-pod.mjs` verbatim except:
- Header comment references this design doc §4 Fence #SB-12.
- Success sentinel is `ROUNDTRIP_OK 42,100,7`.
- Payload extraction reads THREE fields: `x = value[0] ?? value?.x`, `y = value[1] ?? value?.y`, `z = value[2] ?? value?.z`. Accepts `[42, 100, 7]` (JS array) or `{ 0: 42, 1: 100, 2: 7 }` shapes (rationale mirrors #SA driver §5).
- Failure sentinel on payload mismatch: `ROUNDTRIP_FAIL expected (42,100,7), got ${JSON.stringify(value)} (x=${x}, y=${y}, z=${z})`.
- Every timeout uses 5000ms per `#SB-14`.
- Distinct-memory diagnostic UNCHANGED (`memHolders.length < 2` skip; `distinct < 2` fail) — the topology is identical to 46-runtime's.

**Round-trip Rust tests** (mirror the two `composed_async_record_pod_*` tests at `tests/roundtrip.rs:250-364`; substitute fixture stem and sentinel):

```rust
#[test]
#[ignore = "blocked on Task #45 (C8-runtime-fixup-2 — `task.return in state 0` \
             defect surfaced after C8-runtime-fixup-1 resolved the BigInt \
             defect). Same blocker as the scalar-u32 sibling \
             composed_async_scalar_u32_round_trip and the 8-byte POD \
             sibling composed_async_record_pod_round_trip. See design \
             §11 POST-VERIFY OUTCOME."]
fn composed_async_record_12_round_trip() {
    let node = match which("node") {
        Some(p) => p,
        None => { eprintln!("skip: no `node` on PATH"); return; }
    };
    let wasm_path = manifest_dir()
        .join("tests/fixtures/wasm/47-composed-async-record-12-runtime.wasm");
    if !wasm_path.exists() {
        eprintln!(
            "skip: fixture 47-composed-async-record-12-runtime .wasm missing at {} \
             (regenerate via `wasm-tools parse tests/fixtures/wat/47-composed-async-record-12-runtime.wat -o {}`)",
            wasm_path.display(), wasm_path.display()
        );
        return;
    }
    let bytes = std::fs::read(&wasm_path).expect("read 47-runtime.wasm");
    let js = transpile_component_with_options(&bytes, EmitOptions::default())
        .expect("transpile 47-runtime");

    // Layout-independent guardrails — mirror 46-runtime with byte-width bump.
    assert!(js.contains("_bridgeEndpoint(_schedulers,"),
        "emitted 47-runtime bindings must contain a _bridgeEndpoint call site (got {} bytes)", js.len());
    assert!(js.contains("_copyBytes(m, src, m, dst, 12)"),
        "emitted 47-runtime bindings must contain the 12-byte POD-aggregate _copyBytes closure (got {} bytes)", js.len());
    assert!(js.contains("size: 12, align: 4"),
        "emitted 47-runtime bindings must carry the C6i dynamic-scratch elemDesc `size: 12, align: 4`");
    let scheduler_set_count = js.matches("_schedulers.set(_instances[").count();
    assert!(scheduler_set_count >= 2,
        "emitted bindings must register at least 2 per-instance schedulers; got {scheduler_set_count}");

    let tmp_dir = std::env::temp_dir().join("wit-js-bindgen-c8-stacking-b-roundtrip");
    std::fs::create_dir_all(&tmp_dir).expect("create tmp dir");
    let mjs = tmp_dir.join("47-runtime.mjs");
    std::fs::write(&mjs, &js).expect("write emitted .mjs");

    let driver = manifest_dir().join("tests/roundtrip/run-composed-async-record-12.mjs");
    if !driver.exists() {
        eprintln!("skip: driver script missing at {}", driver.display());
        return;
    }

    let out = Command::new(&node).arg(&driver).arg(&mjs).output().expect("spawn node");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(),
        "C8-stacking-b round-trip failed (exit {:?}):\nstdout: {stdout}\nstderr: {stderr}",
        out.status.code());
    assert!(stdout.contains("ROUNDTRIP_OK 42,100,7"),
        "expected `ROUNDTRIP_OK 42,100,7` sentinel:\nstdout: {stdout}\nstderr: {stderr}");
}

/// Non-ignored: proves fixture 47-runtime TRANSPILES successfully.
/// Independent proof that the imported-memory topology + 12-byte POD-aggregate
/// elemDesc emission is compatible with C8-emit-fixup's topological pass and
/// C6g/C6i's elemDesc arms — the FIRST fixture where C6i dynamic-scratch
/// diverges from the `?? 8` fallback.
#[test]
fn composed_async_record_12_transpile_ok() {
    let wasm_path = manifest_dir()
        .join("tests/fixtures/wasm/47-composed-async-record-12-runtime.wasm");
    if !wasm_path.exists() {
        eprintln!(
            "skip: fixture 47-composed-async-record-12-runtime .wasm missing at {} \
             (regenerate via `wasm-tools parse tests/fixtures/wat/47-composed-async-record-12-runtime.wat -o {}`)",
            wasm_path.display(), wasm_path.display()
        );
        return;
    }
    let bytes = std::fs::read(&wasm_path).expect("read 47-runtime.wasm");
    let result = transpile_component_with_options(&bytes, EmitOptions::default());
    assert!(result.is_ok(),
        "fixture 47-runtime transpile MUST succeed (C8-emit-fixup + C6g/C6i + imported-memory precondition). Got Err: {:?}",
        result.err());
    let js = result.unwrap();
    assert!(js.contains("_bridgeEndpoint(_schedulers,"),
        "emitted 47-runtime bindings must contain a _bridgeEndpoint call site (got {} bytes)", js.len());
    assert!(js.contains("_copyBytes(m, src, m, dst, 12)"),
        "emitted 47-runtime bindings must contain the 12-byte _copyBytes copy closure");
    assert!(js.contains("size: 12, align: 4"),
        "emitted 47-runtime bindings must carry the C6i dynamic-scratch elemDesc `size: 12, align: 4`");
    assert!(js.contains("_schedulers.set(_instances["),
        "emitted bindings must register per-instance schedulers");
}
```

**Extra guardrail over the 46-runtime sibling:** the `size: 12, align: 4` assertion locks the C6i dynamic-scratch elemDesc payload byte-count AND alignment on the bridge call site. Refutes:
- A regression in `element_descriptor_pair_for_prim` that hardcodes `size: 8` on the RecordPod arm (would silently truncate the third u32 on Node execution — pre-Task-#45, invisible; post-Task-#45, would surface as `ROUNDTRIP_FAIL expected (42,100,7), got (42,100,0)`).
- A regression that hardcodes `align: 8` on the RecordPod format string (would allocate 8-aligned scratch — functionally benign at 4-align but locks the format-string interpolation contract).

**cargo test rubric:** `cargo test --test roundtrip composed_async_record_12_transpile_ok` passes; `cargo test --test roundtrip composed_async_record_12_round_trip` reports `ignored`; existing scalar + POD-8 tests unaffected.

**Commit subject:** `test(async-c8-stacking-b): Step 2 — Node driver + round-trip harness tests for 12-byte POD-aggregate fixture (transpile-ok non-ignored; round-trip #[ignore]d pending Task #45)`

## §5. Step 3 — Layer-1 unit tests in src/emit/mod.rs

**File:** `src/emit/mod.rs`
**Anchor:** insert AFTER `p3_c8_stacking_a_transpile_smoke` at `src/emit/mod.rs:3235` and BEFORE the `p3_c6j_*` block at `src/emit/mod.rs:3265`.

Three additive tests. Each reads from the freshly blessed snapshot; each satisfies Fence #SB-16.

**Test 1: `p3_c8_stacking_b_record_12_emits_bridge_endpoint`** — mirrors `p3_c8_stacking_a_record_pod_emits_bridge_endpoint` (src/emit/mod.rs:3138-3182) with byte-width bumped 8 → 12:
- (1) `_bridgeEndpoint(_schedulers, _instances[` present.
- (2) `copy: (m, src, dst) => _copyBytes(m, src, m, dst, 12)` present.
- (3) `serialize: (m, val, dst) => _copyBytes(m, val, m, dst, 12)` present.
- (4) `size: 12, align: 4` present — C6i dynamic-scratch fields.
- (5) Refute scalar mis-dispatch: `!snap.contains("copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src))")`.
- (6) Refute no-op stub: `!snap.contains("copy: () => {}, serialize: () => {}")`.
- (7) NEW vs. C8-stacking-a: refute stale 8-byte emission on the bridge call site — `!snap.contains(", { copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8),")` (the `[future.new]` intrinsic bag literal might contain size-8 for OTHER paths but the bridge call literal must be 12; anchoring on the leading `, {` narrows the check to bridge args).
- (8) NEW: refute stale align emission — `!snap.contains("size: 12, align: 8")`.

**Test 2: `p3_c8_stacking_b_record_12_prelude_shape`** — mirrors `p3_c8_stacking_a_record_pod_prelude_shape` (src/emit/mod.rs:3191-3223) verbatim except reads from `tests/expected/47-composed-async-record-12-runtime/root.mjs`. Asserts JS_RUNTIME + JS_P3_WAITABLES preludes present; `_makeReadableFuture` + `_bridgeEndpoint` helper bodies present. Refutes any walker regression that would mis-classify the 12-byte RecordPod arm as non-async and drop the P3 waitables prelude.

**Test 3: `p3_c8_stacking_b_transpile_smoke`** — mirrors `p3_c8_stacking_a_transpile_smoke` (src/emit/mod.rs:3235-3255) with the fixture stem substituted. Reads the .wasm blob; invokes `crate::transpile_component_with_options`; asserts `.is_ok()`; skips cleanly if `.wasm` blob is absent (Fence #SB-16). Adds ONE additional guardrail beyond the 46-runtime sibling: after successful transpile, asserts `result.unwrap().contains("_copyBytes(m, src, m, dst, 12)")` — the 12-byte marker is the load-bearing proof that the C6i-parametric emit arm actually fires at size=12 in unit-test scope.

**Rationale for grep-anchor choice on Test 1's negative assertion (7):** the `[future.new]` intrinsic dispatch bag has its OWN elemDesc literal that CAN contain size-8 in mixed-payload scenarios (see fixture 46-runtime's line 1986); locking the bridge-call arg literal by prefix `, { copy: (m, src, dst) => _copyBytes(...)` disambiguates the bridge from the intrinsic bag. Without this prefix, a naive grep would false-negative on any fixture whose emitted `.mjs` legitimately contains any 8-byte closure anywhere.

**LoC estimate:** +180 lines in `src/emit/mod.rs`.

**cargo check:** green.

**cargo test rubric:** all three `p3_c8_stacking_b_*` tests pass after Step 1's snapshot bless.

**Commit subject:** `test(async-c8-stacking-b): Step 3 — Layer-1 tests locking 12-byte POD-aggregate emit shape + C6i dynamic-scratch elemDesc + async prelude coverage`

## §6. Step 4 — Full snapshot verification (default + --features asyncify)

Full verification sweep. NO new files created; verification-only step.

```
cargo check                                                                       # green
cargo check --features asyncify                                                   # green (asyncify surface untouched)
cargo test                                                                        # every test green (or ignored per Fence #SB-6)
cargo test --test snapshots                                                       # zero drift outside 47-runtime fresh file
cargo test --test roundtrip                                                       # 2 pass (46-runtime transpile-ok, 47-runtime transpile-ok) + 3 ignored
cargo test --lib p3_c8_stacking_b                                                 # 3 pass
cargo test --features asyncify                                                    # additive asyncify tests pass; no regression
cargo test --features asyncify --test snapshots                                   # zero drift outside 47-runtime; asyncify snapshot suite green
git diff main..HEAD -- src/                                                       # empty (Fence #SB-1) except additive src/emit/mod.rs tests
git diff main..HEAD -- src/marshal.rs                                             # empty (Fence #SB-2)
git diff main..HEAD -- Cargo.toml Cargo.lock                                      # empty
git status tests/expected/                                                        # only 47-composed-async-record-12-runtime/ added; ZERO modifications
```

**Anti-fence verification checklist:**
1. Zero emit changes outside additive Layer-1 tests — `git diff main..HEAD -- src/emit/transpile.rs | wc -l` == 0.
2. Zero marshal changes — `git diff main..HEAD -- src/marshal.rs | wc -l` == 0.
3. Zero Cargo changes.
4. Snapshot bless bounded to the new fixture — `git status tests/expected/` shows exactly one new file.
5. Round-trip ignore posture — `rg -c '#\[ignore.*Task #45' tests/roundtrip.rs` == 1 (this arc's addition); pre-existing `#\[ignore.*C8-runtime-fixup-1` count unchanged at 2.
6. Fixture WAT invokes all three canonical intrinsics — Fence #SB-8 tripwires.
7. Payload sentinel discipline — driver prints `ROUNDTRIP_OK 42,100,7` when un-ignored (deferred verification post-Task-#45).
8. Layer-1 tests green — 3/3 pass.
9. Fixture .wasm frozen (byte-count stable).
10. Driver script uses only Node built-ins.
11. C6i dynamic-scratch elemDesc present in the snapshot — Fence #SB-9 tripwires.
12. Design doc landed at `docs/design-async-phase-c8-stacking-b-pod-aggregate-12byte-runtime.md`.
13. Zero drift on pre-existing snapshots — Fence #SB-3.
14. Asyncify surface untouched — `cargo test --features asyncify` passes with no additional failures vs. baseline.

**Commit subject:** `test(async-c8-stacking-b): Step 4 — full verification sweep (default + asyncify features; zero drift; 3 Layer-1 + 2 harness tests green)`

## §7. Step 5 — Commit and merge-prep

No files touched — this is the merge-prep gate:
1. Rebase / sync with `main` if it has advanced past `580de9f`.
2. Verify `git log --oneline main..HEAD` shows the four Steps 1-4 commits + this design commit (5 commits total).
3. Final green sweep: `cargo check && cargo test && cargo test --features asyncify`.
4. Confirm §11 POST-VERIFY OUTCOME is filled in below (Step 5's ONLY file mutation).
5. Verify Fence #SB-4 file inventory matches `git diff main..HEAD --name-only`.

**Commit subject (§11 update commit only):** `docs(async-c8-stacking-b): §11 POST-VERIFY OUTCOME — record impl outcome + fixup follow-ups if any`

## §8. Non-goals

- **Fixture 48-composed-async-string-runtime.** `future<string>` payload — C8-stacking-c.
- **Un-ignoring any round-trip test.** All three (`composed_async_scalar_u32_round_trip`, `composed_async_record_pod_round_trip`, `composed_async_record_12_round_trip`) stay `#[ignore]`d until Task #45 (C8-runtime-fixup-2) resolves the `task.return in state 0` defect.
- **`src/marshal.rs` changes.** Task #45's scope.
- **`src/emit/**` changes.** Every emit arm required is already in place (C6g/C6i RecordPod arm; C8-emit-fixup topological pass).
- **wasmtime reference-host cross-check on fixture 47-runtime.** Deferred to a C8b arc.
- **Driver script consolidation.** Deferred until C8-stacking-c lands and a 3-driver pattern stabilizes.
- **Increasing the payload byte-width further (16, 24, 32).** Higher sizes would explicitly exercise the `align: 8` variant (e.g. `tuple<u64,u64>` at 16/8). Deferred to hypothetical C8-stacking-d if a follow-up demonstrates value; C6i Layer-1 Test 2 at `src/emit/mod.rs:2994` already unit-tests the align-8 factory arm.

## §9. Risks

1. **Snapshot byte-drift from wasm-tools version.** Same mitigation as C8-stacking-a #Risk-1 — `.wasm` is checked in; a maintainer bumping `.tool-versions` rebuilds `.wasm` in the same PR and re-blesses.

2. **Tuple lift shape is emit-dependent (three fields instead of two).** Driver accepts both `[42, 100, 7]` and `{ 0: 42, 1: 100, 2: 7 }` shapes; same rationale as C8-stacking-a #Risk-3.

3. **Task #45 arc may un-ignore only the two prior round-trip tests and forget this arc's sibling.** Fence #SB-6 documents the shared blocker and explicitly names all three tests as un-ignore-atomic. A checklist item on the Task #45 arc should call this out (mirrors C8-stacking-a #Risk-4 discipline).

4. **Existing STUB fixture 47's Layer-1 test (`p3_c6i_composed_async_fixture_47_snapshot_emits_12byte_bridge_site`) hardcodes the path `tests/expected/47-composed-async-record-12/root.mjs`.** Explicit inspection: the paths `47-composed-async-record-12/` (STUB) and `47-composed-async-record-12-runtime/` (this arc) are distinct directories with distinct trailing suffixes. Zero collision. Grep for `47-composed-async-record-12/root.mjs` returns exactly one hit — the pre-existing C6i test — untouched by this arc.

5. **Layer-1 Test 1 negative assertion (7) relies on the `, { copy: ...` prefix disambiguating bridge args from intrinsic-bag literals.** If the emitter changes the whitespace / punctuation around bridge-call args (unlikely — it's format-string-generated and stable since C6g), the negative assertion could false-positive. Mitigation: the primary positive assertions (`_copyBytes(..., 12)` + `size: 12, align: 4`) are the load-bearing checks; the negative assertion is a belt-and-braces guard.

6. **The `_dynScratch` / `_allocScratch` phrasing in the source prompt does not match any actual helper name in the codebase.** Investigation confirmed the C6i "dynamic-scratch code path" is realized inline in `src/marshal.rs:1019-1022` (in `_bridgeEndpoint`) and `src/marshal.rs:1940-1942` (in `futureNewFromPromise`) as `realloc(0, 0, _elAlign, _elSize)` where `_elSize = elemDesc.size ?? 8`. Fence #SB-9 asserts the observable proof-of-firing (`size: 12, align: 4` on the bridge call site + `elemDesc.size` reads in the prelude) rather than a nonexistent helper name.

## §10. Reference

- Template arc: `docs/design-async-phase-c8-stacking-a-pod-aggregate-runtime.md` (§1-11 layout inherited verbatim; fences numbered `#SA-N` become `#SB-N` here).
- Emit arm cited: `src/emit/transpile.rs:6564-6568` — `WitPrimType::RecordPod` size-parametric format string.
- Runtime dynamic-scratch cited: `src/marshal.rs:1019-1022` (_bridgeEndpoint), `src/marshal.rs:1940-1942` (futureNewFromPromise), `src/marshal.rs:1990-1992` (streamNewFromAsyncIterable).
- Prior 12-byte Layer-1 tests: `src/emit/mod.rs:2960-2988` (factory unit at size=12) and `src/emit/mod.rs:3055-3105` (snapshot anchor on STUB 47).
- Task #45 origin: `docs/design-async-phase-c8-runtime-fixup-1.md:368`.
- Reference fixture 46-runtime WAT: `tests/fixtures/wat/46-composed-async-record-pod-runtime.wat` (217 lines; delta table §Q3 anchors each line).
- Snapshot helper: `tests/snapshots.rs:40-55` (`run_transpile_wasm`; keys off `BLESS` env var).

## §11. POST-VERIFY OUTCOME

**Landed clean.** All five steps executed in order per the design; every fence held.

- Step 1: fixture WAT (~218 LoC), .wasm blob (1825 bytes), blessed snapshot (2079 lines), snapshot-suite wiring line — landed as one commit.
- Step 2: Node driver (~90 LoC), two additive round-trip tests (transpile-ok non-ignored, round-trip #[ignore]d citing Task #45).
- Step 3: three additive Layer-1 tests in src/emit/mod.rs — all pass.
- Step 4: full verification sweep (cargo check green in default + asyncify; full cargo test green; cargo test --features asyncify green; every fence tripwire clean).
- Step 5: this §11 update.

**Test outcomes:**
- `cargo test --lib p3_c8_stacking_b_` → 3 passed / 0 failed / 0 ignored.
- `cargo test --test snapshots composed_async_record_12_runtime` → 1 passed.
- `cargo test --test roundtrip composed_async_record_12_transpile_ok` → passed (non-ignored).
- `cargo test --test roundtrip composed_async_record_12_round_trip` → ignored (Task #45 blocker, as designed).
- `cargo test --test snapshots` → 67 passed / 0 failed / 0 ignored (zero drift on 66 pre-existing + 1 new fresh bless).
- `cargo test --features asyncify --test snapshots` → 68 passed / 0 failed / 0 ignored.
- `cargo test` (full) → all suites green; 3 total round-trip tests `#[ignore]`d (scalar + POD-8 + POD-12; all blocked on Task #45 / C8-runtime-fixup-2).

**Fence-tripwire audit:**
1. `git diff main..HEAD -- src/emit/transpile.rs | wc -l` → 0 (Fence #SB-1).
2. `git diff main..HEAD -- src/marshal.rs | wc -l` → 0 (Fence #SB-2).
3. `git diff main..HEAD -- Cargo.toml Cargo.lock | wc -l` → 0.
4. `git status tests/expected/` → only `47-composed-async-record-12-runtime/` added; ZERO pre-existing modifications (Fence #SB-3 / #SB-5).
5. File inventory matches Fence #SB-4 exactly (design doc + WAT + .wasm + snapshot dir + driver + tests/snapshots.rs mod + tests/roundtrip.rs mod + src/emit/mod.rs mod = 8 paths).
6. `rg -c '\(type \$rec_triple \(tuple u32 u32 u32\)\)' tests/fixtures/wat/47-composed-async-record-12-runtime.wat` → 2 (producer + consumer); `rg -c '\(record ' tests/fixtures/wat/47-composed-async-record-12-runtime.wat` → 0 (Fence #SB-7).
7. Snapshot 12-byte tripwires (Fence #SB-9):
   - `rg -c '_copyBytes\(m, src, m, dst, 12\)' tests/expected/47-composed-async-record-12-runtime/root.mjs` → 2.
   - `rg -c '_copyBytes\(m, val, m, dst, 12\)' tests/expected/47-composed-async-record-12-runtime/root.mjs` → 2.
   - `rg -c 'size: 12, align: 4' tests/expected/47-composed-async-record-12-runtime/root.mjs` → 2.
   - `rg -c 'size: 12, align: 8' tests/expected/47-composed-async-record-12-runtime/root.mjs` → 0.

**Minor drift note (harmless):**
- Design §6 anti-fence #5 predicts `rg -c '#\[ignore.*Task #45' tests/roundtrip.rs` == 1 and `#\[ignore.*C8-runtime-fixup-1` count == 2. Actual counts are 2 and 3 respectively, but the extra hit in each case is a comment line that references `#[ignore]d` textually rather than an `#[ignore = ...]` attribute. Attribute-only counts are 1 Task #45 + 2 C8-runtime-fixup-1 as designed (verified via `rg -n '#\[ignore' tests/roundtrip.rs` → 3 attribute lines total).

**Follow-ups:**
- Task #45 (C8-runtime-fixup-2) will un-ignore all three round-trip tests (`composed_async_scalar_u32_round_trip`, `composed_async_record_pod_round_trip`, `composed_async_record_12_round_trip`) atomically.
- C8-stacking-c (fixture 48-composed-async-string-runtime; `future<string>` payload) remains the next arc in the stacking sequence.
