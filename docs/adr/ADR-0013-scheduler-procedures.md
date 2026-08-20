# ADR 0013 — Scheduler procedure surface (`wasmos.scheduler.*`)

- **Status:** Accepted (S1-S2 landed; S3+ superseded by ADR-0015 Chronos)
- **Date:** 2026-08-01
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `docs/adr/ADR-0001-capability-resolved-assembly.md` (three-layer model this ADR lands under),
  `docs/adr/ADR-0004-portable-adapter-owns-capability-semantics.md` (capability semantics live in wasm; ADR flagged as follow-up for S6 world composition),
  `docs/adr/ADR-0006-wasmos-init-bootstrap.md` (Phase 6 → 11 population sequence the scheduler wires into),
  `wit/deps/wasmos-sql-procedure/procedure.wit` (`ProcedureProvider` ABI the scheduler implements),
  `src/procedures.rs` (Slice-11 Rust mirror of the WIT; module docstring names the three consumers — component manager, capability authority, scheduler),
  `src/sql.rs` (`SqlService::register_procedure_provider` registration hook),
  `crates/wasmos-continuity-provider/` (Layer-2 continuity + `wasmos:host/kv` provider the persistent store composes over),
  `crates/wasmos-girder-continuity/` (multi-node placement — deliberately out of scope; called out in §Non-goals)
- **Related memory:** `wasmos-portability-pillar` (Pillar 1 — one SQL surface across backends; Pillar 2 — logic in wasm at S6)

## Context

`ProcedureProvider` (WIT: `wasmos:sql-procedure/provider@1.0.0`; Rust
mirror: `src/procedures.rs`) landed with one working procedure — the
intrinsic `wasmos.system.refresh` — and a module docstring that names
**three planned external consumers**: component manager, capability
authority, **scheduler**. The scheduler is the first of those three
where the procedure catalog itself is not obvious from prior art;
this ADR pins it.

**What the scheduler schedules.** The v1 payload is a **SQL `CALL` to
any other registered procedure**, deferred to a future time by a
trigger. Concretely: any `CALL wasmos.<schema>.<procedure>(args, ...)`
that the SQL service can already dispatch synchronously can be
scheduled to fire later. Triggers are the standard four:
`at(timestamp)`, `after(duration)`, `cron(expr)`, `once-on-boot`.
Jobs are named by UUIDv7 `job-id`; each *firing* of a job carries a
fresh `operation-id` that flows into the callee's
`invocation-context` — so downstream audit and continuity records
correlate cleanly.

This scope is deliberately narrow. Three larger surfaces the
scheduler could plausibly own are pushed out:

- **Direct component-instantiation** — a scheduler that knows how to
  spawn a wasm-cm instance would duplicate `component-manager`.
  Instead, users schedule `CALL wasmos.components.start(...)`; the
  scheduler stays unaware of wasm-cm.
- **Multi-node placement / migration** — belongs to
  `wasmos-girder-continuity`. The v1 scheduler fires local jobs only;
  Girder integration is a follow-up.
- **Long-running workflows with mid-execution checkpoints** — the
  scheduler emits a `workflow-id` and observes a *terminal* status;
  step-level orchestration needs a `wasmos:workflows` substrate that
  does not yet exist (see §Consequences).

**How the scheduler fits with wasm-continuity persistence.**
`wasmos-continuity-provider` already registers Layer-2 continuity and
a `wasmos:host/kv` provider. The scheduler reuses that KV as its
production store; **it does not open a second persistence path**.
The KV keys are namespaced (`sched/job/{uuid}`,
`sched/idx/next-fire/{ts}/{uuid}`, `sched/firing/{uuid}/{op-id}`) so
scheduler state is observable and evictable through the same
substrate wasm-continuity governs. What survives restart: the
`JobRecord` (definition + trigger + last-known `next_fire`) and the
outcome of the last N firings. What does *not* survive: mid-flight
firings — on boot, the engine reloads jobs, re-derives `next_fire`,
and marks any firing whose in-store state is `In-flight` as
`Interrupted { reason: "host-restart" }`. This matches
wasm-continuity's own escalation contract without depending on any
Girder-specific placement primitive.

The scheduler does **not** promote itself into a cluster-consistent
subsystem in v1 — single-host semantics only. Multi-node semantics
are a §Non-goals item pending Girder leadership primitives.

**Sync-`invoke` → async-tokio bridging.** The `ProcedureProvider`
trait is synchronous: `invoke(procedure: &str, arguments: &[Value],
context: &InvocationContext) -> Result<ProcedureResult, ProcedureError>`.
The scheduler engine is inherently asynchronous — it lives on
`tokio::time::sleep_until`, spawns per-firing dispatch tasks, and
holds long-lived timers. The trait mismatch is real and must be
solved without spinning a nested `Runtime::new()` inside `invoke`
(which would deadlock on the ambient wasmtime executor and violate
`wasmos-runtime`'s single-runtime discipline). The bridge:

1. `SchedulerEngine` runs on the **ambient** tokio runtime — the same
   one `wasmos-runtime` already owns.
2. `SchedulerHandle` holds an `mpsc::UnboundedSender<SchedulerCmd>`
   plus a `oneshot`-reply protocol. Every provider method translates
   to `send(cmd) + block-on-recv` **using
   `tokio::runtime::Handle::current().block_on(...)`** guarded by
   `tokio::task::block_in_place` when we are on a multi-thread
   runtime worker.
3. Pure-metadata procedures (`list`, `describe`) answer from an
   `ArcSwap<Snapshot>` held on the handle without a round-trip,
   avoiding any block-on-recv for the read path.
4. `trigger-now` returns the `workflow-id` **synchronously after
   enqueue**; the actual downstream CALL runs on a spawned task that
   dispatches through a re-entrant `Arc<SqlServiceClient>` handed to
   the engine at spawn time.

This mirrors the async-behind-sync brokering
`wasmos-runtime-provider` already uses and closes the "provider
cannot reach back" gap the WIT survey called out — the reach-back is
a Rust-side client passed in at construction, not a WIT import.

## Decision

**Land the scheduler as a `ProcedureProvider` under the SQL schema
`wasmos.scheduler`, hosted by a new workspace crate
`crates/wasmos-scheduler` (following the `wasmos-*-provider`
pattern). Persist to `wasmos:host/kv` in production and to an
in-memory store in dev/tests. Bridge sync `invoke` to the async
engine over an `mpsc + oneshot` channel driven by the ambient tokio
runtime, with `block_in_place` on multi-thread workers.**

### Procedure surface

All procedures live under schema `wasmos.scheduler`. The central
capability the SQL service enforces on entry is
`wasmos:scheduler/admin`; each procedure additionally does
domain-scoped checks (own-job vs foreign-job) per the WIT header
caveat that providers "MUST NOT skip the central capability the SQL
service enforced" but "MAY perform additional domain-specific
authorization."

| Procedure | Params (each an entry in `parameter-type`) | Returns (`return-shape.shape-kind`) | `execution-class` |
|---|---|---|---|
| `schedule` | `name: string`, `target: string` (fully-qualified `schema.procedure`), `arguments: policy-json`, `trigger: policy-json`, `idempotency-key: string?` | `scalar` (`job-id`, UUIDv7) | `idempotent` |
| `cancel` | `job-id: uuid` | `void` | `atomic` |
| `pause` | `job-id: uuid` | `void` | `atomic` |
| `resume` | `job-id: uuid` | `void` | `atomic` |
| `trigger-now` | `job-id: uuid` | `workflow-id` (the resulting firing) | `workflow` |
| `list` | `filter: policy-json?` | `table` — rows: `job_id, name, target, next_fire, state, last_op` | `idempotent` |
| `describe` | `job-id: uuid` | `table` — 1 row of definition + N rows of firings history | `idempotent` |
| `purge-history` | `job-id: uuid`, `older-than: string` (ISO-8601 duration) | `scalar` (count of firings purged) | `atomic` |

Notes on class assignments:

- **`schedule` is `idempotent`, not `atomic`**, because a matching
  `idempotency-key` collapses a retry onto the existing job rather
  than failing or double-inserting. `atomic` would forbid the
  collapse semantics.
- **`trigger-now` is `workflow`** because it kicks off a downstream
  CALL whose completion is out-of-band; the return value is the
  handle used to observe that completion. This is the one row in the
  table where `workflow-id` is the return shape — the shape the
  execution class exists to name.
- **Reads (`list`, `describe`) are `idempotent`** rather than
  `best-effort` — the engine holds an `ArcSwap<Snapshot>` and every
  read against a stable snapshot returns the same rows.
- **Cancel/pause/resume/purge are `atomic`** — one-shot state
  mutations on the `JobRecord` with immediate observable effect.

`trigger` policy JSON is `{ "kind": "at" | "after" | "cron" | "once-on-boot",
"value": <trigger-specific> }`. `arguments` policy JSON is the
positional argument list the scheduler will hand to the target
procedure. Both remain stringly-typed until the "Slice 4 typed
shapes" note in the WIT surface lands — see §Consequences.

### Persistence

Two-tier, mirroring the `wasmos-runtime-provider` adopt-vs-provision
pattern:

1. **`SchedulerStore` trait** — the abstraction, `Send + Sync`,
   CRUD over `JobRecord` and `FiringRecord`.
2. **Two shipping impls:**
   - `InMemoryStore` — dev + tests; loses everything on restart.
   - `KvStore<K: KvProvider>` — production; writes through any
     `wasmos:host/kv` provider (already registered by
     `wasmos-continuity-provider`, so no new host-side capability
     appears at ADR-0001 Layer 1).

Selection at boot: if the `wasmos:host/kv` capability resolved
during Phase 6, wire `KvStore`; otherwise fall back to
`InMemoryStore` and emit a boot-log warning. The scheduler works in
both cases — restart durability is the only observable difference.

### Wiring into ADR-0006 phases

1. **Phase 6 (Resolved graph):** `scheduler` appears as a subsystem
   node in the `GraphSet` populator.
2. **Phase 7 (Security):** `wasmos-security` registers
   `wasmos:scheduler/admin` as a `Capability`, gated by the same
   admission substrate every other admin capability uses.
3. **Phase 8+ (post-cm-selector):** `wasmos-control-plane-ref`
   constructs the `SchedulerStore` (KV or in-memory per above) and
   holds it.
4. **Phase 11 (RuntimeProvider):** `SchedulerEngine::spawn(rt_handle,
   store)` runs. The returned `SchedulerHandle` is stored on
   `HostState` as a `OnceCell<SchedulerHandle>`.
5. **After `SqlService` construction:**
   `sql_service.register_procedure_provider(Arc::new(handle.provider()))`
   — the exact hook `src/procedures.rs:19` names.
6. **Shutdown:** the existing lifecycle hook calls
   `handle.shutdown(30s)` before `HostState` drops, draining
   in-flight firings.

## Rationale

**Scheduling model.** The v1 payload is a SQL CALL because the SQL
catalog is already the wasmos-wide dispatch mechanism for privileged
operations. If the scheduler can fire a CALL, it can fire *any*
privileged operation on the host without knowing anything specific
about component-model instantiation, capability grants, or continuity
placement. This keeps the scheduler orthogonal to the other two
named `ProcedureProvider` consumers instead of duplicating their
surfaces. The four trigger kinds
(`at` / `after` / `cron` / `once-on-boot`) cover every fire pattern
we can currently name a caller for; more elaborate triggers (e.g.
event-driven, dependency-driven) land as follow-ups once a real
caller appears.

**Persistence choice.** Using `wasmos:host/kv` — the same primitive
`wasmos-continuity-provider` already registers and continuity code
already writes through — means the scheduler adds **zero new host
capabilities** at Layer 1 and inherits continuity's per-host KV
backing story for free. The store trait keeps the KV path from being
load-bearing at test time (`InMemoryStore` covers unit + integration
tests without a live KV provider). The two-tier trait also leaves
room for a future `GirderStore` that promotes writes to
cluster-consistent placement without touching the procedure surface
— a Girder-integration ADR would swap the store impl, not the
`ProcedureProvider`.

**Workflow-id semantics.** `workflow-id` is currently an opaque
string with no companion `wasmos:workflows` interface — the WIT
survey flagged this as a load-bearing gap. Rather than paper over
it with a scheduler-specific "job execution" resource that would
have to be retracted when the workflow substrate lands, the
scheduler:

- returns a `workflow-id` from `trigger-now` that is **an
  `operation-id` prefixed with the scheduler's namespace** (e.g.
  `sched:{firing-uuid}`),
- records each firing in the store keyed by
  `sched/firing/{job-uuid}/{operation-id}`, and
- exposes the firing history through the same `describe` procedure
  callers already use for job introspection.

This gives callers a real, queryable handle today, structured so a
future `wasmos:workflows` substrate can migrate observability onto
its own resource without renaming or reissuing the ids the scheduler
already returned. The migration cost is a `describe` view addition,
not a wire-format break.

## Consequences

Positive:

- **Third `ProcedureProvider` lands.** The tuple named in
  `src/procedures.rs:17` (component manager, capability authority,
  scheduler) gets its scheduler leg. The other two consumers land
  independently against the same trait and the same registration
  hook.
- **Exercises the `workflow` execution-class end-to-end.** `trigger-now`
  is the first in-tree procedure that returns a `workflow-id` shape,
  which forces the `ProcedureResult::WorkflowId` path to become
  real. This flushes out anything the SQL service is doing to
  workflow results that has not been exercised by the intrinsic
  `wasmos.system.refresh`.
- **Zero new WIT at Layer 1.** Persistence rides on the existing
  `wasmos:host/kv` provider from `wasmos-continuity-provider`. No
  new host primitive; no new capability negotiation surface.
- **One SQL surface across backends.** Because dispatch is
  SQL-shaped, the same CALLs work on every backend that has a
  `SqlService` — Pillar 1 for the SQL layer. Backends that lack
  `wasmos:host/kv` degrade to `InMemoryStore` transparently.
- **Sync-async bridge pattern captured.** The `mpsc + oneshot`
  brokering over the ambient tokio runtime, with `block_in_place` on
  multi-thread workers, is the pattern the other two named consumers
  can reuse — this ADR pins it in one place so component-manager and
  capability-authority do not each reinvent the escape hatch.
- **Re-entrancy path proven.** Handing an `Arc<SqlServiceClient>` (or
  `dyn ProcedureDispatcher`) into `SchedulerEngine::spawn` at boot,
  rather than expecting the provider to reach back through a WIT
  import, closes the "provider cannot reach back" gap in the current
  WIT surface without waiting for a WIT extension.

Negative / open:

- **No workflow substrate.** `workflow-id` remains opaque. `describe`
  papers over this with an in-store firings history, but there is no
  cross-consumer `wasmos:workflows` interface where a caller can
  observe step-level progress, cancel mid-flight, or attach further
  work. **This ADR does not fix that.** A follow-up
  future `workflow-substrate.md` ADR needs to mint the
  `wasmos:workflows` interface, define resource lifetimes, and
  specify how existing providers (scheduler + component-manager +
  capability-authority) migrate from opaque `workflow-id` strings
  to typed workflow resources. Until that ADR lands, callers of
  `trigger-now` only see the terminal status of a firing through
  `describe`, and the scheduler carries the observability weight
  alone.
- **`parameter-type` still stringly-typed.** `trigger: policy-json`
  and `arguments: policy-json` are JSON-in-string escape hatches
  because the WIT `parameter-type` field is still an opaque
  `String` per the Slice-11 stub. The "Slice 4 typed shapes" WIT
  follow-up should land before scheduler v2 so `trigger` becomes a
  real `variant` and `arguments` becomes a typed value list. Until
  then, argument validation is domain-side inside the scheduler.
- **Single-host only.** No multi-node placement, no leader election,
  no migration. Two hosts sharing one KV backing store today would
  race on `next-fire` and double-fire jobs. Girder integration is a
  separate ADR; a `GirderStore` impl of `SchedulerStore` is the
  natural extension point when Girder's leadership primitives
  stabilise.
- **Single-thread tokio deployments need a different bridge.**
  `block_in_place` requires a multi-thread runtime. Workers-shaped
  hosts (single-thread by construction) will need a dedicated
  `LocalSet` bridge; flagged here, decided when a real single-thread
  target lands.
- **Cron-expression trust surface.** `trigger.kind = cron` parses
  user-supplied cron expressions with the `cron` crate. That crate
  is well-scoped, but any parser is a target — an
  `wasmos:scheduler/admin` holder can already schedule arbitrary
  CALLs, so the cron parser is not a privilege escalation vector,
  but denial-of-service via pathological expressions is worth
  bounding (max-firings-per-hour cap, evaluated at `schedule` time).
- **Provider swap deferred (S6 of the plan).** The scheduler ships
  as a native Rust `ProcedureProvider`, not as a wasm component
  targeting a downstream world that composes `procedure-provider`
  with `import wasmcm:host/core-engine` + admin caps. Authoring
  that downstream world is planned as stage S6 of the rollout; it
  sets the pattern the other two named subsystems will reuse. This
  keeps ADR-0004's "capability semantics live in wasm" property on
  a follow-up rather than a v1 blocker — the SQL surface is stable
  across the eventual native → wasm swap because
  `ProcedureProvider` is the contract.

## Rollout

Staged so each landing is independently useful. This mirrors the
plan attached to this ADR.

- **S1 — Skeleton + trait wiring.** Crate + `InMemoryStore` +
  `SchedulerProcedureProvider` returning `NotFound` for everything
  except `list` (empty). Registration path proven end-to-end via a
  `CALL wasmos.scheduler.list()` integration test.
- **S2 — Once-off + at-triggers.** `schedule` + `cancel` +
  `trigger-now`; engine loop uses `tokio::time::sleep_until`.
  Firings dispatch back through a stub `SqlServiceClient`.
- **S3 — Cron + persistence.** Add `cron(expr)` parsing (`cron`
  crate) + `KvStore` + restart-replay test.
- **S4 — Pause/resume + history.** `pause`, `resume`, `describe`,
  `purge-history`; `ArcSwap` snapshot for metadata reads.
- **S5 — Capability + audit.** Wire `wasmos:scheduler/admin`,
  correlation-id propagation, audit sink integration.
- **S6 — Downstream world (provider-as-wasm).** Author `world
  scheduler-admin` in `wit/deps/wasmos-scheduler/` composing
  `procedure-provider` with `import wasmcm:host/core-engine` +
  admin capabilities, so the provider can later be *swapped* for a
  wasm-component version without changing the SQL surface.

S1-S5 land the native `ProcedureProvider`. S6 lands the downstream
world that sets the swap pattern for the other two named consumers.

## Rejected alternatives

- **Direct component-instantiation scheduling.** Rejected: forces
  the scheduler to know about wasm-cm, duplicating the component
  manager's job. Users compose the two subsystems today by
  scheduling `CALL wasmos.components.start(...)` — the scheduler
  stays SQL-shaped.
- **Custom persistence path (not `wasmos:host/kv`).** Rejected:
  introduces a second host-side persistence primitive parallel to
  the one wasm-continuity already governs, and forces every backend
  to satisfy two primitives instead of one. The KV substrate is
  sufficient and already Layer-1.
- **Provider-as-wasm from day one.** Rejected as blocking:
  requires the S6 downstream world, `wasmcm:host/core-engine`
  wiring inside the scheduler component, and a `SqlServiceClient`
  reachable from wasm — all before a single scheduled job runs. The
  native `ProcedureProvider` lands first because `ProcedureProvider`
  is the SQL contract; the wasm variant is a Pillar-2 upgrade on
  the same contract.
- **Mid-flight firing survives restart.** Rejected: would require
  the scheduler to journal in-progress CALL state (arguments already
  bound, capabilities already checked, partial writes already made
  by the callee). That is precisely the workflow substrate the
  Consequences call out as missing. Marking in-flight firings as
  `Interrupted { reason: "host-restart" }` on boot is the honest
  v1 semantics; a real workflow substrate can promote this to true
  resumption later.
- **Return a typed `workflow` resource from `trigger-now`.**
  Rejected today because there is no `wasmos:workflows` interface
  to hang the resource on. Returning an opaque `workflow-id` string
  keeps the WIT surface honest about what the substrate actually
  provides; the migration to a typed resource is a follow-up ADR.

## Non-goals

- **Multi-node placement / migration.** Belongs to
  `wasmos-girder-continuity`. The scheduler fires local jobs only;
  a `GirderStore` impl of `SchedulerStore` is the extension point
  when Girder leadership primitives stabilise.
- **Long-running workflows with mid-execution checkpoints.**
  Requires `wasmos:workflows`, which does not exist. `trigger-now`
  returns a terminal-status `workflow-id`; step-level orchestration
  is not in scope.
- **Direct component instantiation.** See §Rejected alternatives.
  The scheduler dispatches SQL CALLs; wasm-cm concerns live in the
  component manager.
- **Event-driven triggers.** Only time-based triggers (`at`,
  `after`, `cron`, `once-on-boot`) in v1. Event-driven triggers
  (fire on capability grant, on continuity migration, on external
  message) need an event bus abstraction the runtime does not yet
  have.
- **Typed argument shapes.** `arguments` and `trigger` remain
  policy-JSON strings until the Slice 4 typed-shapes work on
  `parameter-type` in the WIT lands. Typed shapes are a
  cross-cutting WIT follow-up, not a scheduler-local decision.
- **Cross-tenant scheduling policy.** Domain checks are limited to
  own-job vs foreign-job. A multi-tenant policy engine (quota per
  principal, fair-share dispatch, priority classes) is a follow-up
  after the capability-authority ADR pins the tenancy model.
