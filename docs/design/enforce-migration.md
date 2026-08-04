# Operator runbook — `capability_authority.enforce` migration + the shadow-mode inventory

**Audience:** operators standing up a WasmOS deployment planning to flip
`[capability-authority].enforce = true`, or already living under
enforce=false and wanting to know what would break on that flip.
**Scope:** the ADR-0011 §Rollout S7 enforcement flip — using the
shadow-mode observability that landed alongside this runbook to turn
"flip enforce=true and see what breaks" into "inventory first, fix,
then flip."

This is the operational counterpart to:

- **[`docs/adr/0011-capability-authority-procedures.md`](../adr/0011-capability-authority-procedures.md)** §Rollout S7 — the eventual enforcement flip.
- **[`docs/design/s7-capability-audit.md`](s7-capability-audit.md)** — the audit of every `required_capability` string the flip will start gating on.
- **[`crates/wasmos-capability-authority/src/authority.rs`](../../crates/wasmos-capability-authority/src/authority.rs)** — the `check(...)` function whose `Decision::Deny` results are recorded in shadow mode.
- **[`src/sql.rs`](../../src/sql.rs)** `SqlService::execute_call` — the central-check site where shadow observations are emitted.
- **[`crates/wasmos-metrics/src/lib.rs`](../../crates/wasmos-metrics/src/lib.rs)** — the shared `DenialCounter` + `DenialsProjection` shadow bumps feed into.
- **[`docs/design/wasmos-audit-ops.md`](wasmos-audit-ops.md)** — the audit substrate operator runbook. Shadow-denial audit events land through the same sealed substrate; that runbook is the source of truth for storage, rotation, and read tooling.

---

## 1. The problem the flip creates, and why shadow-mode helps

`enforce = true` makes every declared `required_capability` string on
every registered `ProcedureProvider` load-bearing. From that moment,
any CALL whose principal doesn't hold a matching grant returns
`PermissionDenied` at the SqlService boundary.

Under `enforce = false` (the current default) the check runs but its
`Decision::Deny` results are discarded. Absent shadow-mode
instrumentation, an operator flipping `enforce = true` has no advance
warning about which currently-succeeding CALLs will start failing.

Shadow-mode instrumentation closes that inventory gap. With
`enforce = false, shadow_enforce = true` (the default landing):

- Every CALL still runs the central check.
- Every `Decision::Deny` bumps the shared denial counter under a
  distinct `mode = 'shadow'` row in the
  `wasmos.system.metrics.denials` projection, AND emits a distinct
  `wasmos.sql-service.call.shadow-denied` audit event.
- The CALL still succeeds. Nothing user-visible changes.

Operators read the shadow rows to build a precise list of
`(principal-kind, capability)` pairs that need grants provisioned
before the flip is safe.

---

## 2. The two knobs

Two config fields live under `[capability-authority]`, both optional:

| Field | Env override | Default | Effect |
|---|---|---|---|
| `enforce` | `WASMOS_CAPABILITY_AUTHORITY_ENFORCE` | `false` | Central capability check gates every external CALL. `true` = live enforcement (denials become `PermissionDenied` errors). |
| `shadow_enforce` | `WASMOS_CAPABILITY_AUTHORITY_SHADOW_ENFORCE` | `true` | When `enforce = false`, still runs the check for observability. When `enforce = true`, this flag is inert (the live path already records everything a shadow path would). |

Configuration body values win over env vars. Env vars accept
`true`/`1` and `false`/`0` (case-insensitive) for `shadow_enforce`;
`enforce` accepts only `true`/`1` (any other value keeps the
`false` default).

Configuration body example (JSON):

```json
{
  "capability_authority": {
    "enforce": false,
    "shadow_enforce": true,
    "genesis_grants": []
  }
}
```

Or via env:

```sh
export WASMOS_CAPABILITY_AUTHORITY_ENFORCE=false
export WASMOS_CAPABILITY_AUTHORITY_SHADOW_ENFORCE=true
```

The four combinations:

| `enforce` | `shadow_enforce` | Behavior |
|---|---|---|
| `false` | `true` (default) | **Shadow mode.** CALLs succeed; denials recorded as `mode = 'shadow'` for inventory. |
| `false` | `false` | **Fully permissive.** No check runs, no observability. Suitable only for deployments that have accepted they won't flip enforce this release cycle. |
| `true` | `true` | Live enforcement. Shadow flag is inert. |
| `true` | `false` | Live enforcement. Shadow flag is inert. |

---

## 3. Monitor the wiring boot event

The `system.capability_authority.wired` event lands in
`wasmos.system.events.boot_events` in phase `phase-6b`. Payload:

```
genesis_grants=<n> enforce=<bool> shadow_enforce=<bool> store=in-memory
```

Query it via the SqlService:

```sql
SELECT phase, event_code, message
FROM "wasmos.system.events.boot_events"
WHERE event_code = 'system.capability_authority.wired';
```

**Recommended alerts:**

- **Warn** if `enforce=false shadow_enforce=false` on a production
  tenant — you're flying blind on the flip.
- **Warn** if `enforce=true` but the tenant hasn't yet completed the
  §4 inventory-reconcile cycle — the flip may have raced fixes.

---

## 4. The migration workflow

The shadow layer turns the flip into a five-step operator procedure.
Steps 1-4 are the migration; step 5 is the flip; step 6 is
verification.

### Step 1. Enable shadow mode (default on)

Nothing to do on a fresh boot — `shadow_enforce = true` is the
default. Confirm via the boot event in §3.

For deployments that had previously opted out
(`shadow_enforce = false`), remove the opt-out and restart the
runtime. Verify the boot event now shows `shadow_enforce=true`.

### Step 2. Query the shadow-denial projection

Wait through a representative window — 24h for daily-cycle workloads,
48-72h if you have weekly batch jobs. Then inventory:

```sql
-- Full inventory grouped by (tenant, capability, subject_kind).
SELECT tenant, capability, subject_kind, SUM(count) AS n
FROM "wasmos.system.metrics.denials"
WHERE mode = 'shadow'
GROUP BY tenant, capability, subject_kind
ORDER BY n DESC;
```

Each row is a `(tenant, capability, principal-kind)` pair that would
fail under `enforce = true`, along with the count of failures over
the observation window.

For the audit-side view (which records the individual `(principal,
resource)` tuple instead of the aggregated kind), read the sealed
audit stream. Two paths, preferred first:

**(a) `wasmosctl audit` (preferred, ADR-0020).** The CLI decodes the
CBOR envelope and prints human-readable fields, so the
`(subject, resource, required-capability, deny-reason)` tuple is
directly grep-able:

```sh
# Tail the last 200 shadow-denied events on the sql-service stream.
# Requires a composed wasmos-secure-log-admin.wasm — see
# docs/design/wasmos-audit-ops.md §6a for the provider prerequisite.
wasmosctl audit tail \
  --provider /opt/wasmos/wasmos-secure-log-admin.wasm \
  --store-config /var/lib/wasmos/audit.sqlite3 \
  --tenant acme-prod \
  --stream audit:wasmos.sql-service \
  --count 200 \
  | grep -B1 'event-type.*shadow-denied'
```

Filtering client-side keeps the CLI's contract minimal; a
`--filter event-type=...` flag is a compatible future addition once
the shadow-mode inventory workflow accretes more usage.

**(b) Direct SQL (fallback, when the provider component is not yet
available).** The schema is stable per ADR-0016; use this until the
`wasmos-secure-log-admin.wasm` follow-up lands:

```sh
sqlite3 /var/lib/wasmos/audit.sqlite3 \
  "SELECT seqno, stream_id, event_type, producer, hex(entry_hash), timestamp
   FROM secure_log
   WHERE event_type = 'wasmos.sql-service.call.shadow-denied'
   ORDER BY seqno DESC LIMIT 200;"
```

Either path: CBOR-decode each row's payload to recover the full
`(subject, resource, required-capability, deny-reason)` shape.
`subject` names the principal wire form (e.g. `user:alice`);
`resource` names the CALL (`call:wasmos.chronos.create-job`).
Cross-reference against
[`docs/design/s7-capability-audit.md`](s7-capability-audit.md)'s
capability catalog to confirm the string is the one you expect.

### Step 3. Reconcile: provision grants or retire the caller

For each `(tenant, capability, principal)` in the inventory, one of
three actions applies:

1. **Provision the missing grant.** The most common case. Issue a
   grant to the principal via `CALL wasmos.capabilities.grant(...)`
   (or seed via the config-provider's `genesis_grants` — the seed
   path also works, and is preferred for principals that are known
   at deployment time).

   ```sql
   CALL wasmos.capabilities.grant(
     'user:alice',
     'wasmos:component-manager/load',
     '[]'
   );
   ```

2. **Retire the caller.** If the shadow entry names a caller path
   you already intended to remove (e.g. a legacy provider being
   migrated), the flip will make that removal enforced. Delete the
   caller instead of granting.

3. **Reject the caller as unauthorized.** If the caller is clearly
   unauthorized (a scan attempt, a mis-configured integration), take
   whatever action your access-control policy dictates BEFORE the
   flip lands — the shadow row is telling you the caller is already
   probing.

#### Reading component-manager rows

Shadow rows keyed on `wasmos:component-manager/*` capabilities
(`.../read`, `.../load`, `.../unload`, `.../instantiate`,
`.../stop`, `.../start`) surface CALLs to `wasmos.components.*`
that would deny under `enforce = true`. Provision the missing
grant with the same shape as Step 1 — e.g.:

```sql
CALL wasmos.capabilities.grant(
  'service:component-manager-operator',
  'wasmos:component-manager/load',
  '[]'
);
```

When Step 5 flips `enforce = true`, these rows transition from
`mode = 'shadow'` to `mode = 'live'` and the underlying audit
event kind changes from
`wasmos.sql-service.call.shadow-denied` to
`wasmos.sql-service.call.denied` (dashboards that alert on
`WHERE mode = 'live'` will start picking up the live rows on the
next `refresh()`).

Note on the two enforcement layers for component-manager: the
`TODO(audit-denial-emission)` markers in
`crates/wasmos-component-manager/src/procedures.rs` refer to a
DIFFERENT enforcement layer than the SqlService central check
this runbook covers. That handler-internal layer (per-component
ACLs, resource-scoped caps) is a follow-up to the Step 5 flip
and activates independently:

| Layer | Audit event kind | Activated by |
|---|---|---|
| SqlService central check | `wasmos.sql-service.call.{shadow-,}denied` | `enforce = true` (this runbook) |
| Handler-internal (cm) | `wasmos.components.component.{load,remove}` with `outcome = denied` | Handler-internal enforcement follow-up |

Operators reading the audit stream after Step 5 see events from
the SqlService layer only. When the handler-internal layer lands,
a second class of denied events appears with the cm-owned event
kinds above — filter by kind to distinguish which layer refused
each CALL. Coverage for both layers today:

- Shadow (SqlService, cm procedures):
  `tests/component_manager_shadow_denial.rs`.
- Handler-internal wiring (cm-internal `emit_load_failure`
  helper): unit test
  `emit_load_failure_denied_outcome_routes_to_denied_and_bumps`
  in `crates/wasmos-component-manager/src/procedures.rs`.

### Step 4. Verify shadow count trends to zero

After each round of reconciliation, refresh and re-query:

```sql
CALL wasmos.system.refresh();

SELECT tenant, capability, subject_kind, SUM(count) AS n
FROM "wasmos.system.metrics.denials"
WHERE mode = 'shadow'
GROUP BY tenant, capability, subject_kind
ORDER BY n DESC;
```

Note: the counter is per-boot (in-memory). A restart resets it, so
inventory windows either need to survive without a restart, or you
sum shadow-denied events across restarts by reading the audit stream
in step 2 rather than the metrics projection.

The flip is safe to consider once no shadow rows have appeared for a
full representative window AFTER the last grant was provisioned.

### Step 5. Flip `enforce = true`

Set the config body (or env var), restart the runtime:

```json
{
  "capability_authority": {
    "enforce": true,
    "genesis_grants": [ /* your seed grants */ ]
  }
}
```

The boot event should now show `enforce=true shadow_enforce=<x>` (the
shadow flag becomes inert). A separate
`system.capability_authority.enforce_flipped` boot event fires,
distinct enough to alert on.

### Step 6. Verify no unexpected live denials

Post-flip, watch the LIVE denial rows in the same projection:

```sql
-- Live denials — anything here that ISN'T in your expected policy set
-- means the reconcile missed a case; roll back or provision urgently.
SELECT tenant, capability, subject_kind, SUM(count) AS n
FROM "wasmos.system.metrics.denials"
WHERE mode = 'live'
GROUP BY tenant, capability, subject_kind
ORDER BY n DESC;
```

Expected steady-state under `enforce = true`: only intentional-policy
denials (probes, disallowed callers). A row that surprises you
indicates the shadow-inventory window missed a caller — provision
the grant, or (if this is regression risk) flip back to `enforce =
false` temporarily and restart the migration cycle.

---

## 5. What shadow-mode does NOT catch

The shadow layer only observes call paths that reach
`SqlService::execute_call` (or the re-entrant
`SqlService::dispatch_procedure`). Two classes of authorization
check live elsewhere and are NOT recorded as shadow-denied rows:

- **Guest-side capability checks** (WIT surface). A guest that
  performs its own `wasmos:host/capability-query` check to gate
  behavior does so on the guest side; the shadow layer sees only the
  CALLs it makes, not the internal gating decisions.
- **Provider-internal authorization**. A provider that layers its
  own domain-specific `Unauthorized` on top of the central check
  emits that separately (`ProcedureError::Unauthorized`); it does
  not surface as a shadow-denied observation, because the central
  check already returned Permit before the provider's own check ran.

Both classes surface through the standard audit chain (each
subsystem emits its own denial events) — filter them out of the
migration-flip inventory. The shadow row is only for what the
CENTRAL check would refuse.

---

## 6. Interaction with recovery-mode boot

Recovery-mode boot forces both `enforce = false` and
`shadow_enforce = false` regardless of config. A Failed system has
no operator-trusted load to inventory, and shadow observations
against a broken boot would only clutter the recovery-inspection
surface. The projection stays queryable and returns zero shadow
rows — matching the recovery-mode symmetry the sibling audit /
grant catalog projections already provide.

---

## 7. What this runbook does NOT cover

- **Cross-node grant replication.** Single-node only. See ADR-0011
  §Consequences bullet on cross-node consistency.
- **Grant-schema versioning.** The `@<version>` normalization
  discussed in [`docs/design/s7-capability-audit.md`](s7-capability-audit.md) §L-1
  is orthogonal to the enforce flip — worth doing before the flip
  but not blocked by it.
- **Provider-owned success events.** Providers emit their own
  success audit events (`chronos.job.create`, `capabilities.grant.create`,
  etc.); those are not related to the shadow inventory and stay
  emitted regardless of the `enforce`/`shadow_enforce` posture.
