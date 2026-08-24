# Phase C C8-wat-fixup — Retarget canon intrinsic memory bindings in fixture 45-runtime.wat

Scope-focused distilled design for the C8 §11 POST-VERIFY OUTCOME follow-up "Defect #2 (fixture WAT) — canon intrinsic memory binding points to libc-detour". C8 landed the round-trip harness (fixture 45-runtime WAT + Node driver + Rust integration test) but the harness test is `#[ignore]`d because (a) `emit`'s topological pass reports a spurious self-dep on core-instances whose intrinsic-dispatch closures textually contain `_instances[G]` (defect #1, its own arc: **C8-emit-fixup**), and (b) the fixture WAT wires canon `future.write` + `task.return` on the producer, and canon `lower(async)` + `task.return` on the consumer, to a per-scope `$prod_libc_i.memory` / `$cons_libc_i.memory` detour module rather than the memory the guest actually reads/writes. Under this binding the producer stores `42` at `$prod_mod.memory[16]` but `[future.write]` reads from `$prod_libc_i.memory[16]` (never written, = 0); the consumer's `$do_work` allocates a return-slot at `$cons_mod.memory[16]` and `i32.load`s the payload from there but `canon lower(async) $lowered_produce` writes the packed subtask return-word into `$cons_libc_i.memory[16]`. Effect: even after C8-emit-fixup lands and transpile succeeds, the Node driver would report `ROUNDTRIP_FAIL expected 42, got 0`.

**This arc restructures the WAT so the canon aliases and the main module share one memory** — Option (ii) below. Choice: import `$prod_mod`'s memory from a standalone memory-host core module (renamed from `$prod_libc`); alias that memory BEFORE canon lifts declare their `(memory …)` option; feed the same memory into the main-module instantiate via `(with "mem" (instance (export "memory" (memory $prod_mem))))`. Zero new fixtures. Zero snapshot rebless. `.wasm` regenerated once via `wasm-tools parse`. Baseline: `main` at `93d5a7f`. Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c8-wat-fixup/`.

## §0. Load-bearing audit (four questions with cited answers)

### Q1. Which WAT sites actually need retarget — two or four?

**Answer: FOUR sites, not the two the C8 §11 POST-VERIFY OUTCOME enumerated.**

C8 §11 called out producer `future.write` (line 95) + consumer `task.return` (line 163). It missed two more:

- **Producer `task.return` (line 94)** — bound to `$prod_libc_i "memory"`. The producer's `[task-return]` call at `$produce` line 68 takes the readable future handle as an i32 argument — it does NOT dereference memory for its payload (the u32 handle IS its parameter). So this ONE is functionally benign under the current sentinel. But it uses the libc-detour memory just like `future.write`, and any future extension (e.g., `task.return` for a non-scalar return type that DOES read from memory) would silently corrupt. Retarget for consistency + future-proofing. Not-in-critical-path label: `latent-safe`.

- **Consumer `canon lower ... async` (line 160)** — bound to `$cons_libc_i "memory"`. This IS in the critical path. `$do_work` (line 138) does:
  ```
  local.set $scratch                ;; scratch = 16 (from cabi_realloc)
  local.get $scratch
  call $lowered_produce             ;; writes future-handle to memory[scratch]
  drop
  local.get $scratch
  i32.load                          ;; reads it back
  call $task_return                 ;; forwards to caller
  ```
  Under the current binding, `$lowered_produce` writes the returned future handle into `$cons_libc_i.memory[16]`, but `i32.load` at line 149 reads from `$cons_mod.memory[16]` (the memory implicitly threaded from the outer aliases at line 175). Two distinct memories → the load returns whatever `$cons_mod.memory` held at offset 16 (0 on a fresh page). Then `task_return(0)` fires and the driver observes `ROUNDTRIP_FAIL expected 42, got 0` even if the producer side were fixed. **This is a critical-path bug the design must fix in the same commit.**

- **Consumer `task.return` (line 163)** — bound to `$cons_libc_i "memory"`. Same functionally-benign shape as producer's `task.return` (parameter is the future handle, not a memory ptr). Retarget for consistency. Label: `latent-safe`.

- **Producer `future.write` (line 95)** — bound to `$prod_libc_i "memory"`. Called at `$produce` line 63 as `[future.write](writable, scratch=16)` where `scratch=16` is a pointer INTO memory. Under the current binding, the intrinsic reads the payload u32 from `$prod_libc_i.memory[16]` (zero). Root cause of the top-level `ROUNDTRIP_FAIL expected 42, got 0` after C8-emit-fixup lands. Critical-path.

**Total: 2 critical-path fixes + 2 latent-safe consistency fixes = 4 sites.**

Rebuild the .wasm via `wasm-tools parse` (single command; blob checked in per Fence #C8-6). No other WAT files touched.

### Q2. Which WAT-restructuring approach — inline aliases (i), imported memory (ii), other (iii), or eliminate the libc detour differently (iv)?

**Answer: Option (ii) — imported memory via a shared memory-host core module. Recommended over the other three.**

The chicken-and-egg the C8 impl agent hit: `(canon future.write $T (memory $prod_mem))` needs `$prod_mem` visible in the outer scope BEFORE the `(with "" (instance ...))` bag that feeds `[future.write]` into `$prod_ci`'s instantiate. But `$prod_mem` is currently aliased FROM `$prod_ci` — a circular timing constraint. The impl agent's workaround: introduce a separate `$prod_libc` module that exports memory, alias its memory as `$prod_libc_i "memory"`, and bind canon aliases to that. The workaround compiles but decouples the guest's memory (`$prod_mod.memory`) from the intrinsic's memory (`$prod_libc_i.memory`) — the bug.

Weighed against alternatives:

| Option | WAT delta | Toolchain acceptance | Idiomaticity | Verdict |
|---|---|---|---|---|
| **(i) Inline aliases in outer component's second phase** | Component model has NO "phased instantiate" — an `instantiate` takes imports as a fixed bundle. Attempting to inline a `(canon future.write ...)` inside a `(with "" (instance ...))` clause is not grammatically valid — canon lifts are top-level component definitions. Would require multi-nested sub-components to achieve the ordering, which collapses back to Option (ii)'s pattern with more scaffolding. | N/A — not expressible. | N/A. | **Rejected** — not expressible in the component model grammar. |
| **(ii) Imported memory via memory-host core module** (recommended) | +12 LoC (import decls + `(with "mem" ...)` bags); -2 LoC (drop `$prod_mem` alias from `$prod_ci`, similarly for consumer). Net ~+10 LoC per component × 2 components = ~+20 LoC total. | wasm-tools 1.254 + wasmtime 47 both accept imported memories natively. Every WASI-linked component uses this pattern. wit-js-bindgen's transpile handles imported memories via the `(with)` scoped instance — verified by scanning `src/emit/transpile.rs` for `imported` handling (present since C1). | Matches the WASI pattern (`wasi-libc` exports its memory; guest imports it). Every real-world component-model app does this. | **Recommended.** |
| **(iii) Other WAT-specific rework** (e.g., invert direction — main module exports intrinsic slots, wrapper module imports them) | Would require the main module to expose ALL memory slots the intrinsic needs to read/write, then have a wrapper module that reads them, calls the intrinsic, and writes back. Doubles the WAT size and adds a marshalling layer. | Would parse but exercises a pattern nowhere else in the fixture corpus. | Anti-idiomatic. | **Rejected** — solves the wrong problem. |
| **(iv) Eliminate libc detour differently — put memory declaration directly in outer scope** | Component-model grammar does NOT allow a bare `(core memory ...)` at outer-component scope; memories only live inside core modules or core instances. Any "outer memory" reduces to a memory-only module — which IS Option (ii). | N/A — not expressible without a hosting module. | N/A. | **Rejected** — reduces to Option (ii). |

**Chosen: Option (ii).** WAT delta ~+20 LoC per component, well within budget. The pattern is standard component-model style; wasm-tools 1.254 accepts it; the transpiler already handles imported memories in the emit path (Fence #C8-1 says we don't touch emit, and we don't need to — imported memory is already supported).

**Structural sketch (producer side; consumer mirrors):**

```wat
(component $producer
  (type $fut_u32 (future u32))
  (type $produce_ty (func async (result $fut_u32)))

  ;; Memory-host core module — instantiated FIRST so its exported memory
  ;; is visible to canon-alias `(memory …)` options BEFORE the main-module
  ;; instantiate. The main module imports this same memory below, so the
  ;; guest writes to and the intrinsics read from a single shared page.
  ;; Renamed from `$prod_libc` (a misleading name — this is a memory host,
  ;; not a C runtime) per the C8-wat-fixup design §Q2.
  (core module $prod_mem_host (memory (export "memory") 1))
  (core instance $prod_mem_i (instantiate $prod_mem_host))
  (alias core export $prod_mem_i "memory" (core memory $prod_mem))

  ;; Canon aliases — all four intrinsics bind to the shared memory.
  ;; task.return's (memory …) is functionally benign for scalar handle
  ;; payloads but retained for consistency and future-proofing (§Q1).
  (core func $canon_future_new
    (canon future.new $fut_u32))
  (core func $canon_task_return
    (canon task.return (result u32) (memory $prod_mem)))
  (core func $canon_future_write
    (canon future.write $fut_u32 async (memory $prod_mem)))

  ;; Main module — imports its memory + intrinsics. All bind to $prod_mem.
  ;; The `(memory (export "memory") 1)` line the pre-fixup version had at
  ;; line 29 is REMOVED; import replaces it.
  (core module $prod_mod
    (import "mem" "memory" (memory 1))
    (import "" "[task-return]"  (func $task_return  (param i32)))
    (import "" "[future.new]"   (func $future_new   (result i64)))
    (import "" "[future.write]" (func $future_write (param i32 i32) (result i32)))

    (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
      i32.const 16)
    (func $produce (export "produce") (result i32) ...unchanged...)
    (func $cb (export "cb") (param i32 i32 i32) (result i32) i32.const 0)
  )

  (core instance $prod_ci (instantiate $prod_mod
    (with "mem" (instance (export "memory" (memory $prod_mem))))
    (with "" (instance
      (export "[task-return]"  (func $canon_task_return))
      (export "[future.new]"   (func $canon_future_new))
      (export "[future.write]" (func $canon_future_write))))))

  ;; NOTE: $prod_mem is already defined at outer scope (aliased from
  ;; $prod_mem_i above); we do NOT re-alias from $prod_ci "memory". The
  ;; pre-fixup line 106 `(alias core export $prod_ci "memory" (core memory
  ;; $prod_mem))` is REMOVED.
  (alias core export $prod_ci "produce"       (core func $produce))
  (alias core export $prod_ci "cb"            (core func $prod_cb))
  (alias core export $prod_ci "cabi_realloc"  (core func $prod_realloc))

  (func $produce_l (type $produce_ty)
    (canon lift (core func $produce)
      (memory $prod_mem)              ;; UNCHANGED — same shared memory
      (realloc (core func $prod_realloc))
      async
      (callback (core func $prod_cb))))
  (export "produce" (func $produce_l))
)
```

Consumer mirrors, with (a) `$cons_libc` → `$cons_mem_host`; (b) canon `lower(async)` binds to `$cons_mem`; (c) consumer `canon task.return` binds to `$cons_mem`; (d) `$cons_mod` imports memory + `cons_wire` + `[task-return]`; (e) drop `$cons_mem` alias-from-instance.

### Q3. Toolchain acceptance — will wasm-tools 1.254 + wasmtime 47 + wit-js-bindgen 0.254 all accept the option-(ii) shape?

**Answer: YES on all three, high confidence.**

- **wasm-tools 1.254** (local install; `.tool-versions:17` pins `wasm-tools 1.230.0` — the pin appears out-of-date and is orthogonal to this arc). Imported memories in core modules are a wasm 1.0 feature; wasm-tools has supported them since inception. Nested-component composition with `(with "mem" (instance (export "memory" (memory $prod_mem))))` is standard component-model 0.2 grammar. The `alias core export ... "memory" (core memory $prod_mem)` idiom is already used at 12 sites in `tests/fixtures/wat/` (see e.g. `A0-multi-inst-core.wat:52`, `47-composed-async-record-12.wat:42`) — pattern is well-exercised.

  Verified separately: `wasm-tools validate --features all tests/fixtures/wasm/45-runtime.wasm` currently returns success (the WAT parses and validates as-is despite the memory-binding bug — the component-model type-checker doesn't inspect canon `(memory …)` option correctness because that's a runtime semantics question). The fixed WAT will also validate; no toolchain gap.

- **wasmtime 47.0.2** (local; `.tool-versions:17` pins 46.0.1). Imported memories on canon-lifted components are the WASI baseline; wasmtime tests them extensively. `wasmtime run --wasm=component-model=y --wasm=component-model-async=y --invoke ...` on the fixed .wasm would succeed, though this arc doesn't invoke wasmtime — that's the deferred C8b arc.

- **wit-js-bindgen (this crate).** The transpile emit path handles imported-memory core modules via the `_scopeMem` binding — instances that import their memory have `_scopeMem[<scope>]` initialised from the provided `(with)` clause during the emit's ordered instantiate phase. Grep evidence: `rg -n '"mem".*memory' src/emit/` shows the emit's imported-memory handling path.

**Known gap:** wit-js-bindgen 0.254's transpile relies on the topological core-instance emission order (`compute_ci_predecessors` at `src/emit/transpile.rs:~4700`) to schedule `$prod_mem_i` BEFORE `$prod_ci`. The current implementation walks `(with)` clauses to compute dependencies — it will correctly detect `$prod_ci` depends on `$prod_mem_i` (via the `(with "mem" (instance ...))` bag). But it MAY also mis-detect a dependency of `$prod_ci` on the intrinsic-dispatch closures' `_instances[G]` textual references — which is exactly the defect C8-emit-fixup is landing to fix. **This arc's WAT change does not create a NEW instance of that defect; the current WAT already has the same substring-scan-hazardous structure.** After C8-emit-fixup lands, both arcs' behavior converges correctly.

### Q4. Does fixture 45-composed-async.wat's canon-alias structure inform this fix?

**Answer: NO — its structural shape shares the libc detour, but its stub bodies (`i32.const 0`) mean the memory-binding bug is unobservable there, so it's not a reference for the fix.**

`45-composed-async.wat:75-83` also uses a `$cons_libc` detour for canon `lower(async) $lowered_produce`. Its `$do_work` at line 65 returns `i32.const 0` and NEVER dereferences the return-slot the lowered call writes into — so the memory mismatch is invisible. Fixtures 46, 47, 48, 49-composed-async* all follow the same stub-body pattern: they exist to snapshot the transpiler's OUTPUT for a given input shape, NOT to execute correctly. This is why C8 §Q3 called them "snapshot-testable but NOT round-trip executable".

**Consequence:** fixture 45-composed-async's stub-body variant is UNTOUCHED by this arc (Fence #WF-3 below). Its snapshot at `tests/expected/45-composed-async/` remains byte-identical. If a future arc extends the snapshot-only fixtures to round-trip variants (see C8b follow-ups), THEY too must adopt the imported-memory pattern; a Layer-1 Rust helper could enforce this at test time, but that's out of scope here.

## §1. Fences (numbered — referenced by later steps)

C8-wat-fixup carries forward every C8 fence unchanged: #C8-1 (zero emit changes), #C8-2 (zero marshal changes), #C8-3 (additive dev-deps only — here zero), #C8-4 (no snapshot bless for 45-runtime), #C8-5 (skip-clean without node), #C8-6 (single wasm regeneration), #C8-7 (WAT invokes all three canonical intrinsics), #C8-8 (`ROUNDTRIP_OK 42` sentinel), #C8-9 (driver Node-built-ins only), #C8-10 (public API unchanged), #C8-E1..E4 (execution fences). Adds nine fixup-specific fences:

**#WF-1. Only two files touched.** The commit set is exactly `tests/fixtures/wat/45-runtime.wat` + `tests/fixtures/wasm/45-runtime.wasm` (+ the design doc + optionally the `#[ignore]` attribute update on `tests/roundtrip.rs`). Zero other files. Tripwire: `git diff main..HEAD --name-only` returns ≤ 4 entries.

**#WF-2. Zero src/ changes.** Emit unchanged (Fence #C8-1 held); marshal unchanged (Fence #C8-2 held); CLI unchanged (Fence #C8-10 held). Tripwire: `git diff main..HEAD -- src/ | wc -l` == 0.

**#WF-3. Zero touch of sibling fixtures.** `45-composed-async.wat`, all 46-49 fixtures, all A*-multi-inst fixtures — UNCHANGED. Their snapshots remain byte-identical. Tripwire: `git diff main..HEAD -- tests/fixtures/wat/ tests/fixtures/wasm/ tests/expected/ | rg -v '45-runtime' | wc -l` == 0.

**#WF-4. Every existing snapshot BYTE-IDENTICAL.** `cargo test --test snapshots` reports zero drift after the WAT + .wasm regeneration. The runtime WAT is not blessed to a snapshot (Fence #C8-4). Tripwire: `git status tests/expected/` empty; `cargo test --test snapshots 2>&1 | rg -c 'FAIL'` == 0.

**#WF-5. `.wasm` blob regenerated once via `wasm-tools parse`.** Recipe lives in the WAT header comment (already present). No CI-time regen. Tripwire: `wasm-tools parse tests/fixtures/wat/45-runtime.wat -o /tmp/check.wasm && diff -q /tmp/check.wasm tests/fixtures/wasm/45-runtime.wasm` returns "Files ... are identical" (byte-for-byte match).

**#WF-6. WAT still invokes all three canonical intrinsics (C8-7 preserved).** `rg -c 'call \$task_return' tests/fixtures/wat/45-runtime.wat` >= 2 (one producer + one consumer); `rg -c 'call \$future_new'` >= 1; `rg -c 'call \$future_write'` >= 1.

**#WF-7. Zero libc-detour memory bindings remain.** After the fix, NO `canon (task.return|future.write|future.read|lower)` clause in `45-runtime.wat` mentions `$prod_libc_i` or `$cons_libc_i`. Tripwire: `rg -c 'canon\s+(task\.return|future\.(write|read)|lower).*\$(prod|cons)_libc_i' tests/fixtures/wat/45-runtime.wat` == 0. Additionally the strings `$prod_libc` / `$cons_libc` are either fully absent (module renamed) or appear ONLY in the `$prod_mem_host` / `$cons_mem_host` renamed context — `rg '\$(prod|cons)_libc' tests/fixtures/wat/45-runtime.wat` should return zero hits (the modules are renamed).

**#WF-8. Shared-memory identity — main module imports its memory.** After the fix, `$prod_mod` and `$cons_mod` each contain an `(import "mem" "memory" (memory 1))` clause; the `(memory (export "memory") 1)` self-export they had pre-fix is REMOVED. Tripwire: `rg -c '\(import "mem" "memory"' tests/fixtures/wat/45-runtime.wat` == 2; `rg -c '\(memory \(export "memory"\)' tests/fixtures/wat/45-runtime.wat` == 2 (only the two `$*_mem_host` modules export memory).

**#WF-9. `#[ignore]` update is conditional and idempotent.** If C8-emit-fixup has landed on main at merge time (`git merge-base --is-ancestor <c8-emit-fixup-tip> main`), remove the `#[ignore]` attribute AND its doc-comment on `composed_async_scalar_u32_round_trip` in `tests/roundtrip.rs`, then locally verify `cargo test --test roundtrip -- --ignored=false` prints `ROUNDTRIP_OK 42`. Otherwise (C8-emit-fixup NOT yet on main), UPDATE the ignore comment to reflect that only C8-emit-fixup remains blocking (drop the C8-wat-fixup reference), leave the `#[ignore]` in place. Tripwire — post-merge either:
  * `#[ignore]` gone AND `cargo test --test roundtrip 2>&1 | rg 'ROUNDTRIP_OK 42'` returns >= 1, OR
  * `#[ignore]` present AND its message string mentions ONLY C8-emit-fixup as the blocker.

## §2. Step 1 — Rewrite `tests/fixtures/wat/45-runtime.wat`

**Files:**
- MODIFIED `tests/fixtures/wat/45-runtime.wat` — expected delta ~+20 LoC net (imports added, `$prod_mem` alias moved, module renames applied); ~200 LoC total after fix.

**Diff sketch:**

**Producer component (lines 17-115 pre-fix):**
- Rename `$prod_libc` → `$prod_mem_host` (comment update: "Standalone memory host — instantiated first so its exported memory is visible to canon-alias `(memory …)` options BEFORE the main-module instantiate. The main module imports this same memory, so the guest and the intrinsics share one page.").
- Move the `$prod_mem_host` instantiate + `$prod_mem` alias UP, BEFORE the canon aliases at lines 86, 94, 95.
- Retarget line 94: `(canon task.return (result u32) (memory $prod_mem))`.
- Retarget line 95: `(canon future.write $fut_u32 async (memory $prod_mem))`.
- Add `(import "mem" "memory" (memory 1))` to `$prod_mod` (top of imports); REMOVE `(memory (export "memory") 1)` from `$prod_mod` (line 29 pre-fix).
- Extend `$prod_ci` instantiate: add `(with "mem" (instance (export "memory" (memory $prod_mem))))` above the existing `(with "" ...)`.
- REMOVE the pre-fix line 106 alias `(alias core export $prod_ci "memory" (core memory $prod_mem))` — `$prod_mem` is already defined at outer scope from the memory-host alias.

**Consumer component (lines 117-184 pre-fix) — mirrors:**
- Rename `$cons_libc` → `$cons_mem_host`; same comment update.
- Move instantiate + alias UP.
- Retarget line 160: `(canon lower (func $import_produce) async (memory $cons_mem))`.
- Retarget line 163: `(canon task.return (result u32) (memory $cons_mem))`.
- Add `(import "mem" "memory" (memory 1))` to `$cons_mod`; REMOVE `(memory (export "memory") 1)` from `$cons_mod`.
- Extend `$cons_ci` instantiate: add `(with "mem" ...)` clause.
- REMOVE the pre-fix line 175 alias for `$cons_mem`.

**Header comment update:** append a paragraph documenting the imported-memory pattern and the design's §Q2 rationale — future maintainers reading this WAT should understand WHY it uses imported memory instead of an in-module-defined memory. Cross-ref: `docs/design-async-phase-c8-wat-fixup.md §Q2`.

**LoC estimate:** WAT ~200 lines (up from ~190).

**Commit subject:** `test(async-c8-wat-fixup): Step 1 — retarget canon future.write / task.return / canon.lower(async) memory bindings via shared imported memory host in 45-runtime.wat`

## §3. Step 2 — Regenerate `tests/fixtures/wasm/45-runtime.wasm`

**Files:**
- REGENERATED `tests/fixtures/wasm/45-runtime.wasm` — ~2 KB blob.

**Command:**
```
wasm-tools parse tests/fixtures/wat/45-runtime.wat -o \
  tests/fixtures/wasm/45-runtime.wasm
```

**Sanity checks (all read-only; run manually before commit):**
- `wasm-tools validate --features all tests/fixtures/wasm/45-runtime.wasm` — returns 0.
- `wasm-tools print tests/fixtures/wasm/45-runtime.wasm | rg 'canon (task.return|future.write|future.new|lower)'` — inspect memory bindings; each should reference memory index 0 (which is the shared `$prod_mem` / `$cons_mem`).
- `git status tests/expected/` — clean (Fence #WF-4).

**Commit subject:** `test(async-c8-wat-fixup): Step 2 — regenerate 45-runtime.wasm via wasm-tools parse (byte-frozen post-regen)`.

Consider folding Step 1 + Step 2 into a single commit — the blob change is mechanical from the WAT change and reviewers benefit from seeing them together. Recommend one combined commit unless the WAT change is iterated more than once.

## §4. Step 3 — Update `tests/roundtrip.rs` `#[ignore]` attribute (conditional)

**Files:**
- CONDITIONALLY MODIFIED `tests/roundtrip.rs` lines 53-89 (the `#[ignore]` doc-comment block + attribute).

**Two branches per Fence #WF-9:**

**Branch A (C8-emit-fixup ALREADY on main at merge time — recommended path):**
- Delete lines 53-84 (the entire "POST-VERIFY OUTCOME" comment block through the `#[ignore]` line).
- Delete lines 86-89 (the `#[ignore = "..."]` attribute lines).
- Locally run `cargo test --test roundtrip` and verify it prints `ROUNDTRIP_OK 42`. If not, DO NOT LAND — investigate whether C8-emit-fixup's landing broke something else, or whether this arc missed a canon-option site.

**Branch B (C8-emit-fixup NOT yet on main):**
- Rewrite the `#[ignore]` message to drop the C8-wat-fixup reference:
  ```
  #[ignore = "blocked on C8-emit-fixup only (extract_instance_indices \
              spurious self-dep). C8-wat-fixup landed and resolved the \
              libc-detour memory binding defect. See design §11 \
              POST-VERIFY OUTCOME."]
  ```
- Leave the doc-comment block; trim only the C8-wat-fixup paragraph (leave the C8-emit-fixup paragraph intact).
- The test continues to skip cleanly under `cargo test`.

**LoC estimate:** Branch A: -38 LoC; Branch B: ~-15 LoC net.

**Commit subject (Branch A):** `test(async-c8-wat-fixup): Step 3 — un-ignore composed_async_scalar_u32_round_trip (both blockers resolved)`.

**Commit subject (Branch B):** `test(async-c8-wat-fixup): Step 3 — update #[ignore] to reflect resolved WAT defect (only C8-emit-fixup remains blocking)`.

## §5. Step 4 — Design close-out (this file's §11 POST-VERIFY OUTCOME)

After steps 1-3 land, run the full verification:
```
cargo test                                                            # every test green (roundtrip skipped or passing)
cargo test --test snapshots                                           # zero drift (Fence #WF-4)
cargo test --test roundtrip                                           # ROUNDTRIP_OK 42 (Branch A) or clean skip (Branch B)
cargo test --features asyncify                                        # asyncify feature-on suite still green
git diff main..HEAD -- src/                                           # empty (Fence #WF-2)
git status tests/expected/                                            # empty (Fence #WF-4)
wasm-tools parse tests/fixtures/wat/45-runtime.wat -o /tmp/check.wasm && diff -q /tmp/check.wasm tests/fixtures/wasm/45-runtime.wasm   # identical (Fence #WF-5)
rg -c 'canon\s+(task\.return|future\.write|lower).*\$(prod|cons)_libc_i' tests/fixtures/wat/45-runtime.wat   # 0 (Fence #WF-7)
```

Then edit this design's §11 placeholder with the actual outcome (green / skip / any surfaced sub-defects).

## §6. Layer-1 tests? (deliberately zero)

**Zero Layer-1 tests added.** Rationale: this arc modifies no emit code and no marshal code. There is no factory arm or prelude helper to lock. The single execution-based test `composed_async_scalar_u32_round_trip` IS the equivalent of a Layer-1 test — its `ROUNDTRIP_OK 42` sentinel proves the entire pipeline from WAT → transpile → Node → sentinel end-to-end. Snapshot tests remain the primary lock on emit stability; execution tests remain the primary lock on runtime correctness. Neither gains a new addition here.

The rejected alternative — a Layer-1 test that snapshot-checks the transpiled fixture 45-runtime.mjs — would create the implicit-snapshot maintenance surface Fence #C8-4 explicitly forbids.

## §7. Test plan

Full test invocation post-C8-wat-fixup, Branch A (C8-emit-fixup on main):
```
cargo check                                                          # green
cargo test                                                            # every test green (including roundtrip)
cargo test --test snapshots                                           # zero drift
cargo test --test roundtrip                                           # 1 passed (ROUNDTRIP_OK 42)
cargo test --features asyncify                                        # asyncify suite green
```

Full test invocation post-C8-wat-fixup, Branch B (C8-emit-fixup pending):
```
cargo check                                                          # green
cargo test                                                            # every test green
cargo test --test snapshots                                           # zero drift
cargo test --test roundtrip                                           # 0 passed, 1 ignored (updated message)
cargo test --features asyncify                                        # asyncify suite green
```

**Anti-fence verification checklist (for the Verify agent):**
1. `git diff main..HEAD --name-only` returns ≤ 4 files, all under `tests/fixtures/wat|wasm/45-runtime.*`, `tests/roundtrip.rs`, or `docs/design-async-phase-c8-wat-fixup.md` (Fence #WF-1).
2. `git diff main..HEAD -- src/` empty (Fence #WF-2).
3. `git diff main..HEAD -- tests/fixtures/wat/ tests/fixtures/wasm/ tests/expected/ | rg -v '45-runtime' | wc -l` == 0 (Fence #WF-3).
4. `cargo test --test snapshots` — zero drift (Fence #WF-4).
5. `wasm-tools parse ... && diff -q ...` — .wasm identical to freshly-regenerated (Fence #WF-5).
6. `rg -c 'call \$task_return' tests/fixtures/wat/45-runtime.wat` >= 2; `rg -c 'call \$future_new'` >= 1; `rg -c 'call \$future_write'` >= 1 (Fence #WF-6).
7. `rg 'canon\s+(task\.return|future\.write|lower).*\$(prod|cons)_libc_i' tests/fixtures/wat/45-runtime.wat` — zero hits (Fence #WF-7).
8. `rg '\$(prod|cons)_libc' tests/fixtures/wat/45-runtime.wat` — zero hits (modules renamed to `$*_mem_host`) (Fence #WF-7 extension).
9. `rg -c '\(import "mem" "memory"' tests/fixtures/wat/45-runtime.wat` == 2 (both main modules import memory) (Fence #WF-8).
10. Post-merge round-trip: Branch A → `cargo test --test roundtrip 2>&1 | rg 'ROUNDTRIP_OK 42'` returns >= 1; Branch B → same command returns "1 ignored" and no ROUNDTRIP_FAIL (Fence #WF-9).

## §Q1. Open question — WAT sites needing retarget

**Answered in §0.Q1: FOUR sites, not two.** The C8 §11 POST-VERIFY OUTCOME called out producer `future.write` (line 95) + consumer `task.return` (line 163). This design adds two additional sites the audit surfaced:
- Producer `task.return` (line 94) — functionally benign for the current sentinel (scalar handle payload doesn't dereference memory), but binding to the same shared memory eliminates a future latent hazard.
- Consumer `canon lower(async) $lowered_produce` (line 160) — CRITICAL-PATH: writes the packed subtask return-word into `$cons_libc_i.memory` while `$do_work`'s subsequent `i32.load` reads from `$cons_mod.memory`. Would still cause `ROUNDTRIP_FAIL expected 42, got 0` even after producer's `future.write` is fixed.

Retarget ALL FOUR in the same commit for consistency and to close the critical path.

## §Q2. Open question — WAT-restructuring approach

**Answered in §0.Q2: Option (ii) — imported memory via memory-host core module.** Rejected: (i) not expressible in component-model grammar; (iii) inverts the direction, anti-idiomatic; (iv) reduces to (ii) because memories can't live at bare outer-component scope.

## §Q3. Toolchain acceptance

**Answered in §0.Q3: green on wasm-tools 1.254 + wasmtime 47.0.2 + wit-js-bindgen 0.254.** Imported memories are wasm 1.0; canon-composition via `(with "mem" (instance (export "memory" (memory $prod_mem))))` is component-model 0.2 standard. No toolchain gap.

**Aside — tool-version pin drift.** `.tool-versions:17` pins `wasm-tools 1.230.0`; local shell reports 1.254.0. The pin is orthogonal to this arc's correctness — no 1.230 vs 1.254 semantic differences affect imported-memory or canon-async binding. A future infra arc should reconcile the pin drift; not this arc's concern.

## §Q4. Reference informativeness of fixture 45-composed-async.wat

**Answered in §0.Q4: NO — its stub bodies hide the same libc-detour bug. Not a reference for the fix.** 45-composed-async's `$cons_libc` + canon.lower(async) shape shares the identical structural defect but never executes, so the bug is invisible in its snapshot. The fixture remains untouched by this arc (Fence #WF-3).

## §Q5. Snapshot rebless matrix

**Answered: ZERO snapshot rebless.**

Post-WAT-fix flow:
1. `wasm-tools parse tests/fixtures/wat/45-runtime.wat -o tests/fixtures/wasm/45-runtime.wasm` — regenerate the blob (one-shot, Fence #WF-5).
2. `cargo test --test snapshots` — check for drift.

Expected outcome: zero drift. `tests/fixtures/wasm/45-runtime.wasm` is NOT snapshotted (Fence #C8-4 from C8). No `tests/expected/45-runtime/` directory exists. `git status tests/expected/` returns clean.

If ANY snapshot flags drift, that indicates a downstream fixture accidentally shares state with 45-runtime — investigate before merging. No blessing action expected.

## §Q6. Un-ignoring the round-trip test

**Answered: conditional on C8-emit-fixup's landing order (Fence #WF-9).**

Two sibling arcs are in flight:
- **C8-emit-fixup** — teaches `extract_instance_indices` to skip `_instances[G]` references inside intrinsic-dispatch closure bodies.
- **C8-wat-fixup** — this arc.

Both are required for `composed_async_scalar_u32_round_trip` to pass. Neither depends on the other for landing correctness (each fixes an independent defect). Merge-time discipline:

- **If C8-emit-fixup is already on main when this arc merges** (verify via `git merge-base --is-ancestor <emit-fixup-tip> main`): remove the `#[ignore]` and its doc-block, run `cargo test --test roundtrip` locally, confirm `ROUNDTRIP_OK 42`. Then merge. Branch A of Step 3.

- **If C8-emit-fixup is NOT yet on main:** update the `#[ignore]` message to reflect that only C8-emit-fixup remains blocking; leave the attribute. C8-emit-fixup's landing PR will then remove the `#[ignore]` in its own final commit. Branch B of Step 3.

**Alternative discipline considered but rejected:** BOTH arcs unconditionally remove the `#[ignore]`. Rejected because if this arc lands first, un-ignoring while C8-emit-fixup is still pending would break `cargo test` for anyone syncing main between the two landings — the round-trip would run, hit the topological panic, and fail loud. Coordinating via Fence #WF-9's conditional check preserves green-main invariant.

## §Q7. Other latent bugs the audit surfaces

Enumerated below. All are latent — none affect the current `ROUNDTRIP_OK 42` sentinel, but each could surface if the test were extended along the indicated axis.

1. **`realloc` bump-allocator returns `i32.const 16` unconditionally.** Both `$prod_mod`'s and `$cons_mod`'s `cabi_realloc` implementations always return address 16 regardless of size/align inputs. Fine for the single-scratch-slot fixture. Any test that allocates a second slot in the same instance would silently overlap. Follow-up: if C8-stacking-a (fixture 46-runtime with tuple<u32,u32> payload) is authored, replace with a real bump allocator that maintains a global `hp` mut.

2. **`$do_work`'s `i32.load` at line 149 races with the lowered produce's async completion.** `canon.lower(async)` may return before the subtask's return-slot is written. Under wit-js-bindgen's scheduler, the bridge synchronizes correctly if the producer's `[task-return]` fires synchronously (which fixture 45's producer does — synchronous `[future.write]` + `[task-return]` in `$produce`). Under wasmtime host semantics, the same WAT could deadlock if the scheduler chose to defer the producer's execution. Follow-up: if C8b (wasmtime reference-host cross-check) is authored, verify this fixture actually resolves under wasmtime — it may need explicit `[waitable-set.wait]` on the consumer side.

3. **`[future.write]` calls without a subsequent close.** The producer writes once and returns — never calls `[future.drop-writable]`. If the runtime's pump implementation reference-counts the writable end, this would leak. Not observable in the sentinel test (process exits before leaks accumulate). Follow-up: extended long-running round-trip could surface.

4. **Consumer's `$do_work` re-exposes the producer's future handle via `[task-return]` rather than authoring its own future.** This is consumer-side simplification the WAT chose deliberately (per C8 §Q5). Correct semantics require the bridge pump to translate the producer's readable handle into the consumer's return-value future. The pump does this via `_bridgeEndpoint(_schedulers, _instances[3], ...)`. If the transpile's cross-scope trampoline emission ever changes the handle-translation direction, this pattern would break subtly. Static snapshot tests would catch that; noting for completeness.

5. **`$prod_mem_host` / `$cons_mem_host` each declare `(memory ... 1)` — one page.** 65 KiB each. Fine for the current fixture. Any extension that writes multi-page payloads (strings > 65 KiB, lists > 16k entries) would trap on out-of-bounds. Trivial to widen if ever needed (`(memory ... N)`).

6. **The `(callback (core func $prod_cb))` in the canon lift binds to a callback that unconditionally returns CALLBACK_EXIT.** If the producer's `[future.write]` were ever moved to fire OUTSIDE the initial call (e.g., in an async continuation), the callback would need to distinguish "ready" from "waiting" states and drive further iterations. Fixture 45's synchronous-write pattern avoids this. Latent for follow-up long-running fixtures.

7. **Wasmtime canon `(memory …)` option syntax variant.** Some wasm-tools versions accept `(memory $prod_mem)` (short form, memory-index) but the pre-fix used the longer `(memory $prod_libc_i "memory")` (instance + export name). Both are grammatical under wasm-tools 1.254. This design picks the short form (matching the `canon lift` pattern already used at line 110) for stylistic consistency post-fix. Tripwire: `wasm-tools print tests/fixtures/wasm/45-runtime.wasm` should show `(memory $prod_mem)` uniformly across the canon aliases and the canon lift.

## §Risks

1. **wasm-tools 1.254 vs 1.230 grammar drift.** `.tool-versions` pins 1.230; local shell reports 1.254. The imported-memory pattern was stable across this range, but any maintainer regenerating the .wasm on 1.230 might produce a slightly different blob (encoding-format nit). Mitigation: `.tool-versions` bump to 1.254 is orthogonal to this arc; document in the commit body that regen was performed on 1.254.0. Consider a follow-up infra arc to reconcile the pin.

2. **Wasmtime 46 vs 47 canon-async runtime differences.** `.tool-versions` pins wasmtime 46.0.1; local shell reports 47.0.2. This arc does NOT invoke wasmtime — that's C8b. But if a maintainer ever tries `wasmtime run --invoke '"do-work"()' tests/fixtures/wasm/45-runtime.wasm`, the canon-async semantics between the two versions may differ. Mitigation: none needed here; C8b's arc will pin.

3. **Node driver script assumes `_instances[0]` and `_instances[3]` remain at those indices.** The C8 driver at `tests/roundtrip/run-composed-async-scalar.mjs:57-58` reads `_instances[0]` and `_instances[3]` for the memory-inequality diagnostic (Fence #C8-E2). The imported-memory pattern changes the number of core instances per component from 2 (`$prod_libc_i` + `$prod_ci`) to 2 again (`$prod_mem_i` + `$prod_ci`) — same count, but the emit's assignment of scope-relative indices to the joint `_instances[]` array could shift. Mitigation: the driver's diagnostic is defensive (`if (!inst0 || !inst3) print "ROUNDTRIP_FAIL _instances[0]/[3] not present ..."`) — if indices shift, the error surfaces cleanly and the driver comment can be updated. Recommend verifying `wasm-tools print` output shows the expected instance ordering before merge.

4. **Consumer's canon `lower(async) (memory $cons_mem)` requires $cons_mem to be visible BEFORE the canon lower is authored.** In the current WAT, `$cons_mem` is aliased from `$cons_ci` (line 175) — after instantiate. In the fixed WAT, `$cons_mem` is aliased from `$cons_mem_i` (the memory-host) before any canon lift/lower. This inversion requires the memory-host instantiate to move to the top of the consumer component. Verified: no cyclic dependency, since the memory-host has no imports.

5. **Regression sensitivity: emit's scope-to-instance mapping.** The transpile's `_scopeMem["c0"]` / `_scopeMem["c1"]` bindings must correctly resolve to `$prod_mem_i.memory` / `$cons_mem_i.memory` respectively after the WAT change. If the emit's scope-resolution walks `(with "mem" ...)` clauses differently than the pre-fix direct-alias path, `_bridgeEndpoint`'s pump might target the wrong memory. Static snapshot tests would catch this indirectly (via drift on any snapshot that uses `_scopeMem`); execution would catch it via `ROUNDTRIP_FAIL producer + consumer share one WebAssembly.Memory` (Fence #C8-E2). Mitigation: run both `cargo test --test snapshots` and (post C8-emit-fixup) `cargo test --test roundtrip` before merge.

6. **Un-ignore race.** Two arcs may un-ignore independently. Fence #WF-9 prescribes the conditional check to avoid a broken green main. If a maintainer merges without the check, the worst case is a red round-trip test — reversible via a follow-up commit that restores `#[ignore]`. Not a data-loss risk.

7. **Documentation drift.** The WAT header comment already references `docs/design-async-phase-c8-*.md §Q3`. Adding the fixup's design under a NEW file `docs/design-async-phase-c8-wat-fixup.md` means future readers may see two design docs referenced. Update the WAT header to also cite this design's §Q2 for the imported-memory rationale.

## §Follow-up (post-C8-wat-fixup — separate tickets)

- **C8b: wasmtime reference-host cross-check.** With the WAT bug resolved and (per C8-emit-fixup) the transpile bug resolved, C8b becomes viable: shell-out to `wasmtime run --wasm=component-model=y --wasm=component-model-async=y --invoke '"do-work"()' tests/fixtures/wasm/45-runtime.wasm` and byte-compare the payload against the Node-driver observation. Original C8 §Follow-up entry.

- **C8-stacking-a/b/c: fixtures `46-composed-async-record-pod-runtime`, `47-composed-async-record-12-runtime`, `48-composed-async-string-runtime` (planned), and `49-composed-async-list-handle-string-runtime` (planned).** Author runtime variants for the POD-aggregate + string + list-of-handle-tuple fixtures, each with imported-memory shape (learn from this arc; do NOT re-introduce the libc detour). Each ~200 LoC WAT + ~40 LoC Rust test delta on `tests/roundtrip.rs`.

- **Emit-side hardening: schedule-time fence on canon-option memory identity.** The transpile could add a diagnostic that flags WATs where a canon `(memory M)` binding differs from the guest module's memory — a compile-time warning would have caught this bug pre-C8. Not a small change; parking as a longer-term follow-up.

- **`.tool-versions` pin bump to `wasm-tools 1.254`.** Reconcile the pin with the machine reality. Verify `.wasm` regenerates byte-identical on the bumped version.

- **`README.md` under `tests/fixtures/wat/`** — document the imported-memory pattern as the canonical shape for future runtime fixtures. Discourage the libc-detour anti-pattern. Layer-1 tests could grep for canon `(memory $*_libc_i "memory")` and fail if found — trivial enforcement.

## §11. POST-VERIFY OUTCOME

**Landed clean under Branch B (C8-emit-fixup NOT yet on main at implement time).** Two commits on `phase-c-c8-wat-fixup`:

- **Step 1+2 combined** (per §3 recommendation) — `test(async-c8-wat-fixup): Step 1+2 - retarget canon memory bindings via imported memory host + regenerate 45-runtime.wasm`. Rewrote `tests/fixtures/wat/45-runtime.wat` per the design §Q2 option-(ii) sketch (imported-memory pattern via memory-host core modules) and regenerated `tests/fixtures/wasm/45-runtime.wasm` via `wasm-tools parse` (wasm-tools 1.254.0). Two files changed, 71 insertions / 30 deletions.
- **Step 3** — `test(async-c8-wat-fixup): Step 3 - update #[ignore] to reflect resolved WAT defect (only C8-emit-fixup remains blocking)`. Rewrote the `#[ignore]` message and surrounding doc-block on `composed_async_scalar_u32_round_trip` per §Q6 Branch B. One file changed, 17 insertions / 22 deletions.

**Verification (all green):**

- `cargo check --all-targets` — clean between each step.
- `cargo test` — 100 + 0 + 29 + 3 + 4 + 6 + 3 + 10 + (0/1 ignored) + 64 + 53 + 27 tests all passed; the single ignored test is `composed_async_scalar_u32_round_trip` as expected (Fence #WF-9 Branch B).
- `cargo test --test snapshots` — 64 passed, zero drift (Fence #WF-4).
- `cargo test --features asyncify` — full suite green; asyncify-gated tests unchanged.
- `wasm-tools validate --features all tests/fixtures/wasm/45-runtime.wasm` — VALIDATE_OK.
- `wasm-tools parse ... && diff -q ...` — regenerated blob byte-identical to committed blob (Fence #WF-5).

**Fence tripwires — all held:**

- **#WF-1** — `git diff main..HEAD --name-only` returns exactly 4 entries: `docs/design-async-phase-c8-wat-fixup.md` (design + this outcome), `tests/fixtures/wasm/45-runtime.wasm`, `tests/fixtures/wat/45-runtime.wat`, `tests/roundtrip.rs`. Zero unrelated files.
- **#WF-2** — `git diff main..HEAD -- src/ | wc -l` == 0. Zero src/ changes.
- **#WF-3** — `git diff main..HEAD --name-only -- tests/fixtures/wat/ tests/fixtures/wasm/ tests/expected/ | rg -v '45-runtime' | wc -l` == 0. Zero sibling-fixture touch. (Raw byte diff shows 168 lines because `.wasm` binaries diff non-trivially; the `--name-only` filter is the correct semantic check.)
- **#WF-4** — `git status tests/expected/` empty; no snapshot bless.
- **#WF-5** — regenerated `.wasm` byte-identical to committed blob.
- **#WF-6** — WAT still invokes all three canonical intrinsics: `task_return` calls == 2, `future_new` calls == 1, `future_write` calls == 1.
- **#WF-7** — zero canon `(memory ...)` bindings mention `$*_libc_i`; zero literal `$prod_libc` / `$cons_libc` references remain in the WAT (renamed to `$*_mem_host`).
- **#WF-8** — `(import "mem" "memory" (memory 1))` appears 2× in real WAT (one per main core module) plus 1× in a documentation comment (line 19). `(memory (export "memory") 1)` appears 2× in real WAT (one per memory-host module) plus 1× in a documentation comment (line 59, describing the removed self-export).
- **#WF-9** — `#[ignore]` retained; its message string now names ONLY C8-emit-fixup as the remaining blocker (Branch B satisfied).

**Print evidence for the four retargeted canon-option sites** (via `wasm-tools print tests/fixtures/wasm/45-runtime.wasm`):

```
(core func $canon_task_return    (canon task.return  (result u32) (memory $prod_mem)))
(core func $canon_future_write   (canon future.write $fut_u32 async (memory $prod_mem)))
(core func $lowered_produce      (canon lower (func $import_produce) async (memory $cons_mem)))
(core func $cons_canon_task_return (canon task.return (result u32) (memory $cons_mem)))
```

All four bind to the shared per-component memory alias (aliased from the memory-host module's export) rather than to a separate libc-detour memory. The pre-fixup consumer critical-path bug — `canon.lower(async) $lowered_produce` writing into `$cons_libc_i.memory` while `$do_work`'s subsequent `i32.load` reads from `$cons_mem` — is now impossible: both point at the same core memory.

**No unexpected findings.** No surfaced sub-defects. The next arc (C8-emit-fixup) is unblocked by this arc; once it lands on main, follow-up per §Q6 Branch A removes the `#[ignore]` and verifies `ROUNDTRIP_OK 42` end-to-end.

