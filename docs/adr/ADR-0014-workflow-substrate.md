# ADR 0014 — Workflow substrate (`wasmos:workflow` + `wasmos.workflow.*`)

- **Status:** Accepted (2026-08-01; all 5 open questions resolved — see §Resolved decisions). All 6 rollout slices landed (S1 substrate, S2 sched, S3 cm, S4 auth, S5 wait, S6 WIT vendored).
- **Date:** 2026-08-01
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `docs/adr/ADR-0010-component-manager-procedures.md` (Slice E of the
  component-manager rollout is deferred pending "the workflow
  substrate"; `start` returns a synthetic already-terminal
  `workflow-id` today),
  `docs/adr/ADR-0011-capability-authority-procedures.md` (§Non-goals
  flags a future guest-facing surface for long-running admin ops,
  and the audit-correlation contract this substrate reuses),
  `docs/adr/ADR-0013-scheduler-procedures.md` (§Consequences names a
  future `workflow-substrate.md` ADR — this ADR — as the follow-up
  that migrates `trigger-now`'s opaque `sched:{uuid}` string onto a
  typed resource),
  `wit/deps/wasmos-sql-procedure/procedure.wit`
  (`ProcedureResult::WorkflowId(string)` variant + the
  `execution-class::workflow` docstring pointing at
  "`wasmos.workflows.workflows`" as the polling surface — the
  interface that does not yet exist),
  `wit/deps/wasmos-scheduler/scheduler-admin.wit` (downstream world
  the scheduler exports today; a workflow-provider export lands as
  a sibling in Slice S2 of this ADR's rollout),
  `crates/wasmos-scheduler/src/procedures.rs`
  (`WORKFLOW_ID_PREFIX = "sched:"`; the format-convention this ADR
  formalises as the provider-routing key),
  `crates/wasmos-component-manager/src/procedures.rs`
  (`start` returns `Uuid::now_v7()` unprefixed today — Slice S3
  aligns this to `cm:{uuid}`),
  `crates/wasmos-security` (tamper-evident audit sink; workflow
  state transitions land as `audit.workflow_*` events)
- **Related memory:** `wasmos-portability-pillar` (Pillar 1 — one
  SQL surface across backends; the workflow substrate is one such
  cross-cutting surface, not a per-provider one)

## Context

Three subsystems in the wasmos tree already return a `workflow-id`
from a `workflow`-class `CALL`:

1. **Scheduler `trigger-now`** — returns `sched:{uuid7}` and records
   a firing entry in its own KV-backed store (ADR-0013). `describe`
   surfaces firings history keyed by `(job-uuid, operation-id)`.
2. **Component manager `start`** — returns `Uuid::now_v7()` (bare,
   no prefix) today; Slice E of ADR-0010 explicitly waits on "the
   workflow substrate" to make the return real. Present implementation
   is a synthetic already-terminal id.
3. **Capability authority long-running operations** — not built yet.
   ADR-0011 §Non-goals mentions long-running admin ops (bulk grant,
   provenance re-index, TTL sweep) as future workflow-class CALLs;
   they are all Atomic today. When they land, they need a home.

Each of the three sits behind the exact same WIT + Rust contract:
`ProcedureProvider::invoke` returns `ProcedureResult::WorkflowId(string)`.
The SQL service passes that string back to the caller unchanged.
Nothing in the tree — no CALL, no projection, no WIT interface — lets
the caller do anything with it. There is no `wasmos.workflows.status(id)`,
no `wasmos.workflows.cancel(id)`, no way to enumerate live
workflows. The `execution-class::workflow` docstring in
`procedure.wit:66-69` cheerfully points at "`wasmos.workflows.workflows`
for progress" — an interface that has never existed.

That gap is load-bearing in three concrete ways:

- **Scheduler firings are self-observed only.** A caller who scheduled
  `trigger-now` and got back `sched:e19f…` has to know to call
  `wasmos.scheduler.describe(job-id)` to see the firing they just
  triggered. The `workflow-id` returned is not the query key for its
  own status.
- **Component-manager `start` is a lie.** The synthetic terminal id
  is not queryable at all. The docstring at
  `procedures.rs:346-349` acknowledges this ("Slice E rewires").
- **Capability-authority cannot grow long-running ops.** Every admin
  CALL there is Atomic. The moment a bulk-grant CALL wants to report
  intermediate progress, it has no shape to return.

The three consumers converge on the same wish list:

- **Progress observation** — read status, without knowing which
  subsystem originated the id.
- **Cancellation** — request that a running workflow stop, from
  outside its provider, under the sync `invoke` contract.
- **Step-level history** — inspect what the workflow did, when, and
  in what order.
- **Audit correlation** — every state transition tied back to
  `correlation-id` so `wasmos-security`'s tamper-evident sink can
  join workflow lineage to the operator action that spawned it.
- **Cross-cutting listing** — "show me every workflow this principal
  started in the last hour" without needing to poll every subsystem.

Nothing in the ecosystem provides any of the five. This ADR mints
the substrate that does.

## Decision

**Introduce a `wasmos:workflow@0.1.0` WIT package + a
`crates/wasmos-workflow` workspace crate that hosts the substrate.
The package defines a typed `workflow-descriptor` record, a
`workflow-status` enum, a `step-record` history entry, and a
`workflow-provider` interface each subsystem that mints
`workflow-id`s exports. The crate registers a `ProcedureProvider`
publishing five `wasmos.workflow.*` CALLs (`status`, `describe`,
`cancel`, `list`, `firings-history`) that dispatch to the right
subsystem's `workflow-provider` by parsing the id's provider
prefix. Persistence stays per-provider — the substrate is a
federating router + typed vocabulary, not a store. A ProjectionProvider
publishes `wasmos.workflows` as a read-only view over the union of
per-provider workflow rows. Cancellation is cooperative and
caller-initiated: `cancel` records intent in the owning provider,
which its own worker observes between steps.**

### The provider-prefix convention

Every `workflow-id` returned from a `workflow`-class procedure is a
string of the form `<provider>:<id>`, where `<provider>` is a
lowercase-kebab short name registered with the substrate at boot
and `<id>` is provider-chosen (UUIDv7 across the board today; the
substrate is opaque about the tail). The three initial providers:

| Prefix | Owner crate | Return site |
|---|---|---|
| `sched` | `wasmos-scheduler` | `trigger-now` (and Slice-S2 `fire` from cron/at-triggers) |
| `cm` | `wasmos-component-manager` | `start` |
| `auth` | `wasmos-capability-authority` | future long-running admin ops (S4) |

The substrate holds a `Vec<Box<dyn WorkflowProvider>>` keyed by
prefix. Every CALL fans out to at most one provider (for id-scoped
queries: `status`, `describe`, `cancel`, `firings-history`) or to
all providers (for the enumeration query: `list`). New consumers
register a new prefix; the substrate does not care what the tail
looks like as long as the prefix maps.

The prefix convention is already in flight for the scheduler
(`WORKFLOW_ID_PREFIX = "sched:"`). Component-manager's `start`
migrates from bare-UUID to `cm:{uuid}` in Slice S3; because the
current CM `start` id is documented as synthetic-terminal and has
no querier, this is not a wire-compat break.

**Decision (2026-08-01)**: Boot-time static registration. Each
provider calls `install_workflow(provider)` during `init()`, mirroring
the existing `install()` / `install_projections()` pattern. Explicit,
predictable, fast dispatch (substrate holds
`Vec<Arc<dyn WorkflowProvider>>`). See §Resolved decisions #1.

### WIT surface — `wasmos:workflow@0.1.0`

```
package wasmos:workflow@0.1.0;

interface types {
    /// Provider prefix + provider-chosen tail. Wire format is the
    /// same opaque string ProcedureResult::WorkflowId returns today;
    /// this record is what the substrate parses it into.
    record workflow-id {
        provider: string,   // "sched", "cm", "auth", ...
        tail: string,       // provider-owned; opaque to the substrate
    }

    enum workflow-status {
        pending,        // enqueued, not yet running
        running,        // worker is actively progressing
        suspended,      // paused externally (scheduler `pause`, etc.)
        cancelling,     // cancel intent recorded, worker not yet drained
        completed,      // terminated successfully
        failed,         // terminated with an error
        cancelled,      // terminated in response to a cancel intent
        interrupted,    // terminated by host restart mid-flight
    }

    record step-record {
        seq: u32,                          // monotonic within a workflow
        timestamp-ns: u64,
        kind: string,                      // provider-chosen: "parsed", "instantiated", "fired", ...
        payload: option<policy-json>,      // structured detail; provider-shaped
        correlation-id: option<string>,    // if the step spawned an audit event
    }

    record workflow-descriptor {
        id: workflow-id,
        origin: string,                    // fully-qualified CALL that spawned it
        principal: string,                 // who spawned it
        status: workflow-status,
        started-at-ns: u64,
        updated-at-ns: u64,
        completed-at-ns: option<u64>,
        progress-pct: option<u8>,          // 0..100 if the provider tracks it
    }

    variant workflow-error {
        not-found,
        wrong-provider(string),            // prefix does not resolve
        already-terminal,                  // cancel of a completed workflow
        internal(string),
    }
}

interface workflow-provider {
    use types.{workflow-id, workflow-descriptor, step-record, workflow-error};

    /// Provider prefix this implementation claims. Called once at
    /// substrate registration time.
    provider-prefix: func() -> string;

    status: func(id: workflow-id) -> result<workflow-descriptor, workflow-error>;
    describe: func(id: workflow-id) -> result<list<step-record>, workflow-error>;
    cancel: func(id: workflow-id, reason: string) -> result<_, workflow-error>;
    list-ids: func(principal-filter: option<string>) -> list<workflow-id>;
}

/// Guest-facing typed handle. Constructed from the wire-form
/// workflow-id record (which providers still return via
/// ProcedureResult::WorkflowId for SQL-CALL compat), then queried
/// or cancelled through methods rather than round-tripping the
/// substrate CALL surface. Ships in 0.1.0 per the 2026-08-01
/// review — guests targeting jco/wasmbrowsers may need shim
/// support until wit-bindgen resource ergonomics stabilise
/// across all lanes.
resource workflow {
    /// Adopt a wire-form workflow-id as a typed handle. Provider
    /// routing happens lazily on the first method call.
    from-id: static func(id: workflow-id) -> workflow;

    /// The wire-form id this handle wraps; opaque round-trip
    /// preserves prefix + tail exactly.
    id: func() -> workflow-id;

    /// Current substrate view.
    status: func() -> result<workflow-descriptor, workflow-error>;

    /// Step history from the owner provider.
    describe: func() -> result<list<step-record>, workflow-error>;

    /// Cooperative cancel with an operator-visible reason string.
    /// Caller-side capability check is layered per §Capability grammar.
    cancel: func(reason: string) -> result<_, workflow-error>;
}

/// Downstream world a subsystem exports when it owns workflow-ids.
/// Composed alongside `wasmos:sql-procedure/provider` in the
/// subsystem's admin world.
world workflow-owner {
    export workflow-provider;
}
```

**Decision (2026-08-01)**: `resource workflow` ships in 0.1.0.
Guests targeting jco/wasmbrowsers may hit resource-support gaps —
if they do, we shim (accepting the addition to the existing shim
list) rather than defer the substrate. See §Resolved decisions #2.

### CALL surface — `wasmos.workflow.*`

Five procedures under schema `wasmos.workflow`. Capability grammar
follows ADR-0012 (`<ns>:<subsystem>/<action>`) with a **hybrid**
model per the 2026-08-01 review:

- **Read-side** (`status` / `describe` / `list` / `firings-history`):
  all require the universal `wasmos:workflow/read` — one grant covers
  every subsystem's observable workflows (dashboard-friendly).
- **`cancel`**: layered check. Declared `required_capability` is
  `wasmos:workflow/cancel` (base gate — "you may attempt cancels"),
  AND the substrate performs a second check at invoke time against
  the owning subsystem's admin cap resolved from the workflow-id
  prefix: `sched:*` → `wasmos:scheduler/admin`, `cm:*` →
  `wasmos:component-manager/admin`, `auth:*` →
  `wasmos:capability-authority/admin`. Prevents cross-subsystem
  cancel privilege escalation.

Every mutating CALL writes an audit event through `wasmos-security`
keyed by `context.correlation_id`.

| Procedure | Params | Returns | Class |
|---|---|---|---|
| `status` | `workflow-id: string` | `scalar` → workflow-descriptor as row | `idempotent` |
| `describe` | `workflow-id: string` | `table` — one row per step | `idempotent` |
| `cancel` | `workflow-id: string`, `reason: string?` | `void` | `atomic` |
| `list` | `principal-filter: string?`, `status-filter: string?`, `provider-filter: string?` | `table` — one row per matching workflow | `idempotent` |
| `firings-history` | `workflow-id: string` | `table` — pass-through to the provider's rich history | `idempotent` |

`list` fans out across every registered provider by calling
`list-ids`, then hydrates each id with `status`. That is O(providers
× workflows-per-provider) per call — bounded by the number of
subsystems (three today, small forever) and cheap because each
provider holds its own snapshot.

`firings-history` exists because the scheduler's history is richer
than the substrate's `step-record` shape (its rows include target,
arguments, outcome, retry-count). Rather than force the substrate
vocabulary to be a superset of every provider's, `firings-history`
is a typed passthrough — the substrate resolves the provider and
hands back its rich rows. Providers without richer-than-step history
return the same rows `describe` would.

### Cancellation under sync `invoke`

The `ProcedureProvider::invoke` contract is sync (ADR-0013
§Sync-invoke → async-tokio bridging documents why). Cancellation
therefore cannot itself block until the workflow winds down. The
protocol:

1. Caller `CALL wasmos.workflow.cancel('sched:e19f…', 'operator-abort')`.
2. Substrate parses the prefix, resolves the provider, calls
   `provider.cancel(id, reason)`.
3. The provider records a cancel-intent flag associated with the
   workflow record (in its own store — KV for scheduler, in-memory
   registry for CM). Transitions the status from `Running` (or
   `Pending`) to `Cancelling` immediately; the CALL returns.
4. The provider's own worker task — the one actually running the
   workflow — observes the flag between steps of its own execution.
   The next `check_cancel()` between steps transitions to
   `Cancelled` and drops any downstream work.

Atomic mid-step cancellation is **explicitly out of scope**. If a
workflow is deep in a `dispatch_call` that itself is a sync
`invoke`, that inner call runs to completion. This matches how
tokio task cancellation works today (drop-point-based) and keeps
the substrate honest about what it can offer.

Cancellation is idempotent: a second cancel on a
`Cancelling`/`Cancelled` workflow returns `Ok(())` — the intent was
already recorded. A cancel on a `Completed`/`Failed`/`Interrupted`
workflow returns `already-terminal`.

### Progress observation — poll-first

The initial surface is poll-only. Callers `CALL wasmos.workflow.status(id)`
periodically; the SQL layer's stable-snapshot semantics make each
call cheap. A subscribe-style push interface is deferred until the
runtime grows a WIT-visible event bus (there is none today; the
scheduler's firing engine has its own tokio channels but they are
Rust-side, not WIT-side). Poll-first fits the SQL/CALL model
exactly — every other read on the SqlService is `SELECT`/poll — and
does not require inventing a new transport.

**Decision (2026-08-01)**: Poll-only in 0.1.0. No `wait()` CALL.
Callers loop on `status()` with their own backoff. A blocking-wait
CALL — even bounded — fights the sync `ProcedureProvider::invoke`
model and holds a SqlService borrow for the duration. Deferred
until either a real subscribe channel or a proven consumer need.
See §Resolved decisions #3.

### Persistence — delegate to per-provider store

The substrate owns **no storage**. Each provider persists its own
workflow records under whatever store it already has:

- **Scheduler** — extends its existing KV keys
  (`sched/firing/{job-uuid}/{operation-id}`) to hold the
  step-history + cancel-intent flag. No new KV namespace.
- **Component manager** — extends its in-memory `ComponentEntry`
  registry to attach a `WorkflowRecord` per outstanding `start`.
  Durability lands with the ADR-0010 Slice-E projection follow-up;
  the substrate does not force it.
- **Capability authority** — when long-running ops arrive, they
  extend the authority's SQLite store with a `workflows` sibling
  table.

Retention follows a **system-wide floor + per-provider raise**
model (2026-08-01 review). The substrate publishes a floor via
the `workflow.retention_days_min` config key (default 30 days for
terminated workflows); providers may retain longer per their own
store policy but MUST NOT drop below the floor. This keeps a
compliance-relevant "what just happened" window queryable while
letting scheduler firings (short-retention) and authority
long-running ops (long-retention) tune their own upper bounds.
The scheduler already prunes firings history via `purge-history`
— that CALL keeps working; the substrate's `describe` returns
whatever the store holds (bounded above by provider policy,
below by the floor).

### The `wasmos.workflows` projection

A `ProjectionProvider` publishes `wasmos.workflows` as a read-only
view materialising `{id, provider, origin, principal, status,
started_at, updated_at, completed_at, progress_pct}` for every
live workflow across every registered provider. Same pattern
ADR-0011 uses for `wasmos.grants` — CALL for mutate, SELECT for
read, both against the same catalog. Operators join workflow
state against `wasmos.grants` (who was authorised to start what)
and future analytics without ever leaving SQL.

### Migration from the current opaque-string world

- **Scheduler.** `trigger-now` already returns `sched:{uuid}` — no
  wire change. Slice S2 registers a `workflow-provider` impl that
  reads the existing firings store. `describe` gains fidelity;
  behaviour of `wasmos.scheduler.describe` stays intact for
  backwards compat (both routes serve the same data).
- **Component manager.** `start` migrates from bare `Uuid::now_v7()`
  to `cm:{uuid}`. Documented as synthetic-terminal today so no
  caller inspects the format. Slice S3 replaces the
  synthetic-terminal semantic with a real workflow record that
  transitions `Pending → Running → Completed` as the async
  load/instantiate work resolves.
- **Capability authority.** No existing workflow-class CALLs to
  migrate. When bulk-grant / TTL-sweep / provenance-reindex arrive
  (S4), they land as new `workflow`-class procedures returning
  `auth:{uuid}`.

The prefix convention is the compat story. As long as the prefix
survives, providers can restructure their internal id shape
without breaking the substrate.

## Rationale

- **Universal substrate over per-provider workflow modules.** Every
  provider growing its own `describe` / `cancel` / `list` CALLs
  triples the surface operators have to learn and forks the audit
  correlation story. A single `wasmos.workflow.*` catalog + a small
  `workflow-provider` WIT that each subsystem exports is the same
  pattern the SQL service uses for `ProcedureProvider` itself —
  federated dispatch through one surface, ownership stays with the
  subsystem.
- **Typed record + prefix-routing over structured strings.** An
  alternative shape was to encode workflow state entirely in the
  id string (`sched:running:e19f…:step-3-of-7`). Rejected: the
  string becomes load-bearing metadata, breaks the moment a
  provider needs to model something the format did not anticipate,
  and forces every caller to write a parser. A tiny prefix that
  routes to a typed `workflow-provider` interface keeps the wire
  format cheap and the shape extensible.
- **Sync-poll over async-subscribe.** No transport exists for
  server-push in wasmos today. Subscribe-only would either invent
  one (whole new ADR + WIT surface + capability model) or block on
  the runtime growing an event bus that no other subsystem needs.
  Poll fits the SQL/CALL model, is trivial to implement, and does
  not preclude a subscribe interface layering on later — the same
  substrate answers both.
- **Delegated persistence over substrate-owned store.** Each
  provider already has a store shaped for its data (KV for
  scheduler firings, in-memory registry for CM, SQLite for
  authority). Building a fourth store the substrate owns duplicates
  three existing paths and forces every provider to double-write
  its state to satisfy the substrate. The `workflow-provider` WIT
  is small enough that the delegation cost is one impl per provider
  and the substrate stays a router.
- **Cooperative cancellation over hard kill.** Under sync `invoke`
  there is no way to un-invoke a running procedure — the caller is
  blocked in a `block_in_place` waiting for the reply. Hard-kill
  would leave partial writes without any of the compensating-action
  machinery a saga pattern requires. Cooperative cancel is honest
  about the boundary; sagas can layer on a future ADR when a
  caller actually needs them.

## Consequences

Positive:

- **CM Slice E is unblocked.** `start` returns a real, queryable
  `cm:{uuid}` handle. The synthetic-terminal caveat comes out.
- **Scheduler `trigger-now` becomes cross-cutting.** The
  `sched:{uuid}` handle it already returns is queryable through
  the universal surface without callers needing to know about
  `wasmos.scheduler.describe`.
- **Capability-authority can grow long-running ops.** Bulk grant,
  TTL sweep, provenance re-index all get a landing shape without
  each inventing its own polling CALL.
- **One SQL surface for workflow state.** `SELECT * FROM
  wasmos.workflows WHERE status = 'running' AND principal =
  'operator'` works across every subsystem the substrate knows
  about. Same UX properties the projection surface already has
  for grants + system state.
- **Audit correlation-id spans the workflow.** Every
  `step-record.correlation-id` links to whatever audit event that
  step spawned; joining workflow → audit becomes a normal SQL join
  instead of a per-provider archaeology exercise.
- **Prefix registration keeps future providers cheap.** A new
  subsystem that mints workflow-ids picks a prefix, implements
  `workflow-provider`, registers at boot — no substrate change.

Negative / open:

- **Prefix collisions.** Two providers registering the same prefix
  is a silent-second-provider-wins bug today. S1 lands a hard-fail
  at registration; a workspace-wide `README` of reserved prefixes
  drops in with the substrate.
- **Cooperative cancel is not "cancel".** A caller who called
  `cancel` and got `Ok(())` may see the workflow run to completion
  anyway. The status transitions to `Cancelling` immediately so
  the caller can observe intent, but the terminal transition is
  provider-timing-dependent. Documented; still surprising the first
  time.
- **Slice-12+ typed parameters becomes more urgent.** Workflow
  arguments (what did `start` actually receive?) are policy-JSON
  strings today. Reasoning about a `Cancelling` workflow without
  being able to inspect the typed arguments it was executing on is
  weak. Not blocking the substrate landing; is the next thing that
  matters.
- **The `provider` field on `workflow-id` duplicates the prefix
  in the wire string.** Parsers unwrap it, serialisers repack it;
  a small annoyance. Kept because it lets the WIT interface be
  typed while the wire format stays a single flat string that
  everything already handles.
- **`list` fanout is O(all-workflows).** For any single-host
  wasmos deployment with three subsystems this is trivially bounded.
  A pathological deployment with a million live workflows in one
  provider would want indexed queries; deferred until a caller
  hits it.
- **No cross-workflow dependencies.** A workflow cannot say "wait
  for workflow X before proceeding". Chaining is caller-side (poll
  X, then start Y). Sagas / dependency DAGs are out of scope (see
  §Non-goals).
- **Interrupted workflows do not resume.** A `Cancelling`
  workflow that gets host-restart-interrupted transitions to
  `Interrupted`, not `Cancelled`. Semantics match the scheduler's
  own restart handling in ADR-0013 §Persistence.

## Rollout

Staged so each landing is independently useful. Substrate lands
first (S1); providers migrate against it one at a time (S2 → S4).

- **S1 — Substrate skeleton.** `crates/wasmos-workflow` +
  `wit/deps/wasmos-workflow/` land. `WorkflowSubstrate` holds a
  `HashMap<prefix, Arc<dyn WorkflowProvider>>` with a
  `no-op` provider registered for smoke tests. Five
  `wasmos.workflow.*` CALLs dispatch; `wasmos.workflows` projection
  publishes an empty table. Registration path proven end-to-end via
  `CALL wasmos.workflow.list()` returning zero rows against the
  no-op provider.
- **S2 — Scheduler migration.** `wasmos-scheduler` exports the
  `workflow-provider` interface; the scheduler engine hydrates
  `workflow-descriptor` + `step-record` rows from its existing
  KV-backed firings history. `sched:` prefix registered.
  `wasmos.workflow.status('sched:…')` returns real state; the
  existing `wasmos.scheduler.describe` continues to work
  unchanged.
- **S3 — Component-manager Slice E.** `wasmos-component-manager`
  exports `workflow-provider`; `start` returns `cm:{uuid}` and
  records an in-memory `WorkflowRecord` that transitions
  `Pending → Running → Completed` as async load/instantiate
  resolves. Closes the ADR-0010 Slice-E TODO. Landing this ADR
  reissues ADR-0010's synthetic-terminal caveat as resolved.
- **S4 — Authority long-running ops.** As capability-authority
  grows its first workflow-class CALL (bulk-grant is the likely
  first — see ADR-0011 §Non-goals), it exports `workflow-provider`
  under the `auth:` prefix. Substrate needs no change.
- **S5 — `wasmos.workflow.wait(id, timeout-ms)`.** **Landed.**
  Bounded long-poll CALL that blocks up to `timeout-ms` waiting
  for a workflow to terminate. Sync-invoke-compatible via
  `std::thread::sleep` between polls; operational caveat
  documented in the handler + accepted as the price of not
  changing the invoke contract. Returns the last observed
  descriptor — terminal on completion, still-non-terminal on
  timeout so callers can decide whether to retry `wait` or fall
  back to polling `status`. Default timeout 30_000 ms; poll
  interval 50 ms. Amends the earlier "poll-only in 0.1.0"
  Resolved decision #3 — `wait` is now an explicit opt-in for
  callers that want long-poll semantics without building their
  own busy-loop.
- **S6 — Guest-facing `resource workflow`.** **Landed as WIT
  vendoring.** `wit/deps/wasmos-workflow/workflow.wit` ships the
  full `wasmos:workflow@0.2.0` package: `types` interface
  (workflow-id, workflow-status, step-record, workflow-descriptor,
  workflow-error mirroring the Rust-native shapes field-for-field),
  `workflow-provider` interface (subsystem export), `workflow-handle`
  interface with the guest-facing `resource workflow` (from-id,
  id, status, describe, cancel, wait), `workflow-owner` world
  (subsystem side), `workflow-consumer` world (guest side). No
  in-tree bindgen consumer today — the ADR's Slice-12+ typed
  parameter dependency still stands for a real guest-side
  bindgen'd binding, but future guest crates now have a stable
  schema to compose against.

All six slices landed. S5 amends the earlier §Progress-observation
poll-only decision; S6 vendors the WIT the ADR reserved.

## Rejected alternatives

- **Per-provider workflow modules.** Each subsystem publishes its
  own `wasmos.<subsystem>.workflow.*` CALLs. Rejected: triples the
  surface operators learn, forks the audit story, and forces a
  cross-cutting `SELECT` (all live workflows on this host) to
  union three tables that will drift.
- **Prefix-only strings forever.** Structure the state entirely in
  the id string (`sched:running:e19f…`) and drop the typed
  descriptor. Rejected: id becomes load-bearing metadata, format
  ossifies, every caller writes a parser.
- **Substrate-owned store.** Build a fourth persistence path the
  substrate owns and have providers double-write. Rejected: three
  existing stores already have the data; delegation via the
  `workflow-provider` WIT is one impl per provider.
- **Async subscribe-only.** No poll surface; every caller
  subscribes. Rejected: requires a transport wasmos does not have;
  poll is the SQL-native shape; subscribe layers on later without
  changing the substrate.
- **Hard-kill cancellation.** Have `cancel` synchronously stop the
  worker. Rejected: no mechanism exists under sync `invoke` to
  un-invoke a running procedure; would leave partial writes with
  no compensating-action framework. Cooperative cancel is the
  honest boundary; sagas are a separate future ADR.
- **Typed `resource workflow` in 0.1.0.** Publish the guest-facing
  handle now. Deferred: bindgen resource ergonomics are still
  shaking out and no guest today needs it. Record-only shape
  composes; resource lands as 0.2.0 alongside typed params.

## Non-goals

- **Distributed workflows.** Single-host substrate only. A workflow
  spawned on host A is not queryable on host B. Multi-node
  federation is a `wasmos-girder-continuity` extension when the
  cluster shape stabilises — same story as ADR-0013's Girder
  deferral.
- **Saga patterns / compensating actions.** No built-in support
  for "if step 3 fails, run compensating actions for steps 1 + 2".
  Callers who need saga semantics build them on top of the
  substrate; the substrate provides the observability + cancel
  primitives, not the transactional orchestration.
- **Transactional workflows.** A workflow's steps are not part of
  a single SQL transaction; individual steps commit independently
  through whichever `ProcedureProvider::invoke` they call. The
  substrate is workflow observability, not workflow atomicity.
- **Cross-workflow dependencies.** No DAG, no "wait for workflow
  X". Chaining is caller-side.
- **Automatic retry on failure.** The substrate reports a `Failed`
  status; retry policy is per-provider (scheduler already has
  retry semantics on firings). Adding a substrate-level retry
  policy would double up.
- **Workflow versioning.** No mechanism for "workflow definitions
  change while workflows are in-flight". Providers manage their
  own definition durability (scheduler's `JobRecord` already
  freezes the target/arguments at `schedule` time).

## Resolved decisions (2026-08-01)

The five open questions from the initial draft were resolved in
review before this ADR moved to Accepted. Decisions recorded here
alongside the rationale so future readers see both the choice and
the alternatives that were considered.

1. **Provider registration model → boot-time static.**
   Providers call `install_workflow(provider)` during `init()`,
   mirroring `install()` / `install_projections()`. Explicit,
   predictable, fast dispatch (substrate holds
   `Vec<Arc<dyn WorkflowProvider>>`). Rejected: discover-on-demand
   scanning of `SqlService::procedure_providers` (fragile downcast);
   global inventory-macro registry (global state hurts test
   isolation and fights the crate's cycle-avoidance discipline).

2. **`resource workflow` in 0.1.0 → yes, ship it.**
   Typed handle from day one. The wasmcm-cm-host Rust recipe
   (wit-bindgen 0.60 + wit-bindgen-rt 0.44) already ships
   resources; guests targeting jco/wasmbrowsers may need shim
   support until resource-ergonomics stabilise across every lane.
   Rejected: defer to 0.2.0 (buys stability at the cost of
   consumers writing wrapper types around bare records twice);
   feature-gate both surfaces (doubles the substrate impl matrix,
   at odds with the ADR's own versioning non-goal).

3. **`wait(id, timeout-ms)` in 0.1.0 → no. Poll-only.**
   Callers loop on `status()` with own backoff. Blocking-wait —
   even bounded — holds a `SqlService` borrow for the duration
   and fights the sync `ProcedureProvider::invoke` model. Poll
   fits every other read on the SqlService (all `SELECT`/poll).
   Rejected: indefinite `wait(id)` (wedges the SqlService thread
   on stuck workflows with no timeout).

4. **Retention floor → system-wide floor, per-provider raise.**
   One `workflow.retention_days_min = 30` (initial recommendation)
   as the substrate default; providers may raise but not lower.
   Compliance-friendly (no provider silently drops below a
   floor); per-provider needs still accommodated. Rejected:
   per-provider-only (no floor, easy to silently drop
   compliance-relevant history); defer-entirely (unbounded growth
   in 0.1.0 puts the burden on operators to remember).

5. **Capability grammar → hybrid.** Read-side (`status` /
   `describe` / `list` / `firings-history`) all gate on the
   universal `wasmos:workflow/read` — one grant covers ops
   dashboards across every subsystem. `cancel` uses layered
   auth: declared `required_capability` is `wasmos:workflow/cancel`
   AND the substrate performs a second check at invoke time
   against the owning subsystem's admin cap resolved from the
   workflow-id prefix (`sched:*` → `wasmos:scheduler/admin`,
   `cm:*` → `wasmos:component-manager/admin`, `auth:*` →
   `wasmos:capability-authority/admin`). Prevents cross-subsystem
   cancel privilege escalation. Rejected: own namespace
   `wasmos:workflow/*` for everything (conflates cancel authority
   across subsystems); route everything to owner (dashboard
   queries need 3+ grants; substrate needs to know every
   subsystem's cap grammar).
