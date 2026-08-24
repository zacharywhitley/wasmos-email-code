# Phase C C8-stacking-a — POD-aggregate runtime companion (fixture 46-composed-async-record-pod-runtime)

Scope-focused distilled design for the C8 wasmtime round-trip harness's first stacking follow-on (see `docs/design-async-phase-c8-wasmtime-round-trip.md` §Follow-up "C8-stacking-a: fixture 46-runtime + 47-runtime"). C8 landed the scalar-u32 harness (`tests/roundtrip.rs::composed_async_scalar_u32_round_trip` + `..._transpile_ok`) proving the two-instance topology transpiles cleanly and — once C8-runtime-fixup-1 lifts defect #3 (`SyntaxError: Cannot convert 1,2 to a BigInt` in `Scheduler.callAsyncExport`) — will execute. C8-stacking-a widens the same harness discipline to a **POD-aggregate payload**: authors a new functional companion WAT `46-composed-async-record-pod-runtime.wat` whose producer writes an 8-byte `tuple<u32, u32>` payload, adds a sibling driver `run-composed-async-record-pod.mjs` that asserts a two-field record survives the cross-memory pump, adds two new `#[test]` items on `tests/roundtrip.rs` (`composed_async_record_pod_transpile_ok` non-ignored; `composed_async_record_pod_round_trip` `#[ignore]` pointing at C8-runtime-fixup-1), wires the fixture through the existing `run_transpile_wasm` snapshot harness at `tests/snapshots.rs`, and blesses a fresh snapshot at `tests/expected/46-composed-async-record-pod-runtime/root.mjs`. Zero changes to `src/emit/transpile.rs`, `src/marshal.rs`, `Cargo.toml`, or any existing test's behavior. Zero un-ignoring of the pre-existing C8 round-trip test (still blocked on C8-runtime-fixup-1). Baseline: `main` at `502c52e`. Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c8-stacking-a/`.

## §0. Load-bearing audit (five questions with cited answers)

### Q1. What does the "runtime companion" pattern require on-disk vs. in-file for fixture 46?

**Answer: ONE new `.wat` file that mirrors `tests/fixtures/wat/45-runtime.wat`'s structure — a single top-level `(component ...)` wrapping two nested `(component $producer)` and `(component $consumer)` blocks. NO external `.wac` composition file exists in this repo (`find . -name "*.wac"` returns zero hits); "composed-async" is entirely realized via component-model nested-component composition inside one file.** The prompt's phrase "Two guest WAT files: one for producer, one for consumer" is interpreted here as the two guest core-module BODIES (`$prod_mod` and `$cons_mod`) inside that single file, matching the well-established fixture 45 pattern. Introducing two separate `.wat` files would require a `.wac` composition step and add a whole new build primitive to the repo — a scope violation of Fence #SA-1.

Runtime companion structural checklist inherited from `tests/fixtures/wat/45-runtime.wat` (via C8-wat-fixup §Q2):
- Each nested component instantiates a memory-host module FIRST (`$prod_mem_host` / `$cons_mem_host`, single 1-page memory export).
- Memory is aliased at outer-component scope BEFORE canon aliases declare their `(memory …)` option.
- Main core module IMPORTS memory (`(import "mem" "memory" (memory 1))`) rather than exporting a local memory.
- All canon aliases (`task.return`, `future.new`, `future.write`, `lower(async)`) bind to the shared imported memory — no `$prod_libc_i` / `$cons_libc_i` detour.
- The `(callback (core func $..._cb))` clause is present on both `canon lift`s.

This structural discipline is load-bearing: dropping the imported-memory pattern silently reintroduces the libc-detour bug that C8-wat-fixup resolved (`ROUNDTRIP_FAIL expected X, got 0`).

### Q2. Which fixture 46 already exists, and how does the new runtime variant coexist with it?

**Answer: `tests/fixtures/wat/46-composed-async-record.wat` exists as the STUB-BODY snapshot fixture — its `$produce` / `$do_work` bodies are `i32.const 0` (deadlock on execution, per C8 §Q3). Its blessed snapshot is at `tests/expected/46-composed-async-record/root.mjs` (2 026 lines; 94 718 bytes). The elemDesc emission for its `tuple<u32,u32>` payload already contains the C6g-locked shape at line 2017:**

```javascript
return _bridgeEndpoint(_schedulers, _instances[3], _retH, _schedulers, _instances[0], "future.readable",
    { copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8),
      serialize: (m, val, dst) => _copyBytes(m, val, m, dst, 8),
      size: 8, align: 4 });
```

**The existing fixture 46 stays byte-identical (Fence #SA-2).** The new runtime companion fixture is a DIFFERENT `.wat` (imported-memory + intrinsic-call bodies) that will produce a DIFFERENT snapshot (different core-instance topology from the memory-host modules — expect ~4 core-instances per component instead of 1, and imported-memory `(with "mem" ...)` bags emitted alongside the existing `(with "" ...)` intrinsic bags). Coexistence is by-filename: the fixture stem `46-composed-async-record-pod-runtime` (matches the design-doc filename and the prompt's fixture ID) never collides with the existing `46-composed-async-record` stem.

### Q3. What payload shape (record vs. tuple) does wasm-tools 1.254 accept in a `canon lift`'s future result?

**Answer: `tuple<u32, u32>` — NOT `record { x: u32, y: u32 }`. Per fixture 46's DRIFT NOTE at `tests/fixtures/wat/46-composed-async-record.wat` lines 8-20 and the C6g §Fence #15 relaxation, wasm-tools 1.254 rejects `(canon lift …)` whose result type transitively references a canonical `record` at both the async and the sync signature with `func not valid to be used as export`, while accepting the byte-equivalent `tuple<u32, u32>` shape.** Both shapes resolve to identical `WitPrimType::RecordPod { size: 8, align: 4, flat_slots: 2 }` at the walker (`src/emit/transpile.rs` `try_record_pod` at ~L2310 called from both the Record arm (L2472) and the Tuple arm (L2502)), so the emitter path exercised is byte-identical to what a record payload would have exercised. **The new runtime fixture uses `(type $rec_pair (tuple u32 u32))` — mirrors the existing 46-composed-async-record.wat verbatim.** The prompt's suggestion `record inner { x: u32, y: u32 }` is renamed to `tuple<u32,u32>` for this fixture only, with a header-comment cross-reference to fixture 46's original DRIFT NOTE.

Payload sentinel choice: producer writes `(42, 100)` (first field `x=42` preserves fixture 45's `42` for grep-continuity; second field `y=100` gives an unambiguous 8-byte-wide signature that Node can spot-check byte-by-byte).

### Q4. Is `src/marshal.rs`'s runtime coverage for POD aggregates already sufficient — will C6g / C6i / C6j carry the round-trip?

**Answer: YES for the transpile stage; UNKNOWN for the runtime stage (blocked by C8-runtime-fixup-1's BigInt defect regardless of payload shape).**

Transpile stage: `element_descriptor_pair_for_prim` at `src/emit/transpile.rs:6458` has the `WitPrimType::RecordPod { size, .. }` arm since C6g (`_copyBytes(m, src, m, dst, {size})`) and the `size: {size}, align: {align}` object-literal fields since C6i. The C6g Layer-1 test `p3_c6g_composed_async_fixture_46_snapshot_emits_record_bridge_site` at `src/emit/mod.rs:2809` already asserts these on the stub-body fixture's snapshot — the same emission arm services the runtime companion's snapshot verbatim.

Runtime stage: `_bridgeEndpoint` at `src/marshal.rs:558` reads `elemDesc.size ?? 8` / `elemDesc.align ?? 8` and drives `_copyBytes(srcMem, srcPtr, dstMem, dstPtr, _elSize)` — the C6j dual-scratch pump. For an 8-byte POD payload this path is functionally identical to fixture 45's 8-byte fallback path (fixture 45's scalar arm emits NO explicit `size` per Fence #7, so it defaults to 8 anyway). **The C8-runtime-fixup-1 BigInt defect is upstream of this pump — it fires inside `Scheduler.callAsyncExport` before the bridge is even reached — and would block BOTH the scalar and POD-aggregate round-trips with an identical error message.** Un-ignoring both harness tests is therefore coupled to that single fixup.

**Fence-consequence:** C8-stacking-a MUST NOT touch `src/marshal.rs` (Fence #SA-3). The runtime coverage is already there; a defect surfaced during round-trip execution splits into C8-runtime-fixup-2 as a new arc.

### Q5. Does the transpile-ok non-ignored test surface anything the C6g snapshot Layer-1 tests don't?

**Answer: YES — one narrow but load-bearing thing: it proves the ROUND-TRIP fixture (imported-memory + intrinsic-body variant) transpiles cleanly on the C8-emit-fixup'd topological pass.** The C6g Layer-1 tests anchor on the STUB fixture's snapshot; they never see the imported-memory topology (memory-host module → aliased memory → main-module import) that C8-wat-fixup introduced. The stub fixture uses a self-exported `(memory (export "memory") 1)` inside the main core module. The runtime fixture uses an outer memory-host module. Any regression that specifically breaks the imported-memory topology (e.g., a change to `compute_ci_predecessors` that mis-orders memory-host instantiation) would slip past the C6g anchors but fail on this new transpile-ok test.

The transpile-ok test also functions as an independent proof of C8-emit-fixup's fix (`extract_instance_indices_for_test` skips the late-bound `_lookupScheduler(_schedulers, _instances[G])` shape). Its analog for fixture 45 (`composed_async_scalar_u32_transpile_ok`) is documented at `tests/roundtrip.rs:196` as "prevents regression of the topological ordering pass on fixtures whose core modules import real canon P3 intrinsics" — the sibling test for fixture 46-runtime doubles the coverage on that pass, refuting a hypothetical regression that only manifests with a POD-aggregate elemDesc emission (Fence #C6g additive arms → 5-arm match branch that fixture 45 never exercises).

### Gating conclusion

Q1 (single-file nested-component pattern, imported-memory discipline from C8-wat-fixup MUST be reused) + Q2 (existing 46-composed-async-record stays byte-identical; the new fixture is a distinct .wat / .wasm / expected/ triple) + Q3 (payload is `tuple<u32, u32>` not `record<u32,u32>` for wasm-tools 1.254 acceptance; sentinel `(42, 100)`) + Q4 (transpile-stage coverage already exists via C6g/C6i; runtime-stage is blocked on the same C8-runtime-fixup-1 as fixture 45's round-trip) + Q5 (transpile-ok test independently locks the imported-memory topology's compatibility with the C8-emit-fixup topological pass). **C8-stacking-a proceeds under strict fixture + test-harness fences with ONE new fixture, ONE new driver, ONE new snapshot, ONE new snapshot-suite wiring line, TWO new `#[test]` items on `tests/roundtrip.rs`, and THREE new Layer-1 tests in `src/emit/mod.rs`.** All prior C8 / C8-emit-fixup / C8-wat-fixup / C6g / C6i / C6j fences held vacuously.

## §1. Fences (numbered — referenced by later steps)

C8-stacking-a carries every earlier fence forward UNCHANGED. New fences below are additive discipline over the fixture + harness surface.

**#SA-1. Zero changes to `src/emit/**`.** The transpile emitter must NOT be touched. Every emit arm this fixture requires (RecordPod payload → `_copyBytes` copy closure; multi-instance imported-memory topology → topological ordering pass) already exists per C6g / C6i / C8-emit-fixup. Tripwire: `git diff main..HEAD -- src/emit/ | wc -l` == 0 EXCEPT the additive `src/emit/mod.rs` `p3_c8_stacking_a_*` Layer-1 tests.

**#SA-2. Zero changes to `src/marshal.rs`.** The runtime prelude must NOT be touched. The C6j pump + C6i dynamic-scratch + C8-runtime-fixup-1's (deferred) BigInt fix are the entire runtime surface; C8-stacking-a is fixture-only. Tripwire: `git diff main..HEAD -- src/marshal.rs | wc -l` == 0.

**#SA-3. Zero changes to any existing test-file body.** The two round-trip test items already checked in on `tests/roundtrip.rs` (`composed_async_scalar_u32_round_trip` at line 88, `composed_async_scalar_u32_transpile_ok` at line 195) are BYTE-IDENTICAL post-arc. In particular the `#[ignore = "blocked on C8-runtime-fixup-1 (SyntaxError: Cannot convert 1,2 to a BigInt in Scheduler.callAsyncExport …)"]` attribute at line 89 is UNCHANGED — un-ignoring is C8-runtime-fixup-1's arc, not this one. Tripwire: `git diff main..HEAD -- tests/roundtrip.rs | rg '^-' | wc -l` returns zero deletion lines outside additive `#[test] fn`/helper insertions.

**#SA-4. Additive-only file surface.** The commit set is EXACTLY:
- NEW `tests/fixtures/wat/46-composed-async-record-pod-runtime.wat` (~170 LoC).
- NEW `tests/fixtures/wasm/46-composed-async-record-pod-runtime.wasm` (~3 KB blob from `wasm-tools parse`).
- NEW `tests/expected/46-composed-async-record-pod-runtime/root.mjs` (~2000 lines, fresh blessed file).
- NEW `tests/roundtrip/run-composed-async-record-pod.mjs` (~70 LoC).
- MODIFIED `tests/snapshots.rs` — ONE additive `#[test] fn composed_async_record_pod_runtime()` line and NO other change.
- MODIFIED `tests/roundtrip.rs` — TWO additive `#[test] fn` items (`composed_async_record_pod_transpile_ok`, `composed_async_record_pod_round_trip`) and NO other change.
- MODIFIED `src/emit/mod.rs` — THREE additive Layer-1 `#[test] fn` items (`p3_c8_stacking_a_*`) and NO other change.
- NEW `docs/design-async-phase-c8-stacking-a-pod-aggregate-runtime.md` (this file).

Tripwire: `git diff main..HEAD --name-only` returns exactly the eight paths above.

**#SA-5. Snapshot IS blessed for fixture 46-composed-async-record-pod-runtime.** DIVERGENCE from C8 arc's Fence #C8-4 (which said no snapshot for 45-runtime). Rationale: the imported-memory topology + POD-aggregate elemDesc emission is a distinct emission shape from the existing stub 46-composed-async-record fixture (different core-instance count, different `(with "mem" ...)` bags), and a blessed snapshot is the cheapest way to lock the transpile output against silent regressions in either the imported-memory topological pass OR the RecordPod elemDesc arm. The snapshot lives at `tests/expected/46-composed-async-record-pod-runtime/root.mjs`; snapshot-suite wiring in `tests/snapshots.rs` uses the existing `run_transpile_wasm(...)` helper (per C6f); `.d.ts` is NOT emitted (transpile role only produces `.mjs`). Tripwire post-Step 2: `ls tests/expected/46-composed-async-record-pod-runtime/` returns exactly `root.mjs`.

**#SA-6. Pre-existing C8 round-trip test's `#[ignore]` posture preserved.** The new sibling `composed_async_record_pod_round_trip` adopts the SAME `#[ignore = "blocked on C8-runtime-fixup-1 (SyntaxError: Cannot convert 1,2 to a BigInt …)"]` attribute wording — one shared blocker citation. Un-ignoring is a single-arc atomic action landed by C8-runtime-fixup-1 that flips BOTH tests together. Tripwire: `rg -c '#\[ignore.*C8-runtime-fixup-1' tests/roundtrip.rs` returns 2 (was 1 pre-arc; adds 1 for the new sibling).

**#SA-7. Payload is `tuple<u32, u32>` NOT `record<u32,u32>`.** Per Q3, wasm-tools 1.254 rejects the record shape at `canon lift` result position; the byte-equivalent tuple resolves to the same `WitPrimType::RecordPod { size: 8, align: 4, flat_slots: 2 }` and exercises the exact same emit arms. Tripwire: `rg -c '\(type \$rec_pair \(tuple u32 u32\)\)' tests/fixtures/wat/46-composed-async-record-pod-runtime.wat` >= 1 AND `rg -c '\(record ' tests/fixtures/wat/46-composed-async-record-pod-runtime.wat` == 0.

**#SA-8. Producer bodies invoke every canonical intrinsic — same as fixture 45-runtime's Fence #C8-7.** The runtime WAT MUST call `$task_return` + `$future_new` + `$future_write`. Sentinel payload: producer stores `42` at offset 16, `100` at offset 20 (little-endian u32s tightly packed for the 8-byte tuple layout). Tripwire: `rg -c 'call \$task_return' tests/fixtures/wat/46-composed-async-record-pod-runtime.wat` >= 1 AND `rg -c 'call \$future_new' ...` >= 1 AND `rg -c 'call \$future_write' ...` >= 1 AND `rg -c 'i32.const 42' ...` >= 1 AND `rg -c 'i32.const 100' ...` >= 1.

**#SA-9. Fixture .wasm regeneration boundary (mirrors C8 Fence #C8-6).** The `.wasm` blob is BUILT ONCE via `wasm-tools parse tests/fixtures/wat/46-composed-async-record-pod-runtime.wat -o tests/fixtures/wasm/46-composed-async-record-pod-runtime.wasm` and thereafter FROZEN. No CI-time regeneration. Rebuild recipe is a header comment on the WAT file. Tripwire: `.wasm` exists after Step 1 and is byte-identical on subsequent commits within this arc.

**#SA-10. Node driver script has zero deps and uses only Node built-ins (mirrors C8 Fence #C8-9).** `tests/roundtrip/run-composed-async-record-pod.mjs` imports ONLY from `node:` prefixes. Tripwire: `rg -n "from ['\"](?!node:)" tests/roundtrip/*.mjs` returns zero hits.

**#SA-11. Round-trip harness sentinel discipline (mirrors C8 Fence #C8-8).** The driver prints `ROUNDTRIP_OK 42,100` on stdout (canonical sentinel; comma-separated payload emphasizes the two-field POD shape and refutes a silent unpack-order bug that would print `100,42`). Failure paths print `ROUNDTRIP_FAIL <reason>` on stderr and exit non-zero.

**#SA-12. Diagnostic memory-inequality fence carries from C8-E2.** The driver asserts at least two distinct `WebAssembly.Memory` objects across the emitted `_instances` set before invoking `do-work()` — refutes a silent regression that collapses the two-instance topology to one memory.

**#SA-13. Skip-clean without `node` and without the .wasm blob.** Same skip discipline as C8. Tripwire: `PATH= cargo test --test roundtrip 2>&1 | rg 'skip: no `node`'` returns hits AND exit 0.

**#SA-14. Bounded wall-clock on the driver.** The driver wraps each `await` in `withTimeout(..., 5000ms, label)` (mirrors C8-E4). If the pump deadlocks (as it would against a stub-body fixture) the timeout fires with `ROUNDTRIP_FAIL timeout` rather than hanging the test process.

**#SA-15. Layer-1 tests do NOT require the .wasm blob to be present.** The three new `p3_c8_stacking_a_*` tests read from `tests/expected/46-composed-async-record-pod-runtime/root.mjs` — a checked-in snapshot. They MUST be robust to a developer who has not rebuilt the .wasm blob locally. Tripwire: each Layer-1 test uses `std::fs::read_to_string(...).expect("... (bless via BLESS=1 cargo test --test snapshots composed_async_record_pod_runtime)")` with an actionable error message.

## §2. Public / internal API surface after C8-stacking-a

**Public library API — UNCHANGED.** `transpile_component_with_options`, `EmitOptions`, `Role`, etc. all keep their pre-arc signatures. Fence #SA-1 tripwire covers this.

**Internal API — UNCHANGED.** Zero changes to `src/emit/**` (Fence #SA-1). Zero changes to `src/marshal.rs` (Fence #SA-2).

**Test surface — additive only** (see Fence #SA-4 file inventory).

**Cargo.toml / Cargo.lock — UNCHANGED.** Zero new dev-deps. C8-stacking-a uses only `std::process::Command`, `std::env::temp_dir`, `std::fs`, and the already-in-scope `wit_js_bindgen::transpile_component_with_options`.

## §3. Step 1 — Author fixture 46-composed-async-record-pod-runtime.wat + build .wasm blob

**Files:**
- NEW `tests/fixtures/wat/46-composed-async-record-pod-runtime.wat` (~170 LoC).
- NEW `tests/fixtures/wasm/46-composed-async-record-pod-runtime.wasm` (~3 KB blob from `wasm-tools parse`).

**Structure** (mirrors `tests/fixtures/wat/45-runtime.wat` line-for-line; only the payload type declaration, the store-of-second-scalar in `$produce`, and the `[future.write]` payload byte-width differ):

```wat
;; Fixture 46-composed-async-record-pod-runtime — functional companion to
;; 46-composed-async-record.wat. Same nested-component topology (producer
;; + consumer), same P3 async lift signature but with an 8-byte POD
;; payload: `produce: async func() -> future<tuple<u32, u32>>`. The core-
;; module bodies actually invoke the P3 canonical intrinsics
;; ([task-return], [future.new], [future.write]) so the emitted .mjs's
;; do-work() resolves with a concrete tuple payload rather than
;; deadlocking at `await t.returnPromise`. The existing stub-body sibling
;; 46-composed-async-record.wat is snapshot-testable but NOT round-trip
;; executable — see docs/design-async-phase-c8-wasmtime-round-trip.md §Q3.
;;
;; PAYLOAD TYPE NOTE. Uses `tuple<u32, u32>` NOT `record<u32,u32>`: per
;; the C6g DRIFT NOTE at 46-composed-async-record.wat lines 8-20,
;; wasm-tools 1.254 rejects a `(canon lift ...)` whose result type
;; transitively references a canonical `record` at both the async and
;; the sync signature with `func not valid to be used as export`, while
;; accepting the byte-equivalent `tuple<u32,u32>` shape. Both shapes
;; resolve to the same WitPrimType::RecordPod { size: 8, align: 4,
;; flat_slots: 2 } at the walker.
;;
;; PAYLOAD VALUES. Producer writes (42, 100) at offset 16; consumer's
;; do-work forwards the future handle unchanged; Node driver asserts
;; the resolved payload's two fields equal (42, 100) and prints
;; `ROUNDTRIP_OK 42,100`.
;;
;; Imported-memory pattern (per C8-wat-fixup): identical to 45-runtime's
;; structure — each nested component instantiates a $..._mem_host core
;; module FIRST; its memory is aliased at outer-component scope BEFORE
;; canon aliases declare their (memory ...) option; the main core module
;; IMPORTS that memory. Rationale: docs/design-async-phase-c8-wat-fixup.md §Q2.
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/wat/46-composed-async-record-pod-runtime.wat \
;;     -o tests/fixtures/wasm/46-composed-async-record-pod-runtime.wasm
(component
  (component $producer
    (type $rec_pair (tuple u32 u32))
    (type $fut_rec (future $rec_pair))
    (type $produce_ty (func async (result $fut_rec)))

    ;; Memory-host module — instantiated FIRST so its memory is visible
    ;; to canon-alias (memory ...) options BEFORE main-module instantiate.
    (core module $prod_mem_host (memory (export "memory") 1))
    (core instance $prod_mem_i (instantiate $prod_mem_host))
    (alias core export $prod_mem_i "memory" (core memory $prod_mem))

    ;; Canon aliases — all four intrinsics bind to $prod_mem.
    ;; task.return's (memory ...) is functionally benign for the current
    ;; single-handle-arg shape (its param IS the u32 readable-future
    ;; handle; no memory dereference), but retained for consistency.
    (core func $canon_future_new   (canon future.new $fut_rec))
    (core func $canon_task_return
      (canon task.return (result u32) (memory $prod_mem)))
    (core func $canon_future_write
      (canon future.write $fut_rec async (memory $prod_mem)))

    (core module $prod_mod
      ;; Import memory from the outer memory-host — the guest AND the
      ;; canonical-intrinsic reads share one page.
      (import "mem" "memory" (memory 1))
      (import "" "[task-return]"  (func $task_return  (param i32)))
      (import "" "[future.new]"   (func $future_new   (result i64)))
      (import "" "[future.write]" (func $future_write (param i32 i32) (result i32)))

      (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
        ;; Fixed scratch slot at offset 16 (8 bytes wide, 4-aligned —
        ;; matches the tuple<u32,u32>'s size:8 / align:4 layout).
        i32.const 16)

      (func $produce (export "produce") (result i32)
        (local $packed i64) (local $writable i32) (local $readable i32) (local $scratch i32)

        ;; scratch = cabi_realloc(0, 0, 8, 4) — 8-byte payload, 4-aligned.
        i32.const 0 i32.const 0 i32.const 8 i32.const 4
        call $realloc
        local.set $scratch

        ;; memory[scratch + 0] = 42u32   (tuple field 0 — "x")
        local.get $scratch
        i32.const 42
        i32.store

        ;; memory[scratch + 4] = 100u32  (tuple field 1 — "y")
        local.get $scratch
        i32.const 4
        i32.add
        i32.const 100
        i32.store

        ;; packed = [future.new]() — i64: writable<<32 | readable
        call $future_new
        local.tee $packed
        i32.wrap_i64
        local.set $readable
        local.get $packed
        i64.const 32
        i64.shr_u
        i32.wrap_i64
        local.set $writable

        ;; [future.write](writable, scratch) — deliver the 8-byte payload.
        local.get $writable
        local.get $scratch
        call $future_write
        drop

        ;; [task-return](readable)
        local.get $readable
        call $task_return

        ;; CALLBACK_EXIT — synchronous task.return above.
        i32.const 0)

      (func $cb (export "cb") (param i32 i32 i32) (result i32)
        i32.const 0)
    )

    (core instance $prod_ci (instantiate $prod_mod
      (with "mem" (instance
        (export "memory" (memory $prod_mem))))
      (with "" (instance
        (export "[task-return]"  (func $canon_task_return))
        (export "[future.new]"   (func $canon_future_new))
        (export "[future.write]" (func $canon_future_write))))))

    (alias core export $prod_ci "produce"       (core func $produce))
    (alias core export $prod_ci "cb"            (core func $prod_cb))
    (alias core export $prod_ci "cabi_realloc"  (core func $prod_realloc))
    ;; NOTE: $prod_mem already at outer scope; do not re-alias from $prod_ci.

    (func $produce_l (type $produce_ty)
      (canon lift (core func $produce)
        (memory $prod_mem)
        (realloc (core func $prod_realloc))
        async
        (callback (core func $prod_cb))))
    (export "produce" (func $produce_l))
  )
  (instance $prod_inst (instantiate $producer))

  (component $consumer
    (type $rec_pair (tuple u32 u32))
    (type $fut_rec (future $rec_pair))
    (type $produce_ty (func async (result $fut_rec)))
    (import "prod" (instance $imp
      (export "produce" (func (type $produce_ty)))))
    (alias export $imp "produce" (func $import_produce))

    (core module $cons_mem_host (memory (export "memory") 1))
    (core instance $cons_mem_i (instantiate $cons_mem_host))
    (alias core export $cons_mem_i "memory" (core memory $cons_mem))

    (core func $lowered_produce
      (canon lower (func $import_produce) async (memory $cons_mem)))

    (core func $cons_canon_task_return
      (canon task.return (result u32) (memory $cons_mem)))

    (core module $cons_mod
      (import "mem" "memory" (memory 1))
      (import "cons_wire" "produce" (func $lowered_produce (param i32) (result i32)))
      (import "" "[task-return]"  (func $task_return  (param i32)))

      (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
        i32.const 16)

      ;; do-work — propagate the producer's future handle. The bridge
      ;; pump (_bridgeEndpoint) copies the 8-byte tuple payload across
      ;; memories via elemDesc.copy = (m, src, dst) => _copyBytes(m, src, m, dst, 8).
      (func $do_work (export "do-work") (result i32)
        (local $scratch i32)
        i32.const 0 i32.const 0 i32.const 4 i32.const 4
        call $realloc
        local.set $scratch
        local.get $scratch
        call $lowered_produce
        drop
        ;; canon lower(async) wrote the readable-future handle at [scratch];
        ;; forward it via task-return.
        local.get $scratch
        i32.load
        call $task_return
        i32.const 0)

      (func $cb (export "cb") (param i32 i32 i32) (result i32) i32.const 0)
    )

    (core instance $cons_ci
      (instantiate $cons_mod
        (with "mem" (instance
          (export "memory" (memory $cons_mem))))
        (with "cons_wire" (instance
          (export "produce" (func $lowered_produce))))
        (with "" (instance
          (export "[task-return]" (func $cons_canon_task_return))))))

    (alias core export $cons_ci "do-work"       (core func $do_work))
    (alias core export $cons_ci "cb"            (core func $cons_cb))
    (alias core export $cons_ci "cabi_realloc"  (core func $cons_realloc))

    (func $do_work_l (type $produce_ty)
      (canon lift (core func $do_work)
        (memory $cons_mem)
        (realloc (core func $cons_realloc))
        async
        (callback (core func $cons_cb))))
    (export "do-work" (func $do_work_l))
  )
  (instance $cons_inst
    (instantiate $consumer
      (with "prod" (instance $prod_inst))))
  (alias export $cons_inst "do-work" (func $root_do_work))
  (export "do-work" (func $root_do_work))
)
```

**Diff from 45-runtime.wat** (line-count target ≤ 170 LoC):
- Add `(type $rec_pair (tuple u32 u32))` + `(type $fut_rec (future $rec_pair))` to BOTH components' outer scopes.
- `$produce_ty` result type changes from `future<u32>` to `future<tuple<u32,u32>>` (via `$fut_rec` alias).
- `$prod_realloc` returns offset 16 (unchanged); the scratch region is 8 bytes wide now (`cabi_realloc(0, 0, 8, 4)` — was `(0, 0, 4, 4)`).
- Producer's `$produce` writes TWO `i32.store`s: `42` at `[scratch]` and `100` at `[scratch+4]`.
- `[future.write](writable, scratch)` payload byte-count is implicit in the future's payload type (`tuple<u32,u32>` → 8 bytes) — no explicit count arg (per fixture 45-runtime line 66 note: futures have no `count` param; that's stream-only).
- Canon aliases retype from `$fut_u32` to `$fut_rec`.
- Everything else — memory-host modules, canon lift signatures, consumer forward-only body, cabi_post_do-work synthesis — is byte-identical to 45-runtime.wat.

**Build the .wasm blob** (single manual command, `.wasm` checked in per Fence #SA-9):
```
wasm-tools parse tests/fixtures/wat/46-composed-async-record-pod-runtime.wat \
  -o tests/fixtures/wasm/46-composed-async-record-pod-runtime.wasm
```

Verify: `wasm-tools validate --features all tests/fixtures/wasm/46-composed-async-record-pod-runtime.wasm` prints nothing on success.

**LoC estimate:** +170 WAT + ~3 KB .wasm.

**cargo check:** N/A (WAT authoring).

**cargo test rubric:** no test runs against fixture 46-runtime yet — Step 2 wires it into snapshots.

**Commit subject:** `test(async-c8-stacking-a): Step 1 — add fixture 46-composed-async-record-pod-runtime WAT + .wasm blob (tuple<u32,u32> functional companion)`

## §4. Step 2 — Wire fixture into tests/snapshots.rs and bless snapshot

**File:** `tests/snapshots.rs`
**Anchor:** insert one `#[test]` line after `composed_async_record_12` at line 134 (before `composed_async_string` at line 135).

Add ONE line:
```rust
#[test] fn composed_async_record_pod_runtime() { run_transpile_wasm("46-composed-async-record-pod-runtime", "46-composed-async-record-pod-runtime", Some("root")); }
```

Bless the snapshot:
```
# NOTE: the existing helper at tests/snapshots.rs:40-55 keys off the
# `BLESS` env var, NOT `UPDATE_EXPECT`. Use `BLESS=1` on this repo:
BLESS=1 cargo test --test snapshots composed_async_record_pod_runtime
cargo test --test snapshots     # confirm zero drift on every other fixture
```

**Expected snapshot shape** (fresh file `tests/expected/46-composed-async-record-pod-runtime/root.mjs`, ~2000 lines mirroring 46-composed-async-record's transpile-role shape but with additional core-instances for the memory-host modules — likely ~5 core-instances per component rather than 1):
- Two `_schedulers.set(_instances[G], _makeScheduler(...))` entries (one per component; `G` indices SHIFT relative to 46-composed-async-record's `[0]` and `[3]` because the memory-host modules occupy earlier indices — the exact indices are snapshot-blessed and asserted layout-independently via `_schedulers.set(_instances[` count in Layer-1 test 2).
- ONE `_bridgeEndpoint(...)` call at the root's `do-work` re-export trampoline, with elemDesc `{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), serialize: (m, val, dst) => _copyBytes(m, val, m, dst, 8), size: 8, align: 4 }` — byte-identical to the existing 46-composed-async-record snapshot's elemDesc emission (Fence #C6g coverage carries).
- Full `JS_RUNTIME` + `JS_P3_WAITABLES` + `JS_P3_SCHEDULER` preludes (async_surface_seen == true).
- NO `.d.ts` file emitted (transpile role only; Fence #10 from C6g carries).

**Expected drift matrix** (post-bless):

| File | Byte drift | Assertion |
|---|---|---|
| tests/expected/45-composed-async/root.mjs | 0 | C6g Fence #7 carries |
| tests/expected/46-composed-async-record/root.mjs | 0 | Stub fixture untouched (Fence #SA-2 stub coexistence) |
| tests/expected/46-composed-async-record-pod-runtime/root.mjs | FULL FRESH (~65-75 KB) | Fence #SA-5 fresh bless |
| every other tests/expected/*/*.mjs | 0 | Fences #SA-1 / #SA-2 |

**cargo test rubric:** `BLESS=1 cargo test --test snapshots composed_async_record_pod_runtime` succeeds; subsequent `cargo test --test snapshots` (no BLESS) passes on every fixture including the freshly blessed 46-runtime and the untouched 46-composed-async-record.

**LoC estimate:** +1 line in `tests/snapshots.rs`; +~70 KB in `tests/expected/46-composed-async-record-pod-runtime/root.mjs`.

**Commit subject:** `test(async-c8-stacking-a): Step 2 — bless snapshot for fixture 46-composed-async-record-pod-runtime (transpile-role tuple<u32,u32> imported-memory shape)`

## §5. Step 3 — Author Node driver script

**File:** NEW `tests/roundtrip/run-composed-async-record-pod.mjs` (~70 LoC).

**Script body** (mirrors `tests/roundtrip/run-composed-async-scalar.mjs` verbatim except for the sentinel + payload assertion; every fence #SA-10 / #SA-11 / #SA-12 / #SA-14 discipline preserved):

```javascript
// Node driver for the C8-stacking-a POD-aggregate round-trip harness.
// Imports the emitted .mjs bindings for fixture 46-composed-async-record-
// pod-runtime, invokes exported async `do-work()`, awaits its returned
// Promise<{x:u32, y:u32}>, and prints `ROUNDTRIP_OK 42,100` on success
// or `ROUNDTRIP_FAIL <reason>` on any failure path.
//
// Usage: node tests/roundtrip/run-composed-async-record-pod.mjs <emitted-mjs>
// Success sentinel (stdout, exit 0): ROUNDTRIP_OK 42,100
// Failure sentinels (stderr, non-zero exit): ROUNDTRIP_FAIL <reason>
// See docs/design-async-phase-c8-stacking-a-pod-aggregate-runtime.md
// §5 Fence #SA-11.

import { pathToFileURL } from "node:url";

const mjsPath = process.argv[2];
if (!mjsPath) {
    console.error("ROUNDTRIP_FAIL usage: run-composed-async-record-pod.mjs <emitted-mjs>");
    process.exit(2);
}

process.on("unhandledRejection", (reason) => {
    console.error(`ROUNDTRIP_FAIL unhandled rejection: ${reason?.stack ?? reason}`);
    process.exit(3);
});

function withTimeout(promise, ms, label) {
    let timer;
    const timeout = new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error(`timeout after ${ms}ms: ${label}`)), ms);
    });
    return Promise.race([
        Promise.resolve(promise).finally(() => clearTimeout(timer)),
        timeout,
    ]);
}

try {
    const mod = await import(pathToFileURL(mjsPath).href);
    if (typeof mod.instantiate !== "function") {
        console.error("ROUNDTRIP_FAIL emitted mjs did not export `instantiate`");
        process.exit(4);
    }

    const exports = await withTimeout(mod.instantiate({}), 5000, "instantiate");

    // Fence #SA-12 — diagnostic: prove distinct memories.
    // NOTE: The G-indices of the two component instances SHIFT relative
    // to fixture 45-runtime because the memory-host modules occupy
    // additional slots. We scan for ANY pair of `_instances[N]` entries
    // with `memory` properties that differ (layout-independent check).
    const instArr = exports._instances;
    if (!instArr) {
        console.error("ROUNDTRIP_FAIL exports._instances missing");
        process.exit(5);
    }
    const memHolders = Object.values(instArr).filter(i => i && i.memory);
    if (memHolders.length < 2) {
        console.error(`ROUNDTRIP_FAIL fewer than 2 memory-carrying instances (got ${memHolders.length})`);
        process.exit(5);
    }
    const distinct = new Set(memHolders.map(i => i.memory)).size;
    if (distinct < 2) {
        console.error("ROUNDTRIP_FAIL all core-instances share one WebAssembly.Memory — cross-memory pump would not be exercised");
        process.exit(6);
    }

    if (typeof exports["do-work"] !== "function") {
        console.error(`ROUNDTRIP_FAIL exports["do-work"] not a function (got: ${typeof exports["do-work"]})`);
        process.exit(7);
    }

    const outer = await withTimeout(exports["do-work"](), 5000, "do-work call");
    const value = await withTimeout(Promise.resolve(outer), 5000, "future<tuple<u32,u32>> resolve");

    // The lifted tuple shape depends on the emit; expect [42, 100] (array)
    // or { 0: 42, 1: 100 } (indexable object) — accept both.
    const x = Array.isArray(value) ? value[0] : value?.[0] ?? value?.x;
    const y = Array.isArray(value) ? value[1] : value?.[1] ?? value?.y;
    if (x !== 42 || y !== 100) {
        console.error(`ROUNDTRIP_FAIL expected (42,100), got ${JSON.stringify(value)} (x=${x}, y=${y})`);
        process.exit(8);
    }
    console.log(`ROUNDTRIP_OK ${x},${y}`);
    process.exit(0);
} catch (err) {
    console.error(`ROUNDTRIP_FAIL exception: ${err?.stack ?? err}`);
    process.exit(1);
}
```

**Rationale for the layout-independent memory diagnostic:** fixture 45-runtime's driver hardcodes `_instances[0].memory` vs `_instances[3].memory`; the POD-aggregate fixture's `G`-indices shift because the memory-host modules add extra core-instances. The generic "at least 2 distinct WebAssembly.Memory objects across all instances with memory" check is more robust and identical in spirit to Fence #C8-E2.

**Rationale for accepting both tuple lift shapes:** the P3 async lift for a `future<tuple<u32,u32>>` may materialize as `[42, 100]` (JS array via `_liftFuture` + array constructor) or as `{ 0: 42, 1: 100 }` (indexable object). The driver accepts either; if a future emit change picks one canonical shape, tightening this to a single check is a follow-up cleanup, not a scope violation.

**LoC estimate:** +70 lines.

**Commit subject:** `test(async-c8-stacking-a): Step 3 — Node driver for POD-aggregate round-trip (sentinel ROUNDTRIP_OK 42,100)`

## §6. Step 4 — Add two harness tests to tests/roundtrip.rs

**File:** `tests/roundtrip.rs`
**Anchor:** insert both new tests at end of file (after existing `composed_async_scalar_u32_transpile_ok` at line 195).

Both tests follow the exact shape of the existing pair. Notable:
- `composed_async_record_pod_transpile_ok` is NOT `#[ignore]`d — runs on every `cargo test`, refutes any regression in the C8-emit-fixup + imported-memory topology for POD-aggregate elemDesc.
- `composed_async_record_pod_round_trip` IS `#[ignore]`d with the SAME wording as the scalar sibling (Fence #SA-6).

**Body sketch (both tests):**

```rust
// Phase C C8-stacking-a POST-VERIFY OUTCOME (see §11): both new tests
// share the C8 round-trip's blocker on C8-runtime-fixup-1. The
// transpile-ok sibling runs unconditionally and locks:
//   * imported-memory core-instance topology is compatible with
//     the C8-emit-fixup topological pass (fresh coverage — the
//     C6g Layer-1 tests anchor only on the stub 46 fixture);
//   * RecordPod elemDesc emission (C6g/C6i arms) survives the
//     runtime WAT's additional memory-host modules.
// The round-trip sibling is #[ignore]d until C8-runtime-fixup-1
// resolves the BigInt defect; that arc will un-ignore BOTH tests
// (scalar + POD-aggregate) atomically since they share the blocker.

#[test]
#[ignore = "blocked on C8-runtime-fixup-1 (SyntaxError: Cannot convert \
             1,2 to a BigInt in Scheduler.callAsyncExport when the \
             emitted .mjs actually executes). Same blocker as the scalar-u32 \
             sibling composed_async_scalar_u32_round_trip. See design §11 \
             POST-VERIFY OUTCOME."]
fn composed_async_record_pod_round_trip() {
    let node = match which("node") {
        Some(p) => p,
        None => { eprintln!("skip: no `node` on PATH"); return; }
    };
    let wasm_path = manifest_dir().join("tests/fixtures/wasm/46-composed-async-record-pod-runtime.wasm");
    if !wasm_path.exists() {
        eprintln!(
            "skip: fixture 46-composed-async-record-pod-runtime .wasm missing at {} \
             (regenerate via `wasm-tools parse tests/fixtures/wat/46-composed-async-record-pod-runtime.wat -o {}`)",
            wasm_path.display(), wasm_path.display()
        );
        return;
    }
    let bytes = std::fs::read(&wasm_path).expect("read 46-runtime.wasm");
    let js = transpile_component_with_options(&bytes, EmitOptions::default())
        .expect("transpile 46-runtime");

    // Layout-independent guardrails — same shape as scalar sibling.
    assert!(
        js.contains("_bridgeEndpoint(_schedulers,"),
        "emitted 46-runtime bindings must contain a _bridgeEndpoint call site (got {} bytes)",
        js.len()
    );
    assert!(
        js.contains("_copyBytes(m, src, m, dst, 8)"),
        "emitted 46-runtime bindings must contain the POD-aggregate 8-byte _copyBytes closure (got {} bytes)",
        js.len()
    );
    let scheduler_set_count = js.matches("_schedulers.set(_instances[").count();
    assert!(
        scheduler_set_count >= 2,
        "emitted bindings must register at least 2 per-instance schedulers; got {scheduler_set_count}"
    );

    let tmp_dir = std::env::temp_dir().join("wit-js-bindgen-c8-stacking-a-roundtrip");
    std::fs::create_dir_all(&tmp_dir).expect("create tmp dir");
    let mjs = tmp_dir.join("46-runtime.mjs");
    std::fs::write(&mjs, &js).expect("write emitted .mjs");

    let driver = manifest_dir().join("tests/roundtrip/run-composed-async-record-pod.mjs");
    if !driver.exists() {
        eprintln!("skip: driver script missing at {}", driver.display());
        return;
    }

    let out = Command::new(&node).arg(&driver).arg(&mjs).output().expect("spawn node");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(),
        "C8-stacking-a round-trip failed (exit {:?}):\nstdout: {stdout}\nstderr: {stderr}",
        out.status.code());
    assert!(stdout.contains("ROUNDTRIP_OK 42,100"),
        "expected `ROUNDTRIP_OK 42,100` sentinel:\nstdout: {stdout}\nstderr: {stderr}");
}

/// Non-ignored: proves fixture 46-runtime TRANSPILES successfully.
/// Independent proof that the imported-memory topology + POD-aggregate
/// elemDesc emission is compatible with C8-emit-fixup's topological
/// pass and C6g/C6i's elemDesc arms.
#[test]
fn composed_async_record_pod_transpile_ok() {
    let wasm_path = manifest_dir().join("tests/fixtures/wasm/46-composed-async-record-pod-runtime.wasm");
    if !wasm_path.exists() {
        eprintln!(
            "skip: fixture 46-composed-async-record-pod-runtime .wasm missing at {} \
             (regenerate via `wasm-tools parse tests/fixtures/wat/46-composed-async-record-pod-runtime.wat -o {}`)",
            wasm_path.display(), wasm_path.display()
        );
        return;
    }
    let bytes = std::fs::read(&wasm_path).expect("read 46-runtime.wasm");
    let result = transpile_component_with_options(&bytes, EmitOptions::default());
    assert!(result.is_ok(),
        "fixture 46-runtime transpile MUST succeed (C8-emit-fixup + C6g/C6i precondition). Got Err: {:?}",
        result.err());
    let js = result.unwrap();
    assert!(js.contains("_bridgeEndpoint(_schedulers,"),
        "emitted 46-runtime bindings must contain a _bridgeEndpoint call site (got {} bytes)", js.len());
    assert!(js.contains("_copyBytes(m, src, m, dst, 8)"),
        "emitted 46-runtime bindings must contain the POD-aggregate 8-byte _copyBytes copy closure");
    assert!(js.contains("_schedulers.set(_instances["),
        "emitted bindings must register per-instance schedulers");
}
```

**Guardrail rationale for the extra `_copyBytes(m, src, m, dst, 8)` grep:** the scalar sibling checks for `_bridgeEndpoint` presence generically; the POD-aggregate variant tightens this to also assert the RecordPod elemDesc arm actually fired (refutes a regression that would silently emit the no-op stub `copy: () => {}` or the scalar `_writeU32` closure on a POD payload — that's exactly what the C6g Layer-1 fixture-46 stub test locks on its snapshot, but here we prove it end-to-end on the imported-memory variant too).

**LoC estimate:** +90 lines in `tests/roundtrip.rs` (two tests + shared imports already in scope).

**cargo test rubric:** `cargo test --test roundtrip composed_async_record_pod_transpile_ok` passes; `cargo test --test roundtrip composed_async_record_pod_round_trip` reports `ignored` (matching the scalar sibling); no impact on the existing scalar test.

**Commit subject:** `test(async-c8-stacking-a): Step 4 — round-trip harness tests for POD-aggregate fixture (transpile-ok non-ignored; round-trip #[ignore]d pending C8-runtime-fixup-1)`

## §7. Step 5 — Layer-1 tests p3_c8_stacking_a_*

**File:** `src/emit/mod.rs`
**Anchor:** end of `p3_c6i_*` block (after `p3_c6i_bridge_endpoint_prelude_reads_elemdesc_size_align` at ~L3018); before mod-closing `}`.

Three tests. Each asserts on the freshly blessed snapshot at `tests/expected/46-composed-async-record-pod-runtime/root.mjs` — Fence #SA-15 discipline (Layer-1 tests do NOT need the .wasm blob).

```rust
/// Phase C C8-stacking-a Test 1 — the transpile-role snapshot for
/// fixture 46-composed-async-record-pod-runtime emits ONE live
/// _bridgeEndpoint call site. Refutes a topological-pass regression
/// that would drop the cross-scope trampoline entirely on the
/// imported-memory + POD-aggregate variant.
#[test]
fn p3_c8_stacking_a_record_pod_emits_bridge_endpoint() {
    let snap = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/expected/46-composed-async-record-pod-runtime/root.mjs"),
    ).expect(
        "fixture 46-runtime snapshot missing \
         (bless via BLESS=1 cargo test --test snapshots composed_async_record_pod_runtime)"
    );
    // (1) Bridge call site exists as a CALL, not just a prelude body.
    assert!(
        snap.contains("_bridgeEndpoint(_schedulers, _instances["),
        "fixture 46-runtime must emit a live _bridgeEndpoint call site — got snap of {} bytes",
        snap.len()
    );
    // (2) RecordPod elemDesc closure carries the real 8-byte _copyBytes.
    assert!(
        snap.contains("copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8)"),
        "fixture 46-runtime must emit real _copyBytes(m, src, m, dst, 8) copy closure — got snap of {} bytes",
        snap.len()
    );
    assert!(
        snap.contains("serialize: (m, val, dst) => _copyBytes(m, val, m, dst, 8)"),
        "fixture 46-runtime must emit real _copyBytes(m, val, m, dst, 8) serialize closure — got snap of {} bytes",
        snap.len()
    );
    // (3) elemDesc carries the C6i size:8/align:4 fields.
    assert!(
        snap.contains("size: 8, align: 4"),
        "fixture 46-runtime elemDesc must carry `size: 8, align: 4` fields — got snap of {} bytes",
        snap.len()
    );
    // (4) Refute scalar-arm mis-dispatch on the POD payload.
    assert!(
        !snap.contains("copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src))"),
        "fixture 46-runtime must NOT emit the u32 scalar closure on a tuple payload — got snap of {} bytes",
        snap.len()
    );
    // (5) Refute no-op stub survival.
    assert!(
        !snap.contains("copy: () => {}, serialize: () => {}"),
        "fixture 46-runtime must NOT retain the no-op stub in the bridge call — got snap of {} bytes",
        snap.len()
    );
}

/// Phase C C8-stacking-a Test 2 — the transpile-role snapshot for
/// fixture 46-composed-async-record-pod-runtime contains BOTH gated
/// preludes (JS_RUNTIME + JS_P3_WAITABLES) — the async_surface_seen
/// flag must fire on a POD-aggregate future payload same as on a
/// scalar payload. Refutes a walker regression that would mis-classify
/// the RecordPod arm and drop the P3 waitables prelude.
#[test]
fn p3_c8_stacking_a_record_pod_prelude_shape() {
    let snap = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/expected/46-composed-async-record-pod-runtime/root.mjs"),
    ).expect(
        "fixture 46-runtime snapshot missing \
         (bless via BLESS=1 cargo test --test snapshots composed_async_record_pod_runtime)"
    );
    // JS_RUNTIME baseline — every fixture emits this prelude header.
    assert!(
        snap.contains("const _te = new TextEncoder();"),
        "fixture 46-runtime snapshot must contain JS_RUNTIME prelude \
         (opening `const _te = new TextEncoder();`) — got snap of {} bytes",
        snap.len()
    );
    // JS_P3_WAITABLES banner — gated on async_surface_seen; MUST fire.
    assert!(
        snap.contains("// Phase C P3 waitables (Option A split — gated on async_surface_seen)."),
        "fixture 46-runtime snapshot must contain JS_P3_WAITABLES prelude banner \
         (async surface required for future<tuple<u32,u32>>) — got snap of {} bytes",
        snap.len()
    );
    // At least the two anchor helpers from JS_P3_WAITABLES.
    assert!(
        snap.contains("function _makeReadableFuture(handle, elemLift)"),
        "fixture 46-runtime snapshot must contain JS_P3_WAITABLES `_makeReadableFuture` helper"
    );
    assert!(
        snap.contains("function _bridgeEndpoint(srcSchedulers, srcInstance, srcHandle,"),
        "fixture 46-runtime snapshot must contain the C6j `_bridgeEndpoint` runtime helper"
    );
}

/// Phase C C8-stacking-a Test 3 — transpile smoke test (Layer-1 mirror
/// of the tests/roundtrip.rs::composed_async_record_pod_transpile_ok
/// non-ignored test). Reads the .wasm blob, invokes transpile, asserts
/// success. Skips cleanly if the .wasm blob is absent (developer
/// hasn't run `wasm-tools parse` locally). Value-add over the
/// tests/roundtrip.rs sibling: this one exercises the transpile from
/// unit-test scope (single-crate build; no integration-test compile
/// overhead), so a regression fires earlier in the dev loop.
#[test]
fn p3_c8_stacking_a_transpile_smoke() {
    let wasm_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/wasm/46-composed-async-record-pod-runtime.wasm");
    if !wasm_path.exists() {
        eprintln!(
            "skip: fixture 46-runtime .wasm missing at {} \
             (regenerate via `wasm-tools parse tests/fixtures/wat/46-composed-async-record-pod-runtime.wat -o {}`)",
            wasm_path.display(), wasm_path.display()
        );
        return;
    }
    let bytes = std::fs::read(&wasm_path).expect("read 46-runtime.wasm");
    let result = crate::transpile_component_with_options(&bytes, crate::EmitOptions::default());
    assert!(result.is_ok(),
        "fixture 46-runtime transpile MUST succeed (C8-emit-fixup + C6g/C6i + imported-memory precondition). Got Err: {:?}",
        result.err());
}
```

**Rationale for the "prelude shape" test's specific string anchors:** grepping for `"const _te = new TextEncoder();"` (JS_RUNTIME's first line, `src/marshal.rs:7`) and `"// Phase C P3 waitables (Option A split"` (JS_P3_WAITABLES's banner, `src/marshal.rs:915-916`) both refute a regression that would (a) skip the base runtime prelude entirely (would show `async_surface_seen` mis-detection on the CI's cheap fixture-40 path but only visibly here for the POD-aggregate variant) or (b) skip only the gated prelude (would silently emit an unrunnable .mjs — the `_bridgeEndpoint` call at the trampoline would fail with `_bridgeEndpoint is not defined`).

**Rationale for the transpile smoke test being Layer-1 rather than only living in tests/roundtrip.rs:** unit-test compile cycle is ~2× faster than integration-test — a regression here fires on `cargo test --lib` in the dev tight loop, not just on `cargo test`. Same reasoning C6d used for `p3_c6d_composed_async_fixture_45_snapshot_*` tests being unit-tests despite sharing coverage with `tests/snapshots.rs`.

**LoC estimate:** +150 lines in `src/emit/mod.rs`.

**cargo check:** green.

**cargo test rubric:** all three `p3_c8_stacking_a_*` tests pass after Step 2's snapshot bless.

**Commit subject:** `test(async-c8-stacking-a): Step 5 — Layer-1 tests locking POD-aggregate emit shape + async prelude coverage`

## §8. Step 6 — Full verify + §11 POST-VERIFY OUTCOME

Full test invocation post-arc:
```
cargo check                                                          # green
cargo test                                                           # every test green (or ignored per Fence #SA-6)
cargo test --test snapshots                                          # zero drift outside 46-runtime fresh file
cargo test --test roundtrip                                          # 1 pass (transpile-ok) + 1 ignored (round-trip); prior 1 pass + 1 ignored unchanged
cargo test --lib p3_c8_stacking_a                                    # 3 pass
git diff main..HEAD -- src/                                          # empty (Fences #SA-1 / #SA-2) except src/emit/mod.rs additive tests
git diff main..HEAD -- Cargo.toml Cargo.lock                         # empty
git status tests/expected/                                           # only 46-composed-async-record-pod-runtime/ added
```

**Anti-fence verification checklist:**
1. **Zero emit changes** — `git diff main..HEAD -- src/emit/` empty (Fence #SA-1) EXCEPT the additive Layer-1 tests in `src/emit/mod.rs` (each match `^\+.*p3_c8_stacking_a_`).
2. **Zero marshal changes** — `git diff main..HEAD -- src/marshal.rs` empty (Fence #SA-2).
3. **Zero Cargo changes** — `git diff main..HEAD -- Cargo.toml Cargo.lock` empty.
4. **Snapshot bless is bounded to the new fixture** — `git status tests/expected/ | wc -l` shows exactly one new file: `46-composed-async-record-pod-runtime/root.mjs`. Every other file untouched (Fences #SA-2 stub coexistence).
5. **Round-trip test ignored posture** — `rg -c '#\[ignore.*C8-runtime-fixup-1' tests/roundtrip.rs` returns 2.
6. **Fixture WAT invokes all three canonical intrinsics on both sides** — Fence #SA-8 tripwires each fire.
7. **Payload sentinel discipline** — driver prints `ROUNDTRIP_OK 42,100` when un-ignored (deferred verification; runs after C8-runtime-fixup-1 lands).
8. **Layer-1 tests green** — `cargo test --lib p3_c8_stacking_a` reports 3 passed / 0 failed / 0 ignored.
9. **Fixture .wasm frozen** — `wc -c tests/fixtures/wasm/46-composed-async-record-pod-runtime.wasm` returns the SAME byte count on every commit within this arc.
10. **Driver script uses only Node built-ins** — Fence #SA-10 tripwire clean.
11. **Design doc landed** — this file at `docs/design-async-phase-c8-stacking-a-pod-aggregate-runtime.md`.

**§11 POST-VERIFY OUTCOME.** To be filled in by the impl agent after landing. Expected outcome: all steps green; the round-trip test remains `#[ignore]`d pending C8-runtime-fixup-1; Layer-1 tests + transpile-ok test pass on every `cargo test` invocation; snapshot suite gains one fixture entry with no drift on any other fixture. If any fence breaches, split the fix into a follow-up arc per C8's discipline (do NOT expand the scope of this arc mid-flight).

**Commit subject:** `docs(async-c8-stacking-a): §11 POST-VERIFY OUTCOME — record impl outcome + fixup follow-ups if any`

## §9. Non-goals

The following are explicitly OUT OF SCOPE for C8-stacking-a and MUST be split into their own arcs:

- **Fixture 47-composed-async-record-12-runtime** (POD aggregate at 12 bytes exercising C6i's dynamic scratch). Follow-on arc: **C8-stacking-b**.
- **Fixture 48-composed-async-string-runtime** (`future<string>` payload exercising C6j's `copyCross` → `_copyString` branch). Follow-on arc: **C8-stacking-c**.
- **Un-ignoring `composed_async_scalar_u32_round_trip` OR `composed_async_record_pod_round_trip`.** Both remain `#[ignore]`d until C8-runtime-fixup-1 resolves the BigInt defect; that arc un-ignores BOTH atomically (Fence #SA-6).
- **`src/marshal.rs` changes** to fix the BigInt defect. That IS C8-runtime-fixup-1's scope; it does NOT overlap with C8-stacking-a's fixture-only surface.
- **`src/emit/**` changes.** Every emit arm required is already in place (C6g RecordPod arm; C6i size/align fields; C8-emit-fixup topological pass).
- **Reforming fixture 45-runtime's driver** to accept parameterized payload assertions. Adding a new driver file is cheaper than parameterizing the existing one, and the two drivers can diverge in future POD-aggregate variants (e.g., stacking-b/c's 12-byte / string sentinels).
- **wasmtime reference-host cross-check** on fixture 46-runtime. That's C8b's scope; each fixture eventually gets a wasmtime parity check in a separate arc.
- **Consumer-side task-return with a NEW `[future.new]` + `[future.write]` on the consumer** (rather than the simpler "propagate producer's future handle" pattern). The simpler pattern already exercises `_bridgeEndpoint`'s cross-memory pump for the POD payload; the "double-produce" shape adds WAT complexity without additive coverage. Deferred to a hypothetical C8-stacking-d if a follow-up arc demonstrates the pattern's additional value.

## §10. Risks

1. **Snapshot byte-drift from wasm-tools version.** `.tool-versions` pins `wasm-tools 1.230.0`; local install may be 1.254. Small differences in generated .wasm bytes across versions could produce different snapshots. Mitigation: the .wasm is checked in (Fence #SA-9); a future maintainer who bumps `.tool-versions` regenerates the .wasm in the same PR and re-blesses the snapshot.

2. **Layout-independent driver's `distinct >= 2` fires false-negative if a 3rd memory-carrying instance shows up but 2 of 3 share memory.** Under the imported-memory topology, each component instantiates its own `$..._mem_host` core module — the actual `distinct` count should be at least 2 (probably 4: 2 memory-hosts + 2 main modules, though the main modules IMPORT their memory so may or may not show up as `memory`-carrying `_instances` entries depending on how the emit exposes them). If a regression collapses two of these to share memory, the `distinct >= 2` check would still pass silently. Mitigation: this is a diagnostic pre-check, not the actual round-trip assertion. The `value === 42 && value === 100` payload check is the load-bearing correctness gate.

3. **Tuple lift shape is emit-dependent.** The driver accepts both `[42, 100]` and `{ 0: 42, 1: 100 }` shapes because the exact JS lift for `future<tuple<u32,u32>>` is not asserted anywhere in the existing test corpus. If the emit picks a shape and later changes it, the driver still passes silently. Mitigation: acceptable — the round-trip's purpose is to prove the 8 bytes SURVIVE the cross-memory pump; the JS-side lift is a downstream concern exercised by tests/snapshots.rs.

4. **The C8-runtime-fixup-1 arc may un-ignore only the scalar test and forget the POD-aggregate sibling.** Fence #SA-6 documents the shared blocker to reduce this risk; the ignore-attribute wording deliberately mirrors the scalar sibling's citation of C8-runtime-fixup-1. A checklist item on the C8-runtime-fixup-1 arc should call out un-ignoring BOTH tests atomically.

5. **Fixture 46-composed-async-record's Layer-1 test (`p3_c6g_composed_async_fixture_46_snapshot_emits_record_bridge_site`) might grep-match the new 46-runtime snapshot filename by accident.** Explicit inspection: that test hardcodes the path `tests/expected/46-composed-async-record/root.mjs` (NOT `46-composed-async-record-pod-runtime/root.mjs`); the paths are distinct. No collision.

6. **BLESS env var name mismatch with the prompt.** The prompt says "run `UPDATE_EXPECT=1 cargo test --test snapshots`" but this repo's `run_transpile_wasm` helper at `tests/snapshots.rs:40-55` keys off `BLESS`. The design uses `BLESS=1` (correct for this repo); the impl agent should NOT switch the env-var name — that would touch tests/snapshots.rs's helper body, a Fence #SA-4 file-surface breach.

## §Follow-up (post-C8-stacking-a — separate tickets)

- **C8-stacking-b: fixture 47-composed-async-record-12-runtime.** POD aggregate at 12 bytes — exercises C6i dynamic scratch at 12/4. ~180 LoC WAT + one Rust test pair + new driver + Layer-1 tests. Mirror structure of this arc.
- **C8-stacking-c: fixture 48-composed-async-string-runtime.** `future<string>` payload — exercises C6j `copyCross` → `_copyString` with a real UTF-8 body copied across two `dstRealloc` allocations. ~200 LoC WAT + Rust test pair + new driver (asserts round-trip on a UTF-8 sentinel like `"hello"`).
- **C8-runtime-fixup-1** (INDEPENDENT arc, sibling in-flight). Fixes the BigInt defect surfaced by both round-trip tests. Un-ignores `composed_async_scalar_u32_round_trip` AND `composed_async_record_pod_round_trip` atomically. Adds NO new fixtures; touches `src/emit/transpile.rs` only (Fence #RF-3 forbids src/marshal.rs — the fix is emit-side pack, not runtime reshape).
- **Driver script consolidation.** Once C8-stacking-b/c are all landed, evaluate merging the 3-4 near-duplicate `run-composed-async-*.mjs` files into one parameterized driver. Deferred until the pattern stabilizes.
- **wasmtime reference-host cross-check per fixture.** Each `-runtime` fixture eventually gets a `_wasmtime_reference` sibling test (deferred C8b).

## §11. POST-VERIFY OUTCOME

**Landed clean on branch `phase-c-c8-stacking-a`.** All six steps of the design executed in order with one commit per step; no fences breached; no follow-up arcs opened.

**Commits (in order):**
1. `6a775bf` — test(async-c8-stacking-a): Step 1 — add fixture 46-composed-async-record-pod-runtime WAT + .wasm blob (tuple<u32,u32> functional companion)
2. `8b27881` — test(async-c8-stacking-a): Step 2 — bless snapshot for fixture 46-composed-async-record-pod-runtime (transpile-role tuple<u32,u32> imported-memory shape)
3. `63d8ea9` — test(async-c8-stacking-a): Step 3 — Node driver for POD-aggregate round-trip (sentinel ROUNDTRIP_OK 42,100)
4. `2baf722` — test(async-c8-stacking-a): Step 4 — round-trip harness tests for POD-aggregate fixture (transpile-ok non-ignored; round-trip #[ignore]d pending C8-runtime-fixup-1)
5. `46783c3` — test(async-c8-stacking-a): Step 5 — Layer-1 tests locking POD-aggregate emit shape + async prelude coverage
6. This commit — docs(async-c8-stacking-a): §11 POST-VERIFY OUTCOME

**Test rubric outcome:**
- `cargo check --all-targets` — green.
- `cargo test` — 110 lib + 65 snapshots + 27 wiring_reverse_lookup + 53 shape_and_topology + 10 misc + 6 wac_composition + 4 asyncify (default-feature) + 3 canon_post_return + 3 canon_string + 29 walk3_consumer + 2 roundtrip pass (`composed_async_scalar_u32_transpile_ok`, `composed_async_record_pod_transpile_ok`) + 2 roundtrip ignored (both pending C8-runtime-fixup-1). Zero failures.
- `cargo test --features asyncify` — additive +41 asyncify tests pass; +1 asyncify snapshot test; else identical to the baseline.
- `cargo test --lib p3_c8_stacking_a` — 3/3 pass (`p3_c8_stacking_a_record_pod_emits_bridge_endpoint`, `p3_c8_stacking_a_record_pod_prelude_shape`, `p3_c8_stacking_a_transpile_smoke`).
- `wasm-tools validate --features all` on the new .wasm — success (empty stdout).
- Snapshot: fresh `tests/expected/46-composed-async-record-pod-runtime/root.mjs` blessed at 2077 lines; zero drift on every other snapshot.

**Fence audit:**
- Fence #SA-1 (no `src/emit/**` changes outside additive Layer-1 tests) — `git diff main..HEAD -- src/emit/transpile.rs | wc -l` = 0.
- Fence #SA-2 (no `src/marshal.rs` changes) — `git diff main..HEAD -- src/marshal.rs | wc -l` = 0.
- Fence #SA-3 (no changes to existing round-trip tests) — pre-existing `composed_async_scalar_u32_*` bodies BYTE-IDENTICAL; only additive new `#[test] fn` items.
- Fence #SA-4 (additive file surface) — exactly the eight design-specified paths modified/added.
- Fence #SA-5 (snapshot blessed) — one file at `tests/expected/46-composed-async-record-pod-runtime/root.mjs`.
- Fence #SA-6 (shared `#[ignore]` posture) — two `#[ignore = "blocked on C8-runtime-fixup-1 ..."]` attributes present in `tests/roundtrip.rs`; a third `rg` hit is my own commentary comment (`// The round-trip sibling is #[ignore]d until ...`), NOT an ignore attribute. Semantic fence satisfied.
- Fence #SA-7 (`tuple<u32,u32>` not `record`) — WAT contains `(tuple u32 u32)` and zero `(record ` occurrences.
- Fence #SA-8 (intrinsic-call fences) — `call $task_return` count 2 (producer + consumer); `call $future_new` count 1; `call $future_write` count 1; `i32.const 42` count 1; `i32.const 100` count 1.
- Fence #SA-9 (frozen .wasm blob) — 1809 bytes on Step 1's commit; unchanged thereafter.
- Fence #SA-10 (driver node-builtins only) — only `import { pathToFileURL } from "node:url";` in both driver scripts.
- Fence #SA-11 / #SA-12 / #SA-14 (round-trip sentinel / distinct-memory diagnostic / bounded timeout) — implemented in driver; verification deferred behind C8-runtime-fixup-1's `#[ignore]`.
- Fence #SA-13 (skip-clean without node and without .wasm) — inherited from scalar sibling's harness; unchanged.
- Fence #SA-15 (Layer-1 tests robust to missing .wasm) — `p3_c8_stacking_a_record_pod_emits_bridge_endpoint` and `_prelude_shape` read from the checked-in snapshot with actionable `.expect("... bless via BLESS=1 cargo test --test snapshots composed_async_record_pod_runtime")`; `_transpile_smoke` prints a skip message and returns cleanly when the .wasm blob is absent.

**No unexpected findings.** LoC estimates were within 2x of the design's projections. The design's tripwire regex for Fence #SA-6 (`#\[ignore.*C8-runtime-fixup-1`) grep-matches a comment line (`// The round-trip sibling is #[ignore]d until C8-runtime-fixup-1`) in addition to the two actual `#[ignore = ...]` attributes; the semantic fence (exactly two ignore attributes citing the shared blocker) is satisfied.

**Follow-ups deferred (per design §Follow-up):** C8-stacking-b (fixture `47-composed-async-record-12-runtime`, 12-byte POD), C8-stacking-c (fixture `48-composed-async-string-runtime` (planned), string payload), and C8-runtime-fixup-1 (BigInt defect; un-ignores BOTH round-trip tests atomically). None opened in this arc.
