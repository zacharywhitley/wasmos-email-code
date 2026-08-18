# ADR 0015 — Chronos: durable scheduler with typed WIT world

- **Status:** Proposed
- **Date:** 2026-08-01
- **Supersedes:** — (partial-supersede of ADR-0013's Slice-S6 planned scope; see §Rationale)
- **Superseded by:** —
- **Related docs (this repo):**
  `docs/adr/ADR-0013-scheduler-procedures.md` (v1 scheduler this ADR extends),
  `docs/adr/ADR-0014-workflow-substrate.md` (`wasmos:workflows` interface the workflow-id observability will migrate onto),
  `docs/adr/ADR-0011-capability-authority-procedures.md` (authority Chronos delegates to; audit-sink and push-notification gaps flagged here as authority-side follow-ups),
  `docs/adr/ADR-0012-capability-naming-grammar.md` (`wasmos:chronos/admin`, `wasmos:chronos/read`, `wasmos:chronos/dispatch@target=…` naming),
  `docs/adr/ADR-0006-wasmos-init-bootstrap.md` (Phase 6→11 population sequence Chronos wires into, mirroring ADR-0013 §Wiring),
  `docs/adr/ADR-0004-portable-adapter-owns-capability-semantics.md` (Pillar-2 wasm-provider variant is the S3 endpoint of this ADR's rollout),
  `docs/design/chronos.md` (background design spec — decisions doc consolidating this ADR),
  `crates/wasmos-scheduler/` (current v1 scheduler; becomes a compat adapter proxying `wasmos.scheduler.*` onto `wasmos.chronos.*`),
  `wit/deps/sqlink-wasm/high-level.wit` (SQLink SQLite substrate Chronos persists through),
  `crates/wasmos-capability-authority/` (grant/check surface Chronos consumes directly via `Bootstrap::authority()`)
- **Related memory:** `wasmos-portability-pillar` (Pillar 1 — one SQL surface across backends; Pillar 2 — logic in wasm at S3-of-this-ADR's rollout)

## Context

ADR-0013 landed a v1 scheduler intentionally narrow: one-shot + at-triggers, single-host, in-memory heap fired via `tokio::time::sleep_until`, dispatch through `ProcedureDispatcher`, cron accepted-but-not-parsed pending Slice-S3, persistence deferred to `wasmos:host/kv` in Slice-S3. Its §Non-goals explicitly excludes multi-node placement, mid-flight checkpoints, direct component instantiation, event-driven triggers, typed argument shapes, and cross-tenant policy — all deferred to follow-up ADRs.

The follow-up work has now been scoped: a design spec ("Chronos") proposes a durable scheduler with:
- Six-type data model (Job, JobRevision, Occurrence, Execution, Attempt, Claim) plus seven policy sub-records (misfire, concurrency, retry, timeout, delivery, failure, retention).
- Deterministic occurrence IDs and atomic occurrence-insertion + schedule-cursor advancement.
- Explicit misfire, concurrency, retry, timeout, and delivery-guarantee policies.
- Timezone-explicit cron with DST policy for nonexistent and repeated local times.
- Capability-scoped execution identities with multi-grant delegation.
- Distributed coordination primitives (leader-owned planning, claim leases, epoch fencing) — typed from day one, implemented incrementally.
- A WIT world `wasmos:chronos@0.1.0` exporting the scheduler surface, alongside a Rust `ProcedureProvider` presenting the same semantics as `wasmos.chronos.*` SQL procedures.

An overlap map against the current `wasmos-scheduler` crate finds three-type data model vs six-type, ~15% behavior coverage, ~5-of-8 procedure equivalents with mismatched argument/return shapes, and no JobRevision — which makes Chronos's core invariant "an occurrence references exactly one job revision" (spec §43-2) unsatisfiable inside the existing model. The gap is structural, not additive.

Three integration audits ground this ADR:

**SQLink audit.** Every query shape Chronos needs is expressible against `sqlite-component-core` today with no SQLink PRs. The crate is deliberately thin (no async, no `Transaction` combinator, no serde row-decode, no cross-call `Statement` caching), so Chronos ships ~150–250 lines of internal helpers on top. WAL is unavailable on wasm32-wasip2 (`memvfs` doesn't implement `xShm*`); native WAL enabled at bootstrap.

**Cron audit.** The `wasmos-scheduler` Slice-S3 worktree pins `cron = "0.15"` + `chrono = "0.4"`. Adopting the same pin — plus `chrono-tz = "0.10"` for IANA — is load-bearing for the compat adapter: two crates interpreting `"0 0 * * *"` must produce the same instants. `Schedule::after<Z: TimeZone>` is generic over the timezone, so passing `DateTime<chrono_tz::Tz>` works without a wrapper. The DST policy matrix (spec §8.6: nonexistent-time skip/shift, repeated-time first/second/both) is not exposed by any cron crate; Chronos owns that layer atop `chrono-tz`'s `LocalResult::{None, Single, Ambiguous}`.

**Capability-authority audit.** The current authority (`Bootstrap::authority().check(...)`) covers everything Chronos Phase 1 needs — no PRs required. Chronos §10.1's caveats map to a mix of native grant fields (expiration, capability name per ADR-0012), ad-hoc `constraints[]` JSON keys (target, operation, resource, placement), and Chronos-side state (argument validation via `interface-hash`, per-grant execution counters). Revocation is pull-only; Chronos re-checks at attempt boundaries. Audit-sink wiring in the authority is a documented gap (ADR-0011 says every mutating CALL SHOULD emit `audit.capability_grant`/`audit.capability_revoke`; code doesn't); Chronos emits its own audit events until the authority closes that gap.

The design spec's original references to Wafer and Citadel are aspirational — those do not exist in the workspace. FortuneCookie exists as an admission-time integration (ADR-0002 / `examples/fc-admission-demo/`), but Chronos's authorization runs at attempt/execution time, not at workload-instantiation time — a different layer of the trust stack. `wasmos-capability-authority` is the real surface for Chronos's per-attempt authorization needs regardless of whether the surrounding workload was FC-admitted.

## Decision

**Land Chronos as a new workspace crate `crates/wasmos-chronos` inside `~/git/wasmos`, hosted as a `ProcedureProvider` under the SQL schema `wasmos.chronos`, persisted through SQLink's `sqlite-component-core`, delegating identity to `wasmos-capability-authority`. Retain `wasmos-scheduler` as a compat adapter proxying `wasmos.scheduler.*` onto Chronos. Ship the WIT world `wasmos:chronos@0.1.0` as the S3 endpoint of this ADR's rollout, superseding the S6 endpoint ADR-0013 originally scoped to `wasmos-scheduler`.**

### Crate layout

- **`crates/wasmos-chronos/`** — the new service. Internal modules:
  - `chronos-types` — stable domain types (Job, JobRevision, Occurrence, Execution, Attempt, Claim, seven policy sub-records) without storage or runtime dependencies.
  - `chronos-calendar` — schedule parsing and next-occurrence calculation; wraps `cron` + `chrono-tz`; owns the DST policy layer.
  - `chronos-core` — lifecycle state machine, policy evaluation, occurrence generation, retry calculation, invariant enforcement.
  - `chronos-store-sqlite` — persistence via `sqlite-component-core`, includes ~150–250 LOC of ergonomic helpers (`Transaction<'a>` RAII guard, row decoders, constraint-violation classifier reading SQLite extended codes).
  - `chronos-planner` — planning loop; delegates schedule calculation to `chronos-calendar` and mutations to `chronos-store-sqlite`.
  - `chronos-dispatcher` — eligibility, claim protocol, placement, ProcedureDispatcher invocation.
  - `chronos-security` — capability-grant construction, dispatch-time re-check, constraint-JSON key conventions.
- **`crates/wasmos-time/`** — new shared crate hoisting the `Clock` trait currently in `wasmos-scheduler::engine`. Deps-free (`no_std + alloc`); provides `now_unix() -> u64`, `now_ns() -> u128`, `monotonic_ns() -> u64`, plus a `VirtualClock` for tests.
- **`wit/deps/wasmos-chronos/chronos.wit`** — the WIT package (see below).

### WIT package

Package name **`wasmos:chronos@0.1.0`**. Chosen to avoid collision with the existing `wasmos.scheduler.*` procedure namespace (which continues under the compat adapter). The world exports two interfaces:

- `interface scheduler` — the caller-facing surface. Functions per Chronos spec §28: `create-job`, `update-job(expected-revision)`, `get-job`, `list-jobs(namespace?, state?, page)`, `pause-job(expected-revision)`, `resume-job(expected-revision)`, `delete-job(expected-revision)`, `trigger-now`, `list-occurrences(job-id, page)`, `cancel-execution(execution-id, reason?)`.
- `interface scheduler-admin` — privileged operational surface (planner status, worker status, force-reconcile, expire-claim, unblock-job, compact-history). Not exposed to ordinary callers.

The `execution-identity` type is a **record**, not the opaque string in the spec's initial proposal:

```wit
record execution-identity {
    principal: principal-ref,
    grants: list<string>,             // grant UUIDs from wasmos-capability-authority
    interface-hash: option<string>,   // pinned target WIT interface for argument validation
}
record principal-ref {
    kind: principal-kind,              // {service, component, session, user, boot} — matches authority
    id: string,
}
```

`grants` is a list because real jobs typically need several capabilities (dispatch + http + fs + secret); `interface-hash` gives Chronos the argument-shape anchor the authority's exact-JSON constraint matching cannot provide.

### Procedure surface

All procedures live under schema `wasmos.chronos`. Central capabilities: `wasmos:chronos/admin` (mutations), `wasmos:chronos/read` (reads), plus per-target `wasmos:chronos/dispatch@target=…` for delegated execution. Naming follows ADR-0012.

| Procedure | Params | Returns | `execution-class` |
|---|---|---|---|
| `create-job` | `spec: job-spec` (record) | `scalar` (`job-id`, UUIDv7) | `idempotent` |
| `update-job` | `job-id: uuid`, `expected-revision: u64`, `spec: job-spec` | `scalar` (new revision) | `atomic` |
| `get-job` | `job-id: uuid` | `table` — 1 row of `job-detail` | `idempotent` |
| `list-jobs` | `namespace: string?`, `state: string?`, `page: page-request` | `table` — rows of `job-summary` | `idempotent` |
| `pause-job` | `job-id: uuid`, `expected-revision: u64` | `void` | `atomic` |
| `resume-job` | `job-id: uuid`, `expected-revision: u64` | `void` | `atomic` |
| `delete-job` | `job-id: uuid`, `expected-revision: u64` | `void` | `atomic` |
| `trigger-now` | `job-id: uuid` | `workflow-id` (`chronos:{execution-uuid}`) | `workflow` |
| `list-occurrences` | `job-id: uuid`, `page: page-request` | `table` — rows of `occurrence-summary` | `idempotent` |
| `cancel-execution` | `execution-id: uuid`, `reason: string?` | `void` | `atomic` |

Optimistic concurrency is the reason `update-job`/`pause`/`resume`/`delete` all take `expected-revision`. Every material change bumps the revision counter; occurrences reference the exact revision that scheduled them, so a mid-flight schedule edit cannot mutate a queued occurrence's policies.

`create-job` returns `idempotent` because a matching `metadata.idempotency-key` collapses a retry onto the existing job. `trigger-now` returns `workflow` matching ADR-0013's pattern; the `workflow-id` shape stays `chronos:{execution-uuid}` (parallel to ADR-0013's `sched:{firing-uuid}`) so the ADR-0014 workflow-substrate migration applies to both surfaces uniformly.

### Persistence

**SQLite via SQLink from day one.** Chronos does **not** persist to `wasmos:host/kv`. The Chronos data model requires (a) atomic multi-row transactions across occurrence insertion + schedule cursor advancement, (b) unique constraints on `(job_id, job_revision, scheduled_at)`, (c) conditional writes for optimistic revision advancement, and (d) `ORDER BY next_fire_at LIMIT` range scans — none of which KV provides cheaply. `sqlite-component-core` (already path-dep'd from `wasmos-runtime` via `~/git/sqlink`) covers everything.

Two shipping impls of `ChronosStore`:
- `InMemoryStore` — dev + tests; loses everything on restart.
- `SqliteStore` — production; opens one `sqlite-component-core::Connection` at bootstrap, wraps in `Arc<Mutex<Connection>>`, enables `PRAGMA journal_mode=WAL` on native (skipped on wasm32-wasip2 where `memvfs` doesn't support WAL — single-connection Mutex serialization is the wasm story).

Schema per Chronos spec §19.4: `chronos_jobs`, `chronos_job_revisions`, `chronos_occurrences`, `chronos_executions`, `chronos_claims`, `chronos_attempts`, with indexes on due-scan, eligibility, claim expiry, and attempt lookup. DDL runs at bootstrap via `execute_batch(SCHEMA_V1)` with a `chronos_meta.schema_version` sentinel row for migration tracking.

Constraint violations discriminated via SQLite `extended_code` (stable numeric ABI, cleaner than message substring matching).

### Cron

Cron parsing uses **`cron = "0.15"` + `chrono = "0.4"` (default-features=false, "clock") + `chrono-tz = "0.10"`**. Same `cron` version as `wasmos-scheduler` Slice-S3 pins so the compat adapter can rely on identical expression semantics.

Chronos owns:
- The DST policy matrix on top of `chrono-tz`'s `LocalResult::{None, Single, Ambiguous}` (spec §8.6).
- A bounded-iteration cap that rejects or terminates schedules that never fire (spec §36.2 — e.g. `0 0 31 2 *`).
- The five-field → six-field normalization to feed `cron 0.15` (matching the shape in `wasmos-scheduler::cron_parse`).

### Capability enforcement

**Chronos consumes `wasmos-capability-authority` directly** via `Bootstrap::authority().check(...)` — the Rust-native API. Works today without waiting for the SqlService S7 permissive-mode flip.

Phase 1 enforcement flow (seven steps):
1. Caller invokes `wasmos.chronos.create-job(spec)`. `spec.execution-identity.grants` lists grant UUIDs.
2. Chronos verifies the caller holds `wasmos:chronos/admin` via `authority.check(caller_principal, ...)`.
3. Chronos verifies each referenced grant exists and belongs to a principal the caller can delegate as. Grant IDs persist verbatim on the job row.
4. Planner materializes occurrences; dispatcher creates an execution.
5. Before each invocation attempt, dispatcher calls `authority.check(execution_principal, dispatch_cap, argument_constraints)` for every grant. Any `Deny` transitions the execution to `blocked` (spec §18).
6. On `Permit`, dispatcher invokes via `ProcedureDispatcher::execute_call` with the execution principal populated in the `InvocationContext`.
7. Between retries, dispatcher re-runs step 5 to catch revocations. Mid-flight revoke detection transitions the execution to `cancelled` with reason `capability-revoked-mid-flight`.

Chronos-owned state that does not live in the authority:
- **Per-grant execution counters** (max-executions caveat from spec §10.1 — the authority doesn't observe executions).
- **Argument-shape validation** against the pinned `interface-hash` (the authority's exact-JSON constraint matching is too weak for typed argument constraints).
- **Placement policies** (spec §23) with feature/label matching against `wasmos-machine::MachineGraph`.

Chronos emits its own `wasmos:audit` events for job creation/update/delete/revocation-triggered-blocking, until the authority closes its audit-sink gap (ADR-0011 §Consequences bullet).

### Wiring into ADR-0006 phases

1. **Phase 6 (Resolved graph):** `chronos` appears as a subsystem node in the `GraphSet` populator, alongside the existing `scheduler` node.
2. **Phase 7 (Security):** `wasmos-security` registers `wasmos:chronos/admin`, `wasmos:chronos/read`, and `wasmos:chronos/dispatch` as `Capability` entries, gated by the same admission substrate.
3. **Phase 8+ (post-cm-selector):** `wasmos-control-plane-ref` constructs the `ChronosStore` (SQLite or in-memory) and holds it.
4. **Phase 11 (RuntimeProvider):** `ChronosService::spawn(rt_handle, store, authority)` runs. The returned `ChronosHandle` is stored on `HostState` as a `OnceCell<ChronosHandle>`.
5. **After `SqlService` construction:** `sql_service.register_procedure_provider(Arc::new(handle.provider()))`.
6. **Shutdown:** `handle.shutdown(30s)` before `HostState` drops, draining in-flight executions and expiring claims cleanly.

### `wasmos-scheduler` becomes a compat adapter

The current crate stays alive. Its `wasmos.scheduler.*` procedure surface becomes a thin translator that constructs Chronos `job-spec` records and forwards to `wasmos.chronos.*`. External principals holding `wasmos:scheduler/admin` or `wasmos:scheduler/read` grants (per ADR-0012) continue to work — the adapter maps them onto `wasmos:chronos/admin`/`wasmos:chronos/read` at translation time.

ADR-0013's Slices S3, S4, and S5 continue to ship as originally planned — the compat adapter needs cron parsing, KV persistence for its narrower model, and capability enforcement to remain stable. **ADR-0013's Slice-S6 (downstream world) is superseded by this ADR's rollout §S3** — the wasm-component variant lands as Chronos's, not `wasmos-scheduler`'s, because Chronos is the surface that will remain long-term.

## Rationale

**New crate, not in-place rewrite.** The existing `wasmos-scheduler` is well-shaped for its scope but the data model overhead — adding JobRevision, Occurrence, Execution, Attempt, Claim — is a structural rewrite. Forcing that into `wasmos-scheduler` would break its Slice-S3/S4/S5 rollout mid-stream, destroy work already shipped, and invalidate `wasmos:scheduler/admin` grants that external principals reference by name.

**In-workspace, not sibling repo.** ADR-0013 §Wiring commits to workspace-internal path deps: `wasmos:host/kv`, `ProcedureDispatcher`, the `wasmos-init` boot phases, `wasmos-capability-authority`. A sibling repo fights that discipline. The `wasmos-runtime` → scheduler boot arrow (ADR-0013 §Wiring step 5) is a workspace concern; Chronos participates in the same arrow.

**SQLite, not KV.** ADR-0013 §Persistence used `wasmos:host/kv` because the v1 scheduler had no need for transactions, unique constraints, or range scans. Chronos does. Persisting through KV would require re-implementing SQLite semantics in Chronos application code — while `sqlite-component-core` sits ready in the workspace. The audit confirms no SQLink PR is needed. This diverges from ADR-0013's Slice-S3 KV plan; the compat adapter can either follow Chronos to SQLite (recommended long-term) or continue on KV while the surfaces remain independent.

**Same cron parser as the compat adapter.** Because `wasmos-scheduler` becomes a translator onto Chronos, both must produce identical instants for the same expression. Aligning on `cron 0.15` is zero-cost — the wasmos-scheduler worktree already pins it. The IANA + DST work Chronos adds is layered on top of the same parser.

**Multi-grant `execution-identity`, not single-grant.** The capability-authority audit shows real jobs need multiple grants (dispatch + http + fs + secret). A single opaque `capability-set: string` forced callers to overload one grant's `constraints[]` JSON with unrelated concerns, which the authority's exact-JSON matching cannot cleanly separate. `list<grant-uuid>` is honest and enforces separately-revocable capability boundaries.

**Chronos-owned audit events.** ADR-0011 §Consequences promises `audit.capability_grant`/`audit.capability_revoke` events; the current code doesn't emit them. Chronos cannot depend on a promised-but-unshipped audit trail. Emitting its own events until the authority closes the gap is the honest v1 semantics; when the authority ships audit-sink wiring, Chronos deduplicates against it.

**ProcedureProvider now, WIT world at S3.** Every service in wasmos integrates as a `ProcedureProvider` today. Shipping Chronos as the same shape reuses the SqlService dispatch, the audit correlation-id plumbing, and the boot phase wiring without a special case. The WIT world (`wasmos:chronos@0.1.0`) exports the *same* semantics for wasm-component clients, but that surface can land after the ProcedureProvider is stable — ADR-0013's Slice-S6 pattern, moved to Chronos.

## Consequences

Positive:

- **Chronos as core service.** Time becomes a first-class dimension in the wasmos component graph. Schedule + delegated identity + guarantee become caller-declared; where/when/how become wasmos-determined.
- **Full lifecycle model unlocks distributed extensions cleanly.** Because Occurrence/Execution/Attempt/Claim are separate durable entities from day one, the Phase 3–6 additions (Girder actors, Zenoh dispatch, OpenRaft, Continuity migration, browser delegation) plug into existing state transitions without a data-model migration.
- **Compat adapter preserves external grants.** Principals holding `wasmos:scheduler/admin` continue scheduling jobs; the adapter translates. No breaking change to ADR-0012's capability grants.
- **No SQLink PRs.** Every Chronos query is expressible against `sqlite-component-core` today. `~150–250 LOC of Chronos-side ergonomic helpers` land under `chronos-store-sqlite::internal` — well-scoped, contained.
- **No capability-authority PRs.** Chronos consumes the current `check(...)` API. Two follow-ups filed against the authority (audit-sink wiring, revocation push notifications) do not block Chronos Phase 1.
- **Aligned cron parser across the workspace.** `wasmos-scheduler` and `wasmos-chronos` interpret `"0 0 * * *"` identically. Compat adapter behavior is deterministic across the migration boundary.
- **Sync-async bridge pattern reused.** The `mpsc + oneshot + block_in_place` pattern from ADR-0013 §Sync-`invoke`-bridging is reused verbatim. No new escape hatch in the workspace.
- **`Clock` hoisted to `wasmos-time`.** Multiple services (retention compactor, capability TTL enforcement, audit rotation, both schedulers) want a shared time primitive. A `no_std` deps-free crate is cheap infrastructure.

Negative / open:

- **Two schedulers in the workspace.** Chronos + `wasmos-scheduler`-as-adapter coexist indefinitely. Deprecation timeline for the compat adapter is TBD and depends on callers migrating from `wasmos.scheduler.*` to `wasmos.chronos.*`. Until the adapter is retired, both surfaces need CI coverage.
- **SQLite substrate divergence with `wasmos-capability-authority`.** The authority uses `rusqlite` (documented self-flagged deviation, `SqliteGrantStore::conn`), while Chronos uses `sqlite-component-core` on the audit's recommendation to keep workspace substrate uniformity. The workspace has three SQLite consumers now (SqlService, capability-authority, Chronos) split 2-1. Consolidation is a future workspace-wide decision, not a Chronos-scoped one.
- **Revocation is pull-only.** The capability-authority has no push mechanism. Chronos re-checks at attempt boundaries; a long-running execution (single attempt, multi-second) will not notice a revoke until it completes. Push notifications from the authority would close this; filed as an authority follow-up.
- **Denial reasons are unstructured.** `Decision::Deny(String)` — Chronos must string-match to distinguish `revoked` from `expired` from `constraint-mismatched`. Filed as an authority follow-up (structured variants), non-blocking.
- **WAL unavailable on wasm32-wasip2.** `memvfs` doesn't implement `xShm*`; `wasivfs` status unclear. Chronos on wasm32-wasip2 uses rollback-journal mode with single-connection serialization. Concurrent reader/writer only on native.
- **Distributed protocols typed but unimplemented.** Chronos §§25–27 (OpenRaft, Zenoh, Girder actors) and §24 (browser) are Phases 3–6. The types (Claim, lease-epoch, worker-registration) land in Phase 1 with single-node defaults; protocol implementations wait for their substrates. OpenRaft and Zenoh do not exist in the workspace at all today; Girder is catalogue-only.
- **Continuity migration is not wired.** Spec §26's execution-migration protocol requires Chronos to accept an out-of-band ownership transfer while preserving execution-id and attempt-number. `wasm-continuity-driver` primitives exist; the Chronos wire-up is Phase 6.
- **Cron trust surface unchanged.** Same `cron 0.15` parser as `wasmos-scheduler`; same DoS-via-pathological-expression risk (spec §36.2). Chronos bounds iteration explicitly.
- **`init_wasivfs()` call site not verified.** SQLite file-backed opens on wasm32-wasip2 require `init_wasivfs()` once at process start. Whether `wasmos-runtime` already calls it, or Chronos bootstrap must, is a 5-minute check owed before Phase 1 SQLite code lands.
- **Principal-kind for scheduled executions.** Chronos runs jobs with a delegated `principal-ref`. The spec doesn't cleanly cover whether a system-owned Chronos job presents as `Service("wasmos-chronos")` or inherits the caller's principal. Phase 1 uses `Service("wasmos-chronos")` for jobs whose caller is `Service`/`Boot`/`Session`, and inherits `Principal::User` / `Principal::Component` for user- and component-owned jobs, gated by "the caller can only delegate a principal they can act as." Proposing `PrincipalKind::Scheduled` to the authority is a follow-up if a real caller demands it.

## Rollout

Staged so each landing is independently useful and mirrors the plan in the Chronos spec §41.

- **S0 — Scaffolding.** New crates `crates/wasmos-chronos`, `crates/wasmos-time`. WIT skeleton at `wit/deps/wasmos-chronos/chronos.wit` with the types and functions from this ADR's §Procedure surface. `~/git/wasmos-chronos` sibling directory replaced by a one-line README pointing to the workspace crate.
- **S1 — Core local scheduler.** Types, WIT export, SQLite store via SQLink, planner, dispatcher, `service` target only (`component` and `actor` targets typed but rejected with `unsupported-target` at `create-job`), at-least-once delivery, fixed + exponential backoff retry, timeout, virtual clock. Cron typed but not parsed (returns `unsupported-schedule` until S2). Registration through ADR-0006 Phase 6→11 wiring; single `CALL wasmos.chronos.list-jobs()` integration test passing.
- **S2 — Production scheduling semantics.** Cron parsing via `cron 0.15` + `chrono-tz 0.10` + Chronos-owned DST policy layer. IANA timezone support. Misfire, concurrency, retry, timeout, delivery policies. Job revisions and optimistic concurrency on `update`/`pause`/`resume`/`delete`. Capability enforcement via `wasmos-capability-authority` (the Phase 1 seven-step flow above). SQL views for read-only inspection via SQLink/DuckLink.
- **S3 — Downstream world (provider-as-wasm).** Author the wasm-component variant that composes `procedure-provider` with `import wasmcm:host/core-engine` + `wasmos:chronos/admin` — supersedes ADR-0013 §Rollout S6. Sets the swap pattern the remaining named consumers reuse. **This is the surface Chronos §5 architecture depends on** for browser and edge deployment. **Shape-baseline landed as `crates/wasmos-chronos-guest/`** — a wasm32-wasip2 cdylib satisfying `wasmos:chronos/chronos-admin@0.1.0` and forwarding its exported `wasmos:sql-procedure/provider@1.0.0` to the native `ChronosProcedureProvider`. The `wasmos:audit/audit@0.1.0` import was uncommented in the world at the same time (audit graduated in ADR-0016). Provider baseline only — persistence uses `InMemoryStore` and audit is `NullAuditSink`; full `WitSqliteStore` / real audit / capability-checker wiring is follow-up. Isolated-workspace cdylib per the `wasmos-audit-provider` pattern; see the crate README for the composition recipe.
- **S3b — Rust bindgen consumer for the chronos-admin WIT surface.** Land `crates/wasmos-chronos-admin-client` — a native Rust crate wrapping `wasmtime::component::bindgen!` against `wit/deps/wasmos-chronos/chronos-admin.wit` so external Rust callers (CLI tooling, control-plane services, integration test harnesses) can instantiate a compiled chronos-admin `.wasm` component and drive its exported `wasmos:sql-procedure/provider@1.0.0` interface with typed Rust arguments and results, without going through the `CALL wasmos.chronos.*(...)` SQL dispatch path. Isolated workspace (own `[workspace]` root, excluded from the top-level walk) matching the `crates/wasmos-audit-provider/` isolation pattern. Ships without default host impls for the three world imports (`wasmcm:host/core-engine`, `wasmos:host/timers`, `sqlink:wasm/high-level`) — those stay embedder-specific per the crate README. Depends on S3 producing a real chronos-admin `.wasm` to instantiate against; ships the wiring + typed export API today so the public surface is committed before that component exists.
- **S4 — Compat adapter.** `wasmos-scheduler` procedures rewritten to translate onto `wasmos.chronos.*`. External `wasmos:scheduler/admin` grants translated to `wasmos:chronos/admin` at the adapter boundary. CI covers both surfaces.
- **S5 — Girder actor targets + Zenoh worker discovery.** `actor` and `component` target types unblocked. Worker registration via `wasmos-machine::MachineGraph` feature matching. Requires Girder runtime and a Zenoh substrate to exist in the workspace first. **Trait seam landed in `crates/wasmos-chronos/src/dispatcher.rs` as `ActorTargetDispatcher` + `ComponentTargetDispatcher` (mirroring the existing `ProcedureDispatcherSlot` late-swap pattern) with default `NullActorTargetDispatcher` / `NullComponentTargetDispatcher` stubs returning stable `chronos.actor / actor-runtime-unavailable` and `chronos.component / component-runtime-unavailable` `ExecutionError`s.** The pre-S5 `unsupported-target` hard-fail on those two arms is gone — the target IS supported end-to-end; a deployment that hasn't attached a runtime just returns the stable "runtime-unavailable" code instead. `InstallOptions::actor_dispatcher` / `component_dispatcher` accept an embedder-supplied backend at boot; `ChronosHandles::set_actor_dispatcher` / `set_component_dispatcher` support late-swap for boot orderings where the runtime attaches after Chronos. **Landed as follow-up (a)**: a real girder-backed `ActorTargetDispatcher` now lives in `crates/wasmos-chronos-girder-dispatcher/` (isolated-workspace sibling to `crates/wasmos-chronos-admin-client/`; holds an `Arc<girder_runtime::Runtime>` and maps every `girder_core::CallError` variant onto a stable `chronos.actor / <code>` `ExecutionError` — see the crate README for the mapping table). `wasmos-girder-provider` remains capability-catalogue-only per its own crate docs; this new bridge is the runtime-attach point embedders wire in via the `InstallOptions::actor_dispatcher` / `set_actor_dispatcher` slot API. **Landed as follow-ups (b) + (c)**: `crates/wasmos-chronos-zenoh-workers/` (isolated-workspace sibling to `wasmos-chronos-girder-dispatcher/`; path-deps into `~/git/zenoh-wasm/upstream/zenoh/zenoh/`) carries `WorkerRegistration` + `ZenohWorkerRegistry`. Workers advertise on the well-known Zenoh key-expression `wasmos/chronos/workers/<node_id>` via JSON-serialised `WorkerRegistration`; a Chronos node subscribes to the wildcard, maintains an in-memory index (sequence-number gated so a stale sample can't clobber a fresh one), and exposes `select(&PlacementPolicy)` that filters on `required_features` / `required_labels` / locality and ranks by `preferred_features` count + `preferred_labels` weight + `PreferLocal` bonus (deterministic tiebreak on `node_id`). Advertised feature sets can be derived from a local `wasmos_machine::MachineGraph` via `WorkerRegistration::from_machine_graph` — `features_present` (via `WasmFeature::Display`) + `host_features` + `native_interfaces` (prefixed `wit:`). Two dispatcher wrappers (`ZenohRoutingActorDispatcher`, `ZenohRoutingComponentDispatcher`) consult the registry, delegate to an inner dispatcher on a hit, or fail with a stable `chronos.actor / no-eligible-worker` (resp. `chronos.component / no-eligible-worker`) `ExecutionError` whose `retryable` bit follows `PlacementFallback` (`Wait` → true). **Per-invocation `PlacementPolicy` landed**: `ActorTargetDispatcher::dispatch` / `ComponentTargetDispatcher::dispatch` now carry a `policy: &PlacementPolicy` argument (the type is `PlacementPolicy` verbatim — no wrapper newtype), and the Chronos dispatcher threads `job.placement` through it on every call. The Zenoh wrapper prefers the per-invocation policy over its construction-time `default_policy`; the default only fires when the per-call policy equals `PlacementPolicy::default()` (the "no preferences" sentinel), giving operators a deployment-wide fallback that per-job placements still override. Single-node backends (e.g. the in-process girder bridge) ignore the argument. See `crates/wasmos-chronos-zenoh-workers/tests/dispatch.rs` for the effective-policy contract. See `docs/design/chronos-actor-targets.md` for the seam shape and integration recipe, and the crate README for the wiring recipe + key-expression convention.
- **S6 — Distributed Chronos.** OpenRaft-backed replicated store + leader-owned planning + claim lease-epoch fencing. **Was blocked on OpenRaft existing in the workspace; now unblocked via sibling `~/git/openraft-wasm/`. Landed as `crates/wasmos-chronos-openraft-store/`** — an isolated-workspace `rlib` sibling to `crates/wasmos-chronos-admin-client/` / `crates/wasmos-chronos-girder-dispatcher/`. Ships a `ChronosMutation` log vocabulary (one variant per mutating `ChronosStore` method), a `ChronosStateMachine<C>` that dispatches applies onto an inner `InMemoryStore`, an in-process `RaftNetworkFactory` for testing (real deployments swap in TCP/HTTP/QUIC), and an `OpenRaftChronosStore` `Send + Sync` `ChronosStore` impl that gates every mutation through `Raft::client_write` while reads bypass the raft path and hit the local state-machine replica directly. Consistency: **strictly serializable writes**, **sequential-per-replica reads** (linearizable-read barrier via `ensure_linearizable` is a documented follow-up). Epoch fencing: the store exposes `is_leader()` + `leader_epoch()` accessors — `Claim::lease_epoch` maps to `(raft.term, entry.index)`, so a stale leader loses at apply time because the new majority's term strictly exceeds the stale term. **Landed as follow-up (a)**: leader-owned planning shipped as a new `crates/wasmos-chronos/src/leader.rs` module carrying the `LeaderView` trait (`is_leader() -> bool`), a zero-config `NullLeaderView` default (always leader — single-node behavior unchanged), and a `LeaderViewSlot = Arc<Mutex<Arc<dyn LeaderView>>>` shape mirroring `ProcedureDispatcherSlot` for late-swap after Chronos boot. `Planner::tick` now consults the slot at the top of each tick — a follower short-circuits with an empty `PlannerReport` before touching the store, eliminating the wasted `Conflict("not leader")` round-trip on every planner period. `InstallOptions::leader_view` accepts an embedder-supplied view at boot; `ChronosHandles::set_leader_view` supports late-swap once the consensus backend attaches. `wasmos-chronos-openraft-store` publishes the raft-backed view via `OpenRaftChronosStore::leader_view()` + free-function `openraft_leader_view(&store)` + `open_openraft_chronos_store_with_leader_view()` factory (returns the `ChronosStore` and `LeaderView` in one tuple). Reads on followers remain unaffected — inspection queries still route through the sequential-per-replica reader. **Landed as follow-ups (c) + (d)**: production HTTP transport and on-disk raft log wired to the sibling `openraft-wasm-continuity-network-http` (`HttpNetwork` + `serve_node` + `bind`, plus TLS variants via `serve_node_tls` + `TlsConfig`) and `openraft-wasm-storage-disk` (`DiskLogStorage` — redb-backed, `fsync`-flushed per commit, survives process restart). Re-exported as `wasmos_chronos_openraft_store::{HttpNetwork, HttpConnection, serve_node, bind, TlsConfig, serve_node_tls, DiskLogStorage}` for the production wiring recipe. Test coverage: `tests/replication_disk.rs` (3-node cluster, each node's log in a `tempfile::TempDir`, kills the leader, restarts it under a fresh `Raft::new` handle at the SAME disk path, asserts convergence — proves the disk actually persists across a raft-side crash + rejoin); `tests/replication_http.rs` (3-node cluster on distinct loopback ports, real reqwest + hyper RPC, asserts CreateJob replication convergence). The openraft dep spec changed from `rev = "548a…"` to `branch = "main"` — cargo treats a branch source and a rev source as distinct sources even at the same commit, so the sibling crates (which spec `branch = "main"`) would otherwise end up compiled against a separate openraft copy from ours; unifying to `branch = "main"` (with the concrete commit pinned via `Cargo.lock`, refreshed with `cargo update -p openraft --precise <rev>`) is what lets the same graph resolve to one openraft. **Still deferred**: (b) `RaftStateMachine::install_snapshot` — reframed after landing the on-disk log. The remaining blocker is Chronos-side, not raft-side: `wasmos_chronos::store::InMemoryStore` does not expose its internal `State` shape for serialization, and forking a `Serialize`-friendly mirror inside `wasmos-chronos-openraft-store` would double the storage surface and drift on every upstream schema change. The path is either an upstream `InMemoryStore::snapshot_bytes()` accessor or making `State` `pub` in `wasmos_chronos::store` so it can be `#[derive(Serialize)]`ed. Until either lands, `SnapshotPolicy::Never` + no membership churn is the safe wiring. A returning follower must catch up by log replay from its last checkpoint (which the disk-backed log now preserves across restart, closing the immediate "must not lose local applied state" concern).
- **S7 — Browser + Continuity.** Browser scheduling with delegation to a remote WasmOS node satisfying durability requirements. Continuity migration integration preserving execution-id and attempt-number across worker moves. **Landed as two isolated-workspace sibling crates.** (i) `crates/wasmos-chronos-continuity/` — bridges Chronos's per-execution lifecycle to `~/git/wasm-continuity/` via a `ChronosExecutionMigration` record impl'ing `wasm_continuity::Snapshotable` (JSON-encoded `LogicalState`). `execution_id` maps to `wasm_continuity::WorkloadId` via `WorkloadId::from_uuid` — same UUID on both sides; `attempt_number`, `next_attempt_at`, and the `cancel_requested` flag ride inside the `LogicalState` blob so a moved execution resumes at the correct attempt without a fresh dispatch. The `ChronosContinuityBridge` wraps a `wasm_continuity_driver::Substrate` and exposes `freeze_execution` + `restore_execution`; smoke round-trips a mid-flight execution and asserts (1) `execution_id` survives, (2) `attempt_number` does not reset, (3) a stand-in dispatch counter increments exactly once across the boundary. (ii) `crates/wasmos-chronos-browser-delegate/` — shape-baseline for the browser-scheduling side: introduces a `RemoteChronosBackend` trait matching Chronos spec §28's caller-facing scheduler surface (one method per procedure), plus a `BrowserChronosDelegate` facade the browser flavour calls instead of hitting a local `ChronosStore`. `create-job` is wired end-to-end (smoke round-trips through an `InProcessBackend` wrapping the real `InMemoryStore`); the remaining procedures (`update-job`, `pause-job`, `resume-job`, `delete-job`, `cancel-execution`) have trait defaults returning `SchedulerError::UnsupportedGuarantee` with the stable operator-greppable `browser-delegate: shape-baseline covers create-job only ...` message. **The "requires browser + continuity substrates" clause is unblocked** via `~/git/wasm-continuity/` (continuity substrate — real freeze/restore driver) and `~/git/browser-wasi/` (browser bridge — Layer-2 primitives). **Follow-ups:** (a) real browser transport — **landed.** `crates/wasmos-chronos-browser-delegate/` now ships a `WasiHttpBackend` (behind the `wasi-http` feature) that POSTs JSON envelopes over `wasi:http/outgoing-handler`. Under `~/git/browser-wasi/` Phase 2 that surface is backed by `browser:fetch/fetch@0.2.0`, so a wasm-component built for `wasm32-wasip2` and linked against the crate runs in a browser verbatim. Wire format: `POST <endpoint>/<procedure>` with `Content-Type: application/json`; per-procedure request + response structs live in the crate's `wire` module (pure serde types, no transport dep, so a remote-server author can pull them as schema-only); JSON body on failure is `SchedulerError` verbatim, with the HTTP status projected via `wire::status_for_error` (400 for invalid-*, 401 for unauthorized / revoked, 404 for not-found, 409 for conflict, 422 for unsupported-*, 500 for storage/internal — symmetric on both sides). Wired procedures on this landing: `create-job`, `get-job`, `list-jobs`. The remaining mutating ops (`update-job` / `pause-job` / `resume-job` / `delete-job` / `cancel-execution`) keep the trait's `UnsupportedGuarantee` default with the stable operator-greppable `browser-delegate: <op> not wired ...` message — extending the wire envelope + adding `WasiHttpBackend` overrides for each is additive follow-up work, not blocked on a substrate. There is no HTTP server-side counterpart in this workspace yet (`wasmos-chronos-admin-client` is a wasmtime-side in-process embedder, not an HTTP terminator); a dedicated `chronos-http-server` crate that maps the wire format above onto `ChronosProcedureProvider` is tracked as a follow-up so an end-to-end smoke against a live server (browser or native) can land. The `wasi` 0.14 crate imports `wasi:http/outgoing-handler@0.2.12` while browser-wasi vendors `@0.2.3` — 0.2.x semver-line compatibility SHOULD let `wac plug` compose them, but a version conflict at composition time would motivate a browser-wasi WIT bump; (b) Chronos dispatcher-side accept path for a migrated Execution — inserting the destination's Execution row from a `ChronosExecutionMigration`, seeding the cancel registry, resuming dispatch at the migrated `attempt_number` — **landed.** `wasmos_chronos::dispatcher::Dispatcher::resume_from_migration(request: ExecutionResumeRequest)` accepts a `wasmos-chronos`-native `ExecutionResumeRequest` (mirror of `ChronosExecutionMigration`, split so `wasmos-chronos` does not pull the `wasm-continuity` dep tree), reconciles the destination store via a new `ChronosStore::insert_execution` trait method that honours the caller-supplied `execution_id` (idempotent on duplicate delivery — `InsertResult::AlreadyExists` on a second delivery, attempt-count mismatch on the same id returns `Conflict`), seeds the `ChronosCancellationRegistry` via `mark_cancel` before `run_execution`'s `bind_token`, emits a distinct `wasmos.chronos.execution.resumed` audit event (kind + `duplicate` field so operators can pivot on redelivery), and routes into the shared dispatch pipeline. `wasmos_chronos_continuity::ChronosContinuityBridge::restore_and_resume` composes `restore_execution` with this call for one-shot use. Every persistent `ChronosStore` backend implements `insert_execution` — `InMemoryStore`, `SqliteStore` (native rusqlite), `WitSqliteStore` (WIT-imported sqlink for wasm32-wasip2), and `OpenRaftChronosStore` (routed through `raft.client_write` under a new `ChronosMutation::InsertExecution` variant so migrated executions durably replicate before `restore_and_resume` returns). Idempotency semantics are uniform across backends: a duplicate delivery keyed by `execution_id` returns `InsertResult::AlreadyExists` rather than a PK-violation error, matching the resume path's dup-detection shield.

S0–S2 are the immediate near-term work. S3 unlocks the wasm-component variant. S4 closes the compat story. S5–S7 wait on other substrates.

## Rejected alternatives

- **Rewrite `wasmos-scheduler` in place.** Rejected: breaks ADR-0013's Slice-S3/S4/S5 rollout mid-stream, invalidates external `wasmos:scheduler/*` grants by-name, forces every wasmos-scheduler user to migrate at once. Chronos as a new crate keeps the migration path incremental.
- **Standalone sibling repo (`~/git/wasmos-chronos`).** Rejected: fights ADR-0013 §Wiring's workspace-internal path-dep discipline. Chronos needs `wasmos:host/kv` (indirectly, for coexistence), `ProcedureDispatcher`, `wasmos-init` boot phases, and `wasmos-capability-authority`. A sibling repo turns every one of those into a cross-repo adapter.
- **Persist through `wasmos:host/kv` as ADR-0013 §Rollout S3 plans.** Rejected: Chronos's data model requires atomic multi-row transactions (occurrence-insert + cursor-advance), unique constraints on `(job_id, revision, scheduled_at)`, `ORDER BY LIMIT` range scans over `next_fire_at`, and conditional writes for revision advancement. KV provides none cheaply. SQLite via SQLink is ready today.
- **Single-grant `execution-identity: string`.** Rejected: real jobs need multiple capabilities (dispatch + http + fs + secret). A single grant forces callers to overload one grant's `constraints[]` JSON with unrelated concerns, which the authority's exact-JSON matching cannot cleanly separate.
- **Custom capability model (Wafer / FortuneCookie / Citadel per spec).** Rejected: Wafer and Citadel do not exist in the workspace; FortuneCookie exists but as an admission-time surface (ADR-0002), not an execution-time authorization surface — Chronos gates per-attempt at execution time, which is the layer `wasmos-capability-authority` (ADR-0011, and its guest WIT surface at ADR-0021) covers. It is the real surface for Chronos's Phase 1 needs; inventing a Chronos-specific capability model would duplicate the authority.
- **All-Girder dispatch or dedicated Zenoh protocol from day one.** Rejected: Girder runtime is catalogue-only, Zenoh is absent from the workspace entirely. Committing to either transport before its substrate exists is speculative. `ProcedureDispatcher::execute_call` for `service` targets is the Phase 1 transport; other targets typed in WIT but rejected until their substrates land.
- **Chronos-internal `rusqlite` substrate.** Rejected on the audit's recommendation: `wasmos-capability-authority`'s `rusqlite` usage is a documented self-flagged deviation, not a template. Workspace substrate uniformity beats per-crate ergonomics.
- **Chronos absorbing the workflow substrate.** Rejected: `wasmos:workflows` is ADR-0014's concern. Chronos observes terminal execution status; step-level orchestration migrates from Chronos's opaque `workflow-id` (`chronos:{execution-uuid}`) onto ADR-0014's typed resource, matching the migration ADR-0013 §Consequences already pins.
- **Exactly-once external effects.** Rejected as a Chronos guarantee (spec §16.3, §43-14). Chronos provides at-most-once and at-least-once delivery; effectively-once requires a cooperating deduplication path on the target and does not extend to external side effects. Marketing exactly-once would misrepresent what any scheduler with side-effecting targets can honestly promise.

## Non-goals

- **Distributed coordination.** OpenRaft-backed replicated state, leader-owned planning, quorum-aware mutation, claim lease-epoch fencing — typed from day one but implementation-deferred to S6 of this ADR's rollout. A separate ADR should pin the leader-election contract and the epoch fencing invariants before implementation.
- **Browser scheduling model.** Ephemeral / restart-durable / node-durable / cluster-durable guarantee negotiation, remote delegation, service-worker execution — the spec §24 model is Phase 5 (S7) work. Chronos §5 lists browser as a target environment; the WIT surface stays browser-compatible from day one, but the browser-specific store and delegation logic land later.
- **Continuity migration protocol.** Preserving execution-id and attempt-number across worker migration (spec §26). Phase 6 (S7). `wasm-continuity-driver` primitives exist; the Chronos wire-up does not.
- **Direct component instantiation.** Per ADR-0013 §Non-goals — the scheduler does not spawn wasm-cm instances; users schedule `CALL wasmos.components.start(...)` through the `service` target type. Chronos preserves this discipline.
- **Exactly-once external effects.** Per spec §3 and §16.3. See §Rejected alternatives.
- **Sub-millisecond timing precision.** Per spec §3. Chronos uses millisecond internal precision, exposed as `duration { seconds: u64, nanoseconds: u32 }` for future extension.
- **Hard real-time scheduling.** Per spec §3.
- **Event-driven or dependency-driven triggers.** Only time-based schedules (`once`, `interval` fixed-rate/fixed-delay, `cron`) in Phase 1–2. Event-triggered scheduling waits on an event-bus abstraction the workspace does not yet have.
- **Cross-tenant scheduling policy.** Per-principal quotas, fair-share dispatch, priority classes. Domain checks stay limited to own-job vs foreign-job until a multi-tenant policy engine lands (out of scope for both this ADR and the capability-authority ADR-0011).
