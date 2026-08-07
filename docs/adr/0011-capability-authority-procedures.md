# ADR 0011 — Capability-authority procedure surface

- **Status:** Proposed
- **Date:** 2026-08-01
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `docs/adr/0006-wasmos-init-bootstrap.md` (bootstrap sequencing this
  ADR slots into — genesis grants seed before `SqlService::refresh`),
  `src/procedures.rs` (Slice-11 `ProcedureProvider` trait + the
  present-but-permissive central-check caveat this ADR removes),
  `src/sql.rs` §`execute_call` (the central authorization site — today
  a no-op, flipped to `authority.check()` at S7),
  `crates/wasmos-capability/src/lib.rs` (Phase-4 `CapabilityId` +
  `ProviderRegistry` this ADR's authority sits *above*),
  `wit/deps/wasmos-sql-procedure/procedure.wit`
  (`wasmos:sql-procedure/provider@1.0.0` — the WIT the authority
  publishes an impl of),
  `crates/wasmos-security` (tamper-evident audit log, commit
  `f9b0621`, that mutating CALLs write to)
- **Related ADRs:**
  ADR 0012 (capability naming grammar — deferred; this ADR consumes
  whatever grammar 0012 lands)
- **Related memory:** `wasmos-portability-pillar` (Pillar 2 — policy
  above primitives; the authority is policy, not primitive)

## Context

Slice 11 shipped `ProcedureProvider` — the `CALL`-based control-plane
trait real service crates implement to expose administrative
operations under one SQL surface (`CALL wasmos.components.start(…)`,
`CALL wasmos.capabilities.grant(…)`, `CALL wasmos.workflows.…`, …).
The trait carries a `required_capability: String` per procedure that
the SqlService is *supposed* to gate on centrally, before dispatching
to `invoke`. Today that gate is a no-op:

```
// src/procedures.rs:34-40
/// Capability the caller must hold. Checked centrally by the
/// SqlService BEFORE `invoke` is called; a provider MAY enforce
/// additional domain-specific authorization but cannot weaken
/// this. Slice 11 stub: capability check is present-but-permissive
/// (accepts any principal); real authority lands with the
/// capability service.
pub required_capability: String,
```

and `src/sql.rs::execute_call` documents the same:

```
// Central capability check would go here — see module doc;
// slice 11 accepts all.
let result = p.invoke(&procedure, &args, &ctx).map_err(…)?;
```

Every `ProcedureProvider` shipping between Slice 11 and this ADR is
therefore declaring `required_capability` strings that go
un-enforced. Landing more providers (component-manager, scheduler,
the demo extension in Slice 9c-2) makes that a **load-bearing
declaration people are trusting without an enforcer** — the exact
setup that produces "surprise, actually anyone could call this"
security incidents when the enforcer eventually turns on.

The gap is not the enforcer — that is one function call. The gap is
the authority itself: a place that knows which principals hold which
capabilities, persists that mapping, publishes it as both a
`CALL`-mutable surface and a `SELECT`-readable projection, and has an
answer for how the very first grant comes into existence when no
grants exist yet. Wasmos-init lands with zero grants; the operator
cannot `CALL wasmos.capabilities.grant(…)` to bootstrap one because
that CALL will itself require `wasmos.capability-authority`.

This ADR introduces the capability-authority subsystem, names the
four `CALL` procedures it publishes, resolves the bootstrap paradox
by seeding the first grants from outside the CALL surface, and stages
the flip from `enforce = false` to `enforce = true` as a dedicated
release gate.

## Decision

**Land `wasmos-capability-authority` as a new `std` workspace crate,
sitting above the Phase-4 `wasmos-capability` no_std bootstrap types.
Publish a `ProcedureProvider` impl exposing four CALLs
(`grant` / `revoke` / `list` / `check`) under
`wasmos.capabilities.*`, plus a `ProjectionProvider` impl exposing
`wasmos.principals` / `wasmos.capabilities` / `wasmos.grants` as
read-only tables. Persist grants in a dedicated SQLite store owned
by the authority (not `SqlService`'s `:memory:`). Seed the initial
grants via a `GenesisPolicy` handed in at `open()` — a config-signed
grant vector for production, a hardcoded self-grant for tests, or
recovery-mode read-only for degraded boot. Flip the SqlService
central check from present-but-permissive to `authority.check()`
under a `capability-authority.enforce = true` config flag as a
dedicated release gate.**

### The four procedures

All live under schema `wasmos.capabilities`. All require the central
cap `wasmos.capability-authority` except `check`, which requires
`wasmos.capability-authority.read`. All mutating calls write an
audit event (`audit.capability_grant` / `audit.capability_revoke`)
through `wasmos-security`'s tamper-evident sink (commit `f9b0621`),
keyed by `context.correlation_id`.

| Procedure | Parameters (`parameter-type` slug per Slice-11 stringly-typed shape) | Returns | Execution class |
|---|---|---|---|
| `wasmos.capabilities.grant` | `principal: principal-ref`, `capability: capability-id`, `constraints: policy-json`, `ttl_secs: u32?` | `scalar` → `grant-id` (Uuid string) | **Atomic** |
| `wasmos.capabilities.revoke` | `grant_id: uuid` | `void` | **Atomic** |
| `wasmos.capabilities.list` | `principal: principal-ref?`, `capability: capability-id?` | `table` (`grant_id`, `principal`, `capability`, `constraints`, `expires_at`, `granted_by`, `granted_at`) | **Idempotent** |
| `wasmos.capabilities.check` | `principal: principal-ref`, `capability: capability-id`, `constraints: policy-json` | `scalar` → `bool` | **Idempotent** |

Semantics:

- `grant` is Atomic — single row insert into the SQLite store; result
  is an opaque `grant-id` string. Returns `InvalidArgument` on a
  malformed `capability` or `constraints_json`, `Conflict` on a
  duplicate `(principal, capability, constraints)` triple.
- `revoke` is Atomic; soft-deletes by stamping `revoked_at`. Returns
  `NotFound` if the id is unknown, `Conflict` if already revoked.
- `list` is Idempotent; filters rows by the optional selectors.
  Returned rows exclude soft-revoked entries.
- `check` is Idempotent. Deliberately gated by a **read-only** cap
  (`wasmos.capability-authority.read`) so components can pre-flight
  a capability decision without holding the mutating cap — matches
  the "defense in depth" posture the SqlService central check
  already assumes (it also calls `check()` before dispatching).

### The `required_capability` field, and the bootstrap paradox

Every procedure in the table above declares a `required_capability`
that the SqlService's central check gates on. For three of the four
(`revoke`, `list`, `check`) the answer is straightforward — the
central cap `wasmos.capability-authority` (or its `.read` sibling)
is held by whichever principal the operator wants to run this call.

For `grant`, and for the very first `grant` in particular, this
loops back on itself: to issue the first grant of
`wasmos.capability-authority`, the caller must already hold
`wasmos.capability-authority`. Nothing in the CALL surface can seed
that first grant without breaking the enforcement contract.

**Resolution.** The first grants are not `CALL`s. They are handed
to `CapabilityAuthority::open()` as a `GenesisPolicy` and replayed
into the store *before* the ProcedureProvider is registered with the
SqlService — before any CALL can reach the central check. The
SqlService then flips `enforce = true` and every subsequent grant
travels the CALL path with `granted_by` naming the principal that
issued it.

Three policy variants cover the three deployment shapes:

1. **`GenesisPolicy::Config(ConfigProvider)`** — production. The
   Phase-1 configuration-provider (already discovered before
   `SqlService` boots — `bootstrap.rs:590`) supplies a
   `genesis_grants: Vec<Grant>` field. The authority replays each
   at `open()` with `granted_by = Principal::Boot("configuration://<digest>")`
   and `granted_at = boot_ready_ns`. The configuration digest lands
   in the grant's `provenance` column, so any live grant can be
   traced back to the config that seeded it.
2. **`GenesisPolicy::Genesis(HardcodedGenesis)`** — used when no
   config provider is present (unit tests, empty deployments). One
   grant only: `Principal::Service("wasmos-runtime")` gets
   `wasmos.capability-authority` — the minimum needed to bootstrap.
   Every other cap has to be issued from within the running system.
3. **`GenesisPolicy::Recovery`** — the `bootstrap.rs:735` "degraded"
   branch. Grants `Principal::User("operator")` a scoped
   `wasmos.capability-authority.recover` cap valid for the boot
   session only; the projection view is materialized read-only in
   the recovery `SqlService`; no external procedure providers are
   registered, so the operator can inspect but not escalate.

The central check has one whitelist path: `wasmos.capabilities.grant`
invoked by `Principal::Service("wasmos-runtime")` against
`wasmos.capability-authority` is permitted regardless of the caller's
grant set. This is the single exception that lets a completely fresh
runtime hydrate the authority from its own genesis without
deadlocking. Every other CALL flows through the normal check.

### Persistence and projections

Grants live in a dedicated SQLite store (`wasmos_authority.grants`)
owned by the authority's own `rusqlite::Connection` — **not** the
SqlService's `:memory:` engine. The row shape is:

```
Grant { grant_id: Uuid, principal: Principal, capability: CapabilityId,
        constraints: Vec<Constraint>, expires_at: Option<i64>,
        granted_by: Principal, granted_at: i64,
        revoked_at: Option<i64>, provenance: Option<Vec<u8>> }
```

The authority publishes a sibling `ProjectionProvider` that replays
non-revoked rows into the SqlService's virtual catalog on each
`refresh` as three tables (`wasmos.principals`,
`wasmos.capabilities`, `wasmos.grants`). Operators query state with
plain `SELECT`; mutations go through the audited `CALL` path. Same
split the analytics / system projections already establish.

`Constraint` is a straight port of the `host:grants` typed-KV
variant, so grants surfaced to guests need only a mechanical
translation between the authority's Rust shape and the WIT surface.

Revocation is soft (stamps `revoked_at`); the in-memory index drops
the entry immediately; the projection re-materialises on next
`refresh`.

## Rationale

- **Capability naming is deferred to ADR 0012.** The authority
  reuses `wasmos_capability::CapabilityId` verbatim — the same
  namespaced-string grammar the Phase-4 registry already uses. The
  actual grammar (which characters, which separator, reserved
  prefixes, versioning discipline) is orthogonal to *this* ADR's
  concern (the procedure surface + the bootstrap-genesis story) and
  belongs in its own decision record. ADR 0011 assumes only that
  the grammar exists, is stable, and is byte-identical between the
  resolver's cap vocabulary and the authority's. If ADR 0012 chooses
  a different grammar, the type in this ADR migrates mechanically —
  no procedure signature changes.
- **Genesis-grants source: dedicated config key, not a general
  configuration-provider capability.** The alternative — treating
  genesis grants as just another field the config provider exposes
  via a general "read config" cap — creates a second circularity
  (that cap needs to be granted too). A **dedicated** `genesis_grants`
  key that the authority pulls directly at `open()` — before any
  cap check exists — keeps the seed path out of the enforcement
  loop entirely. The digest of the config that supplied the vector
  lands in each seeded grant's `provenance` so auditability is
  preserved without re-entering the CALL surface.
- **Persistence via projections, not a bespoke read RPC.** Operators
  and tooling should see grants through the same SQL surface they
  see everything else. Adding a fourth CALL (`wasmos.capabilities.dump`
  or similar) that returns a bulk read would duplicate what a
  `SELECT * FROM wasmos.grants WHERE …` already does through the
  projection provider. The projection also composes naturally with
  the existing analytics / system projections when operators build
  cross-cutting reports (e.g. joining grants against workflow
  ownership).
- **Enforcement flip is a config-flag gate, not an atomic Slice.**
  Every provider landing between Slice 11 and S7 declares
  `required_capability` strings; those strings are load-bearing the
  moment `enforce = true`. Shipping S1–S6 under `enforce = false`
  lets the ecosystem cutover to real cap declarations under
  observable "would-have-failed" logs; the actual flip is one
  config change per deployment, not a code change. This mirrors the
  ADR 0004 pattern of shipping capability surfaces before flipping
  callers to them.
- **Store lives outside `SqlService`'s `:memory:`.** The authority
  is the ground truth for who can do what; losing it on process
  restart makes the entire enforcement flip unsound. Putting the
  authority's data in the SqlService's ephemeral engine would let
  a runtime restart come back with an empty grants table and
  `enforce = true` — refusing every CALL until an operator re-seeded
  by hand. A dedicated file-backed store restarts clean.

## Consequences

Positive:

- **The `required_capability` field becomes real.** Once `enforce =
  true` flips, every `ProcedureProvider` in the workspace gates its
  CALLs on the string it declared. Slice 11's stub caveat comes out
  of `src/procedures.rs` and `src/sql.rs`; the trait's docstring
  becomes accurate rather than aspirational.
- **Auditability end-to-end.** Every grant / revoke lands in the
  tamper-evident log (commit `f9b0621`). Provenance in each grant
  row lets an operator answer "who granted this and under what
  authority" from the SQL surface alone.
- **One SQL surface for state + mutation.** `SELECT` for read,
  `CALL` for mutate, both live in the same catalog the SqlService
  already exposes. No bespoke admin RPC to keep in sync with the
  SQL projection.
- **Bootstrap paradox has one named answer.** The three-variant
  `GenesisPolicy` covers production, tests, and recovery — future
  deployment shapes get a fourth variant, not a workaround.
- **Downstream subsystems get programmatic access.** The
  `Bootstrap::authority()` accessor hands `Arc<CapabilityAuthority>`
  to component-manager, scheduler, and any other provider that
  needs direct `check()` calls outside the SQL surface (matching
  the "component can't reach back through `procedure-provider`
  alone" gap the wasmos-runtime survey flagged).

Negative / open:

- **Every declared `required_capability` string is now load-bearing.**
  Providers that shipped between Slice 11 and this ADR under the
  "permissive" caveat get audited against their strings the moment
  `enforce = true`. Typos become 403s. This is the whole point but
  it also means a coordinated sweep of every declared string in the
  workspace ships alongside S7 — no one gets to hand-wave a
  "capability I meant to add later" once the flag flips.
- **Central-check circularity requires an explicit whitelist path.**
  The one-line "seeding the authority is permitted for
  `Principal::Service("wasmos-runtime")`" exception in the central
  check is small in code but easy to get wrong in review. S7 must
  land with a targeted test that fails if the exception drifts —
  e.g. asserting that a non-runtime principal cannot self-grant
  `wasmos.capability-authority` even during genesis replay.
- **`parameter-type` remains stringly-typed** (Slice 11 shape)
  in this ADR's baseline. ADR-0024 scopes the migration to a
  typed `parameter-type-kind` WIT variant + typed Rust enum,
  landing as `wasmos:sql-procedure@2.0.0`. Under ADR-0024 §S6
  (final cleanup slice), the authority's `check(capability,
  constraints_json)` procedure becomes `check(capability:
  capability-id, constraints: list<constraint>)` — the
  parse-per-call step becomes a decode step handled centrally
  by the SQL service.
- **TTL sweep is auto-registered.** The active sweep landed as a
  Chronos-scheduled job (ADR-0015) instead of the originally
  planned `wasmos:host/timers` tick — every fresh boot registers
  `wasmos.capabilities/auto-sweep-expired`, a `Standard`-dialect
  cron job `0 * * * *` (hourly, UTC) whose service target is
  `wasmos.capabilities.sweep-expired()`. Idempotent across boots:
  the `(namespace, name)` uniqueness constraint on `JobSpec`
  turns re-boot on a persistent Chronos store into an `Ok(None)`
  no-op. See `src/capability_sweep_job.rs` for the helper and
  `src/bootstrap.rs` for the boot-time registration. Non-fatal
  on registration failure: `check`'s in-band `expires_at` filter
  still keeps grants correct, so a missing sweep only grows the
  store — logged as `system.capability_authority.sweep_job_failed`
  for operator visibility. **Sweep audit shape:** the sweep emits
  one `wasmos.capabilities.grant.sweep`/`sweep-expired` event per
  pass (not the originally planned `audit.capability_expired`
  per-grant event), carrying `swept-count` + `now-ns` fields.
  Rationale (in `authority.rs::sweep_expired`): a sweep runs on
  a schedule with potentially thousands of expired rows to action
  per invocation; per-grant emission would swamp the secure-log
  with rows an operator cannot practically browse, and individual
  grant lifecycle is already covered by the `grant.create` event
  the grant carries + its `expires_at` field. The sweep is the
  mechanical extension of check-time expiry, not a fresh policy
  decision — one aggregated event per pass matches the
  operator-review model. `Failure` outcomes on the same event
  kind carry `error` + partial `swept-count` fields for triage.
- **Cross-node consistency is single-node.** The SQLite store is
  authoritative for one runtime. Cross-node replication is
  addressed by ADR-0022 (Raft-gated `RaftGrantStore` sibling to
  `SqliteGrantStore`; single-node deployments unchanged).
  This ADR's `SqliteGrantStore` remains the default; multi-node
  deployments select `capability_authority.storage = "openraft"`
  at boot.
- **Recovery-mode grant scope.** Inspect-only in the baseline
  landing. Extended by ADR-0023, which scopes a
  `CapabilityAuthority::recover_grant` host-side primitive with
  four load-bearing gates (Failed-state gate, deployment-
  configured capability whitelist, operator-principal peer
  attestation, paired audit envelope). Default posture matches
  this ADR's shipped behavior (recovery.grant disabled unless a
  deployment explicitly opts in via
  `capability_authority.recovery.grant_scope` +
  `.operator_principals`).

## Rollout

Staged so each landing is independently useful under `enforce =
false`. The flip to `enforce = true` is S7 — a single config
change on top of a fully-landed authority.

1. **S1 — types + store.** `Principal`, `Grant`, `Constraint`,
   `SqliteGrantStore`. Unit-tested standalone; no SqlService
   wiring yet.
2. **S2 — authority core.** `open`, `check`, `grant`, `revoke`,
   `list`; in-memory index; genesis replay for all three
   `GenesisPolicy` variants.
3. **S3 — `ProcedureProvider` impl.** Wire the four
   `wasmos.capabilities.*` CALLs; return
   `NotFound` / `Unauthorized` / `InvalidArgument` / `Conflict`
   correctly; audit-emit on mutations.
4. **S4 — `ProjectionProvider` impl.** `wasmos.principals`,
   `wasmos.capabilities`, `wasmos.grants` tables; registered
   alongside the system + analytics projections.
5. **S5 — bootstrap wiring.** `bootstrap.rs` integration after
   `SqlService::new()` (line 608), before `sql.refresh()`; the
   `Bootstrap::authority()` accessor; recovery-mode restrictions
   at line 735.
6. **S6 — downstream WIT world.** `wasmos:capability-admin/authority`
   composing `procedure-provider` + `wasmos:host/capability-query`;
   a jco/bindgen fixture guest for smoke coverage.
7. **S7 — enforcement flip.** Remove the present-but-permissive
   caveat from `procedures.rs:37-40`; the SqlService central check
   calls `authority.check(&ctx.principal, &def.required_capability,
   &constraints)` for every `ProcedureProvider::invoke`. Guarded
   behind `capability-authority.enforce = true` for the transition
   release; unconditional after one release cycle of operator
   observation under the flag.
8. **S8 (landed) — TTL sweep.** Boot-time registration of a
   Chronos-scheduled hourly job whose target is
   `wasmos.capabilities.sweep-expired()`. See
   `crates/wasmos-runtime/src/capability_sweep_job.rs` for the
   `JobSpec` builder and `src/bootstrap.rs` for the auto-register
   call. Chose Chronos over `wasmos:host/timers` because Chronos
   was fully landed (ADR-0015) by the time S8 became actionable
   and Chronos owns the "durable scheduled service call" contract
   this sweep needs (survives restart, deduplicates on
   re-registration, dispatches through the standard
   `ProcedureDispatcher` path).

## Rejected alternatives

- **Fold the authority into `wasmos-capability`.** Rejected — the
  Phase-4 crate is `no_std` bootstrap types. Adding SQLite, `std`,
  and provider trait deps would pull the whole workspace's bootstrap
  floor `std`-ward. Authority sits *above* `wasmos-capability` in
  a sibling `std` crate; the boundary stays clean.
- **Skip the projection provider; ship a `dump` CALL instead.**
  Rejected — duplicates SELECT and forks the ecosystem's read path.
  Operators would learn two ways to inspect state depending on
  which subsystem owns the data. The projection provider is the
  established pattern.
- **Land `enforce = true` immediately in S3.** Rejected — every
  provider between Slice 11 and today declared `required_capability`
  under a "permissive" assumption. Flipping in the same PR that
  first makes the check real gives no room for operator observation
  or workspace-wide string audit. The transition-release config flag
  is the safety valve.
- **Genesis grants issued through a bootstrap `CALL`.** Rejected —
  the CALL would itself require `wasmos.capability-authority` and
  the paradox recurses. Any workaround (a "genesis principal" that
  the central check hard-codes as always-permitted) is either
  broader than the config-signed path or exactly equivalent to it
  with more moving parts.
- **Store grants in the SqlService `:memory:` engine.** Rejected —
  makes enforcement unsound across restarts (empty grants +
  `enforce = true` = every CALL refused). Dedicated file-backed
  store is the correct scope.

## Non-goals

- **The capability naming grammar itself.** Deferred to ADR 0012.
  This ADR consumes whatever grammar 0012 lands; the procedure
  signatures do not change with grammar choice.
- **Guest-facing capability WIT.** The authority publishes a
  `ProcedureProvider` (Rust trait) and a downstream WIT
  (`wasmos:capability-admin/authority`) for admin components.
  A guest-facing `wasmos:runtime/capabilities` capability (parallel
  to `http`, `websocket`, `timers`) is a separate ADR if a guest
  ever wants to introspect its own grants; nothing today needs it.
- **Provenance schema.** Reusing `host:grants`'s opaque bytes is
  correct for the transport, but a wasmos-native provenance format
  (config-digest, granter chain, signing envelope) belongs in a
  `wasmos-authority-provenance` sub-crate down the line — after the
  procedure surface has real callers to shape its requirements.
- **Cross-node grant replication.** Single-node only. Multi-node
  replication is a girder-continuity provider extension when the
  girder-clustered deployment shape lands.
- **Active TTL sweep.** Honoured on `check`, not swept. S8
  follow-up; not blocking the enforcement flip.

## Tenant-constraint convention

Added by ADR 0021's landing — the mechanism this section documents is
the pre-existing generic `Constraint` shape (no code change to the
authority); it is documented here so providers that emerge alongside
ADR 0021 use one convention for tenant scoping rather than
reinventing per-crate keys.

**Shape.** A `Constraint { key: "tenant", value: json(tenant) }`
attached to a grant restricts the grant to operations targeting that
tenant. On the wire (both the authority's serialized store and the
ADR 0021 `wasmos:host/capability-authority.constraint` record), the
`value` field carries a JSON-encoded scalar — for a string tenant
identifier, this is a JSON string literal:

```
Constraint { key: "tenant", value: "\"acme-prod\"" }
```

**Producer side (grant creation).** Operators create tenant-scoped
grants through the standard `CALL wasmos.capabilities.grant(...)`
surface with the constraints JSON carrying a `{"tenant":"acme-prod"}`
object. The authority's parse step converts each `{key: value}` pair
into a `Constraint { key, value: value.to_string() }` — the JSON
serialization of the value goes on the wire as-is, matching the
`constraints_satisfy` byte-exact equality check the S3 landing pins.

**Consumer side (provider components).** A provider that operates
against tenant-scoped resources derives the target tenant from its
operation's input (typically an ADR 0020-shaped
`stream-id { tenant, name }` record, but any operation whose target
carries a tenant field fits the same convention) and passes it as a
`constraint { key: "tenant", value: json(tenant) }` on the ADR 0021
`check(cap, constraints)` call. The authority's existing
`constraints_satisfy` shape (`crates/wasmos-capability-authority/
src/authority.rs`) already enforces the equality: a grant whose
`tenant` constraint matches permits; a grant with a different tenant
(or no `tenant` binding at all when the request supplies one) fails
the check. A caller that holds an unscoped grant (no `tenant`
constraint) satisfies any tenant request — the request's constraint
list "impose no filter beyond what's cited" per the same S3 rule.

**Non-goals for the convention.** No wildcard tenants (`"*"` is a
literal, not a shorthand); no tenant-tree semantics (`"acme.prod"`
does not imply match on `"acme"`); no per-op override via a
grant-side "any-tenant" toggle. Any of those become typed-constraint
shapes when ADR-0024 (typed parameter migration) lands and both
native + WIT-guest paths gain richer matchers.

**Consumers.** `wasmos-secure-log-admin` reads the tenant from each
control-op's `stream-id.tenant` and passes it through as documented.
Future providers (`wasmos-chronos-admin`, `wasmos-sql-service-admin`)
adopt the same shape when they emerge; no per-provider grammar for
tenant scoping.
