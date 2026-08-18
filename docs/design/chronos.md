# Chronos — Design Decisions

Companion to `docs/adr/ADR-0015-chronos-scheduler.md`. Consolidates the design work that became ADR-0015. Read together with `chronos-addendum.md` (which applies findings from three integration audits and adjusts several decisions here — see the addendum's §Corrections).

Grounded in: the Chronos design spec, a survey of `~/git/wasmos` integration points, and a read of ADR-0013 + the existing `wasmos-scheduler` crate.

---

## Framing decisions (resolved this session)

### F1. Chronos lives inside the `wasmos` workspace, not as a sibling repo

**Decision.** Add `crates/wasmos-chronos` inside `~/git/wasmos`. Abandon `~/git/wasmos-chronos` as a working directory (delete or leave a `README.md` redirect).

**Why.** ADR-0013 §Wiring commits to workspace-internal path deps: `wasmos:host/kv`, `ProcedureDispatcher`, the `wasmos-init` boot phases, `wasmos-capability-authority`. A sibling repo fights that discipline. `wasmos-runtime` → scheduler boot arrow is a workspace concern.

**Consequence.** Chronos's release cadence is coupled to `wasmos`. That is the correct coupling — Chronos is a core WasmOS service, not an app-layer add-on.

### F2. `wasmos-scheduler` stays alive as a compatibility adapter

**Decision.** Keep the existing crate. Continue its Slice-S3/S4/S5 rollout **only for what makes it a stable compatibility layer** (cron parsing, persistence, capability enforcement — because callers rely on the `wasmos.scheduler.*` procedure surface). Do **not** invest S6 (WIT world) into `wasmos-scheduler`; that work moves to Chronos.

**Adapter shape.** `wasmos.scheduler.*` procedures become thin translators onto `wasmos.chronos.*` once Chronos ships equivalent procedures. External principals holding `wasmos:scheduler/admin` and `wasmos:scheduler/read` grants (per ADR-0012) keep working.

**Open.** Does the compat adapter forward *arguments as-is* (accept the current stringly `schema.procedure` + JSON-args, translate to a Chronos `invocation-target::service`) or *require callers to migrate*? Recommendation: forward as-is. External capability grants and integration tests survive.

### F3. WIT package: `wasmos:chronos@0.1.0`

**Decision.** Avoids collision with the `wasmos.scheduler.*` procedure namespace. Reserves room for `wasmos:scheduler` to become the compat-only, procedure-surface-only package if we ever formalize its WIT.

---

## §44.1 Timestamp type

**Decision.** Reuse the existing `wasmos_scheduler::Clock` trait (or hoist it into a shared crate — see D1 below) and the `wasmos:host/timers` monotonic-nanoseconds type. Do **not** introduce a `datetime` record.

Concretely:
- Wall-clock: `u64` unix seconds (matching `Clock::now_unix()` today) — or `u128` unix nanoseconds if we want single-representation for both seconds- and sub-second-precision schedules.
- Monotonic: `u64` nanoseconds via `wasmos:host/timers.monotonic-now-nanos`.
- WIT surface: expose durations as `u64` nanoseconds (matches `wasmos:host/timers.wait-for-nanos`) or as `record duration { seconds: u64, nanoseconds: u32 }` if we want WASI-style. **Recommendation:** `record duration { seconds: u64, nanoseconds: u32 }` for readability; internal storage is `u128 ns` for arithmetic.

**Why not WASI wall-clock types directly.** Existing wasmos code has settled on bare integer times. Adopting WASI types now creates conversion tax everywhere without benefit.

**Why not a new WasmOS datetime record.** Nothing in the workspace uses one; introducing it is a cross-cutting change out of scope for Chronos.

**Open.** IANA timezone in schedules is stored as `string` (per Chronos §8.4), resolved at next-fire calculation. No shared timezone type needed.

---

## §44.2 Cron library

**Decision.** Not yet — this needs a small prototype before commitment. Two shortlisted paths:

1. **`cron` crate (0.12+) + `chrono-tz`.** Battle-tested parser, supports five-field. Timezone applied externally via `chrono-tz`. Well understood, but pulls in `chrono`.
2. **`saffron` or `croner` crate.** Lighter, some support seven-field, but less maturity.

Requirements from Chronos §8.4–§8.6 that gate the choice:
- Deterministic next-fire (no host-timezone dependence)
- IANA timezone input, DST hooks (nonexistent + repeated time policies)
- Bounded search (no infinite loops on pathological expressions)
- Standard five-field for Phase 1; six-field (Quartz) optional later

**Recommendation for prototype.** Start with `cron` + `chrono-tz`. Wrap in a `chronos-calendar` crate that exposes only `next_fire_after(&Schedule, now: Instant) -> Option<Instant>` so we can swap parsers later.

**Open.** Does `wasmos-runtime` already pull in `chrono`/`time`? If not, the added dep is real. Prototype must confirm compile size impact on `wasm32-wasip2`.

---

## §44.3 SQLite / SQLink integration

**Decision.** Use SQLink from day one via `sqlite-component-core` (already path-dep'd from `wasmos-runtime`). Do **not** ship a KV-first store, even though ADR-0013 Slice-S3 targets KV — Chronos's data model requires conditional updates, unique constraints, and transactional occurrence-insertion + cursor-advance that KV does not naturally provide.

**Divergence with ADR-0013 Slice-S3.** ADR-0013 has `wasmos-scheduler` moving to `wasmos:host/kv`. Chronos moves the *durable* store to SQLite. `wasmos-scheduler` (compat adapter) can either (a) also move to SQLite via Chronos, (b) stay on KV since its scope is narrower. Recommendation: (a), because Chronos is the eventual truth.

**Schema.** Adopt Chronos spec §19.4 tables directly. Index set from §19.4. Serde-JSON payloads for schedule/target/identity/policy/placement/metadata (matches existing wasmos serde-with-tag convention).

**Browser story.** SQLite bundles native code; not browser-safe. Chronos §5 mentions "browser WasmOS" as a target environment, but Phase 1 targets native only. Browser adapter is deferred to Phase 5 (spec §41) — decision: browser store abstraction lands then, not now. Chronos-in-browser Phase 5 will likely need a wasm-sqlite build or an IndexedDB-backed adapter.

**Open.** Does SQLink support the exact query shapes Chronos needs (`INSERT ... WHERE NOT EXISTS`, conditional `UPDATE ... WHERE version = ?`, range scans with `ORDER BY next_fire_at LIMIT`)? Confirmed present at C level; SQLink Rust wrapper API needs a 30-minute audit before Phase 1 crate work.

---

## §44.4 Worker invocation protocol

**Decision.** One logical dispatch protocol, single transport for Phase 1: **`ProcedureDispatcher` in-process**. Girder and Zenoh transports layer on top later (Phases 3–4) without changing the Chronos-facing API.

**Concretely.**
- Chronos's `invocation-target::service(...)` (spec §9.3) binds to a `wasmos_sql_types` procedure call. Phase 1 supports **only** this target. Trivially maps to `ProcedureDispatcher::execute_call`.
- Chronos's `invocation-target::component(...)` (spec §9.1) is Phase 3+ once the component-manager exposes a stable "invoke exported function by name" call. Component targets typed in WIT from day one, but rejected at `create-job` in Phase 1 with a structured `unsupported-target` error.
- Chronos's `invocation-target::actor(...)` (spec §9.2) is Phase 3+ pending Girder runtime wiring (survey noted: catalogue only today, no runtime).

**Sync↔async bridge.** Chronos runs its own async engine (like `wasmos-scheduler` does — `mpsc + oneshot + block_in_place`). `ProcedureDispatcher` calls from the engine into the dispatcher are async. Sync procedure entry points bridge back via the same mechanism as today.

**Rejected: all-Girder dispatch.** Puts a not-yet-wired dep on the critical path. Rejected: dedicated Zenoh-only protocol. Zenoh is missing from wasmos entirely; committing to it before it exists is speculative.

---

## §44.5 Capability persistence

**Decision.** Use `wasmos-capability-authority` directly. **No Wafer / FortuneCookie / Citadel abstraction** — those are aspirational in the spec, not present in wasmos.

**Concretely.**
- Chronos's `execution-identity.capability-set: string` (spec §10, §28) becomes a **grant UUID** into `wasmos-capability-authority`'s grant table.
- Capability name grammar per ADR-0012: `wasmos:chronos/admin` (mutations), `wasmos:chronos/read` (reads), and per-target grants like `wasmos:chronos/dispatch@target=wasmos:zerofs/snapshots.create`.
- Revocation: Chronos consults the authority at dispatch time. Revoked grants transition queued executions to `blocked` (spec §10.2, §18); running executions follow revocation policy.
- **Enforcement gap today.** Survey noted: capability checks are permissive in `wasmos-scheduler` (Slice-S5 pending). Chronos should ship enforcement from day one — capability-authority is available, `wasmos-scheduler` just hasn't wired it.

**Open.** Does the authority's grant model expose the caveats Chronos §10.1 needs (allowed function, argument constraints, expiration, max executions, placement restrictions)? Survey noted: grants have `principal + capability + constraints (JSON) + ttl_secs + exact-JSON-equality matching`. Argument constraints and max-execution counters likely need to live in Chronos itself, referencing the grant.

---

## Additional decisions surfaced by the overlap map

### D1. Integration model: ProcedureProvider now, WIT world at Slice-S6-equivalent

Chronos ships as a Rust `ProcedureProvider` (mirroring how every wasmos service integrates today) exposing `wasmos.chronos.*` procedures. This is the *only* way to be reachable from SQL, the audit log, and the boot graph.

**Later**, Chronos additionally exports a `wasmos:chronos@0.1.0` WIT world (per spec §28), consumable by wasm-component clients. This matches ADR-0013 §Rollout S6 intent and is the reason Chronos deserves a new crate rather than an in-place rewrite.

**Consequence.** Spec §28's WIT is the *external component-facing surface*; internally Chronos speaks `wasmos_sql_types::Value` and `ProcedureProvider`. Both surfaces map to the same core state machine.

### D2. Data model additions vs the existing crate

Introduce **all six Chronos core types** (Job, JobRevision, Occurrence, Execution, Attempt, Claim) and all seven policy sub-records from day one. `wasmos-scheduler::Firing` does *not* map to any of these directly — it is a post-hoc dispatch record; Chronos's Execution is a lifecycle-tracked entity.

Deterministic occurrence IDs (spec §7.3) — `hash(job_id || revision || scheduled_at)` — land in Phase 1; without them, restart-recovery duplicate suppression breaks.

### D3. Where the shared `Clock` trait lives

Options: leave in `wasmos-scheduler` (Chronos re-uses via dep), hoist to a new `wasmos-clock` or `wasmos-time` crate, or Chronos defines its own. **Recommendation:** hoist to `wasmos-time` (small, `no_std + alloc`, deps-free crate). Both schedulers and future services (retention compactor, capability TTL enforcement, audit rotation) will want it.

### D4. Distribution phases stay speculative

Chronos spec §§25 (OpenRaft), 26 (Continuity), 27 (Girder), and browser §24 are Phases 3–6. Phase 1 doc/code:
- **Types** for distributed concerns (claims, lease epochs) land in Phase 1 as fields defaulted for single-node.
- **Protocol implementations** stay absent until their substrates exist (OpenRaft is not in wasmos at all; Zenoh is not in wasmos at all; Girder has a catalogue but no runtime).
- Do **not** design distributed protocols now that we cannot exercise.

### D5. Fate of `~/git/wasmos-chronos`

The sibling directory is now abandoned. Options: (a) `rm -rf`, (b) leave a `README.md` that redirects to `~/git/wasmos/crates/wasmos-chronos`. Recommendation: (b), one-line stub so future-you doesn't wonder why the directory exists.

---

## What Phase 1 looks like after these decisions

Reduced from spec §41 Phase 1:

- New crate `crates/wasmos-chronos/` inside `~/git/wasmos`, layout per spec §40 but slim: `chronos-types`, `chronos-calendar`, `chronos-core`, `chronos-store` (SQLite-backed via SQLink), `chronos-planner`, `chronos-dispatcher`. Skip `-worker`, `-placement`, `-security`, `-observability`, `-girder`, `-zenoh`, `-continuity`, `-browser` until their phase.
- New crate `crates/wasmos-time/` — shared `Clock` trait + duration/instant types.
- WIT: `wit/deps/wasmos-chronos/chronos.wit` with spec §28 types (target enum accepts all three variants but only `service` succeeds at `create-job`).
- ProcedureProvider: `wasmos.chronos.{create-job, update-job, get-job, list-jobs, pause-job, resume-job, delete-job, trigger-now, list-occurrences, cancel-execution}`.
- Storage: SQLite via `sqlite-component-core`. Spec §19.4 schema exactly.
- Planner: single-node, tokio async loop, 30-second planning horizon. Deterministic occurrence IDs.
- Dispatcher: `ProcedureDispatcher::execute_call` for `service` targets.
- Retry: exponential backoff with full jitter (spec §42 defaults).
- History: SQLite tables per spec §19.4; retention job Phase 2.
- Tests: unit + property tests for schedule calculation, planner state machine, and retry logic. Virtual clock (spec §39.2) from day one.
- **Not Phase 1:** cron parsing (Slice-S3-adjacent, needs the D2 cron-lib prototype), IANA timezones + DST policies (Phase 2 in spec §41), capability enforcement (blocked on `wasmos-capability-authority` grant model audit — if audit clears in a day, do it in Phase 1; otherwise Phase 2).
- Compat adapter (F2) is a Phase 2 concern — Phase 1 lets `wasmos-scheduler` continue on its own trajectory.

---

## Open items requiring a further pass before Phase 1 code lands

1. **SQLink API audit** — 30-minute read of the SQLink Rust wrapper to confirm the query shapes Chronos needs are exposed (D1 in §44.3).
2. **Cron library prototype** — pick one, verify DST + IANA + no-host-timezone behavior on `wasm32-wasip2` (§44.2).
3. **Capability-authority grant model audit** — confirm the caveat shape (§44.5 open).
4. **Compat adapter mechanics** — decide argument translation vs caller migration (F2 open).
5. **ADR-0014 draft** — this doc becomes the raw material for a formal ADR that supersedes/extends ADR-0013's Slice-S6 boundary. Draft it before Phase 1 code lands.
