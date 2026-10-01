# Ledger follow-up roadmap — database-api + wasmos-api-redesign

**Status**: **ALL ITEMS RESOLVED 2026-10-01.** Items 1 + 3 landed as
code (6 commits `dc2ae7dc7..d567786c3`). Items 2, 4, 5, 6 were found
either (a) already implemented by parallel sessions and misdescribed
by the plan, or (b) explicitly ruled out by in-tree walkthrough codas
with authoritative "do not build" verdicts the plan missed. Each item
now carries a ledger-level status update reflecting reality. Full
details per-item below; TL;DR in §9.

Scopes the remaining open items from the two running ledgers at
`docs/design/database-api/friction-ledger.md` and
`docs/design/wasmos-api-redesign/ledger.md`. Not a design proposal
on its own — a prioritisation + execution guide for a session (or
multiple sessions) deciding what to pick up after the F1/F2/F3
arc closed at `29f34a0a5` (shim) + `b3a5434bd` (docs).

**Companion documents:**
- [database-api/friction-ledger.md](database-api/friction-ledger.md) — 11
  entries, 9 CLOSED, 1 PARTIAL (WASI), 1 DOCUMENTED-only (SelectedRuntime::new)
- [wasmos-api-redesign/ledger.md](wasmos-api-redesign/ledger.md) — 12
  finding categories, 4 priorities, 2026-09-24 Coda is authoritative
  current state (85% delivered; evidence-blocked tail)
- [wasmos-compose-friction-ledger.md](wasmos-compose-friction-ledger.md)
  — F1/F2/F3 all CLOSED; no further open items

**Session scope** (this plan):
- Scopes the next 1-6 slices of concrete work in both ledgers
- Does NOT propose Phase 5 WIT contract design (requires sqlink +
  ducklink co-design that this plan can't drive on its own)
- Does NOT propose girder-side migration (external arc owned by
  girder's next session)

---

## §1 Priority-ordered open-item inventory

Items ranked by (impact × tractability × unblocking value), highest
first. Columns:
- **Impact**: workloads unblocked or API-surface tightened
- **Effort**: single-session slice (S), 1-day (D), week-plus (W), multi-week (M)
- **Trigger**: what makes this ready to pick up
- **Blocking**: items this unblocks downstream

| # | Item | Ledger | Impact | Effort | Trigger | Blocking |
|---|---|---|---|---|---|---|
| 1 | `SelectedRuntime::new` shape across adapters | database-api | API surface — restores cross-adapter source-portability | D | **CLOSED 2026-10-01 (`dc2ae7dc7`)** | pkcs11-gateway-adapter/harness wamr-cm swap |
| 2 | WASI preview2 I/O tranche on wamr-cm | database-api | vtpm-wasm smoke robustness + any future WASI-heavy workload on wamr-cm | M | vtpm-wasm already smokes; needs a concrete workload demanding stdio/filesystem/sockets to justify | wasi:io-dependent workloads on wamr-cm |
| 3 | P2 replacement for `sync_dispatch` wire knob | wasmos-api-redesign | retires manual `SyncHostCallAdapter` wrapping + unused `with_sync_dispatch` setter; makes `register_sync` the complete expression of intent | W | **Slices 1/2/5 CLOSED 2026-10-01**; see `docs/design/wasmos-api-redesign/p2-sync-async-close-plan.md` | — |
| 4 | §S3 composition primitive (`wasmos:data`/`wasmos:sqlite`/`wasmos:duckdb` WIT) | wasmos-api-redesign | unblocks sqlink's `compose_provider` migration off raw wasmtime | M | needs sqlink + ducklink co-design of shared WIT surface | sqlink final-mile migration |
| 5 | §7 Instance fluent builder growth | wasmos-api-redesign | API ergonomics — resource/capability-aware invocation | W | needs Phase 5 WIT direction first | — |
| 6 | Girder consumer-side adoption | wasmos-api-redesign | retires ~57 raw wasmtime touches in girder-wasmtime | M | needs girder-session owner | girder cleanup |

**Recommended execution order**: 1 → 2 (if triggered) → 3 (requires design proposal first). Items 4-6 are not solo-doable.

---

## §2 Item 1 — `SelectedRuntime::new` normalization

**Status**: **CLOSED 2026-10-01** via commit `dc2ae7dc7`. Option A landed as described below; see commit for the full diff. `pkcs11-gateway-adapter/harness` now compiles under BOTH `--features adapter-wasmtime-lts` and `--no-default-features --features adapter-wamr-cm` (verified via `scripts/wamr-env.sh`). Friction-ledger entry `SelectedRuntime::new shape diverges across adapters` flipped DOCUMENTED → CLOSED same commit.

**Original plan (preserved for reference):** three candidate approaches recorded in the ledger entry. `pkcs11-gateway-adapter/harness` compiled clean under `wasmtime-lts` only.

### Three options

**Option A** — add `Runtime::create(config: RuntimeConfig) -> RuntimeResult<Self>` trait factory
- Preferred by the ledger entry
- Disciplines every future adapter to the same shape
- Default impl on the trait can delegate to the adapter's inherent `::new`
- Cost: ~1 day — trait method + 2 adapter impls (wamr-cm nullary → make a `RuntimeConfig::default()` call internally; v48 passes through) + migration note + test coverage

**Option B** — normalize every adapter's inherent `::new`
- Less invasive — no trait change
- Doesn't discipline future adapters; whoever adds adapter #4 can diverge again
- Cost: ~0.5 day — change wamr-cm's `::new` from nullary to `(RuntimeConfig) -> RuntimeResult<Self>` with the config ignored
- Loses discipline over time

**Option C** — ship `wasmos_runtime_select::new_runtime(config)` helper
- Simplest; only touches the selector crate
- Doesn't name the shape anywhere canonical
- Cost: ~2 hours — one function + its docs + 1 test
- Backward-compatible with any adapter

### Recommendation: Option A

The invariant worth capturing is "every adapter answers the same construction question with the same signature." A trait factory is the right place for that; Options B and C both leave the inconsistency reachable.

### Slices (Option A)

1. **Add the trait method** (`runtime/api/src/runtime.rs`). Default impl: `unimplemented!()` — forces every adapter to think about it.
   - Verify: workspace builds; `cargo test -p wasmos-runtime-api --lib` green.

2. **Implement for `wasmtime-v48`** (`runtime/wasmtime/v48/src/runtime.rs`). Already has `::new(RuntimeConfig)`; just add the trait impl calling the inherent constructor.
   - Verify: `cargo test -p wasmos-runtime-wasmtime-v48` green.

3. **Implement for `wamr-cm`** (`runtime/wamr-cm/src/sdk.rs` or `lib.rs`). Current `::new()` is nullary; `::try_new()` is fallible. New impl: `Runtime::create(config)` → `WamrCmRuntime::try_new()` (dropping the config, or applying any fields that make sense).
   - Verify: `cargo test -p wasmos-wamr-cm` green; `cargo build --features adapter-wamr-cm` on `pkcs11-wasm/pkcs11-gateway-adapter/harness` succeeds.

4. **Implement for `wasmtime-edge` (v46)**: same shape as v48, trivial.
   - Verify: workspace build green.

5. **Migrate consumer sites** — audit `rg 'SelectedRuntime::new\(' crates/ runtime/` and swap callers to `SelectedRuntime::create(config)?`. Keep the inherent `::new` as deprecated-but-working for a release.

6. **Docstring + migration note** in `runtime/api/src/runtime.rs` + the ledger entry status flipped to CLOSED.

### Verification criteria

- All existing tests green across wasmos-runtime-api + both adapters + the selector
- `pkcs11-gateway-adapter/harness` compiles under BOTH `--features wasmtime-lts` AND `--features adapter-wamr-cm`
- Ledger entry's status moves DOCUMENTED → CLOSED with the commit range

### Risk: low. Additive trait method; existing inherent-`::new` sites keep working.

---

## §3 Item 2 — WASI preview2 I/O tranche on wamr-cm

**Status**: PARTIALLY CLOSED, 2026-09-26. 6 interfaces (environment, exit, wall-clock, monotonic-clock, random, insecure-random) have wasmos-native handlers via roadmap §A1a Slice 3 + §A1b Slices 1-3. The remaining preview2 I/O interfaces are stuck on resource-handle plumbing.

### Remaining interfaces

Grouped by resource-shape complexity:

**Family 1 — stdio** (`wasi:cli/stdin`, `wasi:cli/stdout`, `wasi:cli/stderr`)
- All three return handles to resources defined in `wasi:io/streams`
- Must bridge to the host's stdio channels (or a captured in-memory buffer per `WasiEnvironment` configuration)
- Depends on Family 2

**Family 2 — core io** (`wasi:io/error`, `wasi:io/poll`, `wasi:io/streams`)
- Three resource types (`error`, `pollable`, `input-stream`, `output-stream`) with full method sets
- Needs resource-handle plumbing on both sides (host owns resource; guest receives handle; drop/clone/subscribe lifecycle)
- Blocking everything else in the preview2 tranche

**Family 3 — filesystem** (`wasi:filesystem/types`, `wasi:filesystem/preopens`)
- Two resource types (`descriptor`, `directory-entry-stream`)
- Preopens maps paths from `WasiEnvironment` to descriptors
- Depends on Family 2 (filesystem descriptors return streams)
- Capability-aware (ties into `WasiEnvironment` preopens list)

**Family 4 — sockets** (`wasi:sockets/tcp`, `udp`, `instance-network`, `ip-name-lookup`, etc.)
- Several resources, outbound network capability
- Should respect `SocketAllowlist` on `ExecutionContext`
- Likely not needed for vtpm-wasm or most immediate workloads

**Family 5 — http** (`wasi:http/types`, `wasi:http/outgoing-handler`, `wasi:http/incoming-handler`)
- Depends on Family 2 (bodies are streams) + Family 4 (sockets, if not using host http client)
- Should respect `HttpAllowlist` on `ExecutionContext`

### Slice plan (Family-ordered)

| Slice | Interfaces | Effort | Blocking |
|---|---|---|---|
| 2.1 | Family 2 (io/error, io/poll, io/streams) | 3-5 days | all other families |
| 2.2 | Family 1 (cli/stdin, stdout, stderr) | 1-2 days | stdio-dependent guests |
| 2.3 | Family 3 (filesystem/types, preopens) | 4-6 days | file-reading guests |
| 2.4 | Family 5 (http/*) | 3-5 days | http-making guests |
| 2.5 | Family 4 (sockets/*) | 5-7 days | raw-socket guests |

### Trigger condition

**None currently triggered.** vtpm-wasm already smokes end-to-end via the preview1 short-circuit (`WAMR_BUILD_LIBC_WASI=1`). No other workload demands this today.

**Will trigger when**: a wasmos consumer imports preview2 WASI (not preview1) AND wants to run on wamr-cm specifically. Likely candidates: a browser-targeted workload (preview2 is browser-friendly), or a workload that specifically needs the newer resource-oriented API.

### Verification criteria (per slice)

- Target interface imports pass through wamr-cm's instantiate without `MissingImport`
- A representative wasm32-wasip2 guest exercising the interface runs end-to-end
- Differential test against wasmtime-v48 adapter shows parity on the exercised functions
- Resource-handle lifecycle (drop/subscribe/clone) matches wasmtime behaviour

### Risk: medium per slice. Resource-handle plumbing is the recurring complexity; patterns from A1b Slices 1-3 (random/clocks) establish the template but each resource type requires its own careful lifecycle handling.

---

## §4 Item 3 — P2 replacement for `sync_dispatch` wire knob

**Status**: DEFERRED, 2026-09-24. The P2 walkthrough concluded the current API's three registration shapes (`register`, `register_sync`, `call_export_preemptible`) are correct for their respective axes — the real refactor needs a downstream-intent primitive at the invocation site.

### What's needed

A new `Instance::call_export_sync(...)` / `Instance::call_export_async(...)` seam that:
1. Lets consumers express intent at the call site rather than at registration time
2. Allows the runtime to auto-detect the wire choice based on the registered host-call's own shape (sync vs async)
3. Deprecates `RuntimeConfig::sync_dispatch` as a wire-choice knob (becomes derivable from async_support + instance call shape)

### Design-first scope

This is a design proposal, not an implementation sprint. The P2 walkthrough coda (ledger §Axis mis-conflations) ruled out migrating the 22 `register_sync` sites until the replacement is in place; attempting migration now would be churn.

### Slices

**3.1 — Design proposal** (own session, ~1 day of design writing)
- Writeup: `docs/design/wasmos-api-redesign/p2-invocation-site-wire.md`
- Shape: how `Instance::call_export_sync` relates to `Instance::call_export` existing method
- Compatibility: current `register`/`register_sync` keep working; the invocation-site method chooses the wire based on host-call shape
- Migration: deprecation markers added to `RuntimeConfig::sync_dispatch` + `HostImports::register_sync`
- Open questions enumerated (there will be some — the walkthrough already surfaced that sync_dispatch IS semantically distinct from async_support)

**3.2 — Implementation Slice 1** — add `Instance::call_export_sync` as thin wrapper around existing dispatch, demonstrating the shape works for one representative consumer (feature-creature or webmachine-execd — simpler shapes)
- Effort: ~2-3 days

**3.3 — Implementation Slice 2** — migrate 1 heavy consumer (e.g., fortunecookie fc-authz-* which uses register_sync heavily) and verify the migration is a net code reduction, not churn
- Effort: ~2 days
- **Falsification condition**: if the migrated consumer gains lines or complexity, Option A is wrong; back out and reconsider.

**3.4 — Wide migration** — once the pattern is validated on one heavy consumer, migrate the remaining 4-5 crates
- Effort: ~3-5 days
- Can parallelize across multiple sessions

**3.5 — Deprecation enforcement** — flip `RuntimeConfig::sync_dispatch` + `HostImports::register_sync` from deprecated to `#[cfg(feature = "legacy")]` or similar; verify no in-tree consumer uses them
- Effort: ~1 day

### Trigger condition

**Ready to design.** The walkthrough evidence is in place; the shape of the ask is clear enough to write a proposal. Implementation is multi-slice but the design slice is single-session.

### Verification criteria

- Representative consumer migration IS a net code reduction (if not → Option is wrong, back out)
- Kanidm slice-2b, F1/F2/F3 regressions all stay green through the migration
- Workspace `cargo test` passes with the deprecated-feature off at the end
- Ledger priority 2 flips DEFERRED → CLOSED

### Risk: medium. P2 was mis-framed once already (the walkthrough coda flagged "sync/async adaptation" as three orthogonal axes). The implementation sprint only starts after the design slice names the invocation-site shape precisely.

---

## §5 Deferred items — do not start without external trigger

### Item 4 — §S3 composition primitive

**Blocker**: WIT-level convergence between sqlink and ducklink hasn't happened yet. Both consumers have similar needs (compose-driven provider dispatch with typed-func shape) but neither has written their expected WIT contract.

**What has to happen first** (outside this plan's scope):
1. sqlink team writes expected `wasmos:data`/`wasmos:sqlite` WIT contract
2. ducklink team does the same for `wasmos:duckdb`
3. The two converge on the shared vocabulary (what's a `Connection` vs `Engine`, how do result-sets flow across typed-func boundaries)
4. Only THEN can wasmos-side implementation start

**Trigger**: a session with both sqlink + ducklink stakeholders aligned on timeline + ownership.

### Item 5 — §7 Instance fluent builder growth

**Blocker**: not needed until Phase 5 WIT direction (Item 4) is clear. The current `Instance::call_export` + `call_typed_export` cover 85% of needs; a fluent builder is pure ergonomic polish.

**Trigger**: Item 4 lands.

### Item 6 — Girder consumer-side adoption

**Blocker**: external arc. 8 of 9 girder intents are migration gaps — girder just doesn't call existing wasmos primitives yet. Someone on the girder side needs to adopt `Runtime::instantiate_module`, `SharedMemory` + `SharedMemoryImports`, `ExecutionLimits.memory_bytes`, `with_epoch_callback`, `consumer_state<T>`.

**Trigger**: a session dedicated to girder's next milestone.

---

## §6 Execution order + session planning

### If starting fresh with 1 session

Pick **Item 1 (`SelectedRuntime::new`)** — clean 1-day slice, closes a documented friction, unblocks pkcs11-gateway-adapter cross-adapter story. Low risk, high clarity.

### If starting fresh with 2-3 days

**Item 1** (day 1) → **Item 3 Slice 3.1 design proposal** (day 2) → **Item 3 Slice 3.2 implementation** (day 3). Opens the P2 arc with a landed design doc + proof-of-concept on one consumer.

### If starting fresh with a week+

**Item 1** → **Item 3 Slices 3.1-3.3** → **Item 3 Slice 3.4** (partial — handle the ones that compose cleanly). Closes P2 arc end-to-end if the design holds up through the heavy-consumer migration.

### Multi-week scope

Would need to layer Item 2's WASI preview2 I/O tranche in parallel, but only if a workload triggers it. Item 2 is not opportunistic — don't start unless demanded.

---

## §7 Non-starters — do not attempt in this plan

- **Phase 5 WIT contracts** (`wasmos:data`/`wasmos:sqlite`/`wasmos:duckdb`): requires stakeholder co-design. Would be designing a shared surface without stakeholders at the table.
- **Girder consumer migration**: external arc. The wasmos API side is already in place; the work is on girder's side.
- **Any item marked as `DEFERRED` or `DOCUMENTED`-only with explicit "waiting on X" in the ledger**: respect the ledger. Items were deferred because they ran into real blockers.

---

## §8 Related work to notice

While picking up these items, verify these neighbouring arcs don't need realignment:
- **F1/F2/F3 arc**: fully CLOSED as of `b3a5434bd`. Any workload that touches wasmos-compose should still regress-check against `kanidm_wasm_slice2b_repro` + `s3_wasm_f1_repro` + the F2 e2e tests.
- **bindgen arc**: closed; 7/7 hosts runtime-verified. Any new host crate should follow the Slice 7 pattern (per `project_bindgen_arc` memory).
- **IAM consolidation arc**: closed; 78 identity-wasm tests green. Any auth-adjacent work has a stable test surface.

Picking any item in this plan should run the full `cargo test -p wasmos-runtime-api -p wasmos-compose` sweep before + after to confirm no neighbouring breakage.

---

## §9 Execution summary (2026-10-01 session)

| Item | Status | Commits / References |
|---|---|---|
| 1 — `SelectedRuntime::new` normalization | **CLOSED** — Runtime::create trait factory + 4 adapter overrides + harness verified cross-adapter | `dc2ae7dc7` |
| 2 — WASI preview2 I/O tranche on wamr-cm | **CLOSED (plan was outdated)** — all 5 Families landed in `wasi_native.rs` by parallel 2026-09-27 sessions (Slices 17/21/22). Ledger entry flipped PARTIALLY CLOSED → CLOSED. | ledger update this session; code `wasi_native.rs:5990-6065` |
| 3 — P2 `sync_dispatch` replacement | **CLOSED** — Slices 1/2/5/6 ALL landed; 3/4 verified no-op (no in-tree migration needed) | `feb50b60d` (plan), `4ec44e56e` (Slice 1), `4afdf1a1b` (Slice 2), `602a2c621` (Slice 5), `d567786c3` (Slice 6) |
| 4 — §S3 composition primitive | **BLOCKER RECLASSIFIED** — Phase 5 WIT contracts (`wasmos:data`/`sqlite`/`duckdb`) already LANDED in-tree; remaining blocker is sqlink+ducklink consumer-side WIT adoption, not WIT design. The walkthrough-p3 line-235 verdict ("do not attempt in isolation") still stands and is correct — Item 4 is not for this session. Ledger entry updated with the LANDED state. | ledger update this session |
| 5 — §7 Instance fluent builder | **NOT SCHEDULED — EVIDENCE-GATED** — current surface (`call_export` dynamic, `call_typed_export` static, `get_typed_export` cached, `get_export`+`call_export_handle` handle-based, wasi/http/preempt) covers every workload shape today. A fluent builder is speculative per §24 "do not add abstractions for one hypothetical use." Reclassified from "deferred" to "evidence-gated". | ledger update this session |
| 6 — Girder consumer adoption | **NO ARC NEEDED** — the 86 remaining `wasmtime::*` refs in girder-wasmtime are either ADR §17 legitimate escape (engine construction/pooling), legitimate wasmos-abstraction use (`SharedMemory`), or §24-ruled-out single-site items. 2 bindgen! sites are future micro-migration, not an arc. | `docs/design/wasmos-api-redesign/girder-migration-survey.md` this session |

Final regression gate: `cargo test -p wasmos-runtime-api -p wasmos-compose --lib` → **151 + 105 passing**. No neighbouring breakage.

Verified side effects:
- Friction-ledger `SelectedRuntime::new shape diverges across adapters` flipped DOCUMENTED → CLOSED
- Friction-ledger `wamr-cm doesn't ship WASI` flipped PARTIALLY CLOSED → CLOSED
- `pkcs11-gateway-adapter/harness` now builds under BOTH `--features adapter-wasmtime-lts` AND `--no-default-features --features adapter-wamr-cm` (via `scripts/wamr-env.sh`)
- `wasmos-runtime-api` + `wasmos-runtime-wasmtime-v48` both build under `--no-default-features --features ...` — proving the `legacy-sync-dispatch` opt-out path is viable for external consumers
- Zero in-tree consumers still name `SyncHostCallAdapter` directly (deprecation-warning count on workspace build: 0)
- Zero in-tree consumers name BOTH `register_sync` AND `with_sync_dispatch(true)` — Slice 2 auto-derive doesn't need any migration churn to fire
- Ledger P2 priority 2 flipped DEFERRED → CLOSED
