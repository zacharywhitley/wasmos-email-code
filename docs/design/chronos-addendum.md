# Chronos Design Decisions — Addendum

Companion to `chronos.md` and `docs/adr/ADR-0015-chronos-scheduler.md`. Applies findings from three integration audits (SQLink API, cron library, `wasmos-capability-authority`) and closes the parent doc's "Open items" 1–3. Where the addendum and the parent doc disagree, the addendum is authoritative for anything ADR-0015 didn't fold in — ADR-0015 is authoritative for everything it did.

---

## Corrections to the parent doc

### C1. ADR number is 0015+, not 0014

**ADR-0014 already exists** (`~/git/wasmos/docs/adr/ADR-0014-workflow-substrate.md`). The Chronos ADR must be **0015 or later**. Update the parent doc's "Open items" §5 and every "ADR-0014" reference.

### C2. `execution-identity` shape (§44.5 delta)

The parent doc proposed `capability-set: string` = a single grant UUID. The capability-authority audit shows real jobs need multiple grants (dispatch + http + fs + secret). Replace with:

```wit
record execution-identity {
    principal: principal-ref,       // structured; see below
    grants: list<string>,           // grant UUIDs
    interface-hash: option<string>, // pin target WIT interface for arg validation
}
record principal-ref {
    kind: principal-kind,           // {service, component, session, user, boot}
    id: string,
}
```

`grants` is a list because typical jobs need several caps; `interface-hash` gives Chronos the anchor for argument validation the authority can't provide (see D6 below). `principal-ref` mirrors `wasmos_capability::Principal` (structured `{kind, id}`) — do **not** use an opaque string.

**Sub-decision needed:** what `PrincipalKind` does a scheduled Chronos execution present as? Options: (a) `Service("wasmos-chronos")` for all Chronos-owned executions, (b) `Component(instance_id)` when dispatching into a component, (c) propose a new `PrincipalKind::Scheduled` variant to the authority. Recommendation: **(a) for system jobs, inherit caller's principal for user-created jobs, gated by a Chronos-side rule that the caller can only delegate a principal they can act as.** Defer (c) to a follow-up unless another use-case appears.

---

## §44.1 Timestamp type — no change

Audits didn't cover timestamps directly. Parent-doc decision stands: reuse `Clock` + `wasmos:host/timers` monotonic-ns, `record duration { seconds: u64, nanoseconds: u32 }` in WIT, `u128 ns` for internal arithmetic.

**Minor addition from the cron audit:** the wasmos-scheduler Slice-S3 worktree already uses `Arc<dyn Clock>` with `clock.now_unix()` (unix seconds `u64`) as the anchor for cron. Chronos should adopt the same trait shape — probably by hoisting it into the new `wasmos-time` crate (D3 in parent) with `now_unix() -> u64`, `now_ns() -> u128`, `monotonic_ns() -> u64` methods.

---

## §44.2 Cron library — closed

**Decision:** `cron = "0.15"` + `chrono = { version = "0.4", default-features = false, features = ["clock"] }` + `chrono-tz = "0.10"`. Matches the `wasmos-scheduler` Slice-S3 pin found at `.claude/worktrees/wf_45157969-00c-1/crates/wasmos-scheduler/Cargo.toml`.

**Rationale:**
- Alignment with wasmos-scheduler is load-bearing — the F2 compat adapter needs identical expression semantics.
- `Schedule::after<Z: TimeZone>` is generic; passing `DateTime<chrono_tz::Tz>` requires no wrapper. UTC-only usage in Slice-S3 is a policy choice at that layer, not a `cron` limitation.
- `croner 3.0.1` (runner-up) has explicit DST classification built in, but diverges from the pin and doesn't overcome that cost.
- `saffron` (v0.1.0), `time`+`tzif`, and hand-rolled parsers all ruled out.

**Chronos-owned:** the DST policy layer (spec §8.6). No cron crate exposes the nonexistent-time (skip/shift) and repeated-time (first/second/both) matrix. Chronos wraps `after()` and post-processes with `chrono-tz`'s `LocalResult::{None, Single, Ambiguous(first, second)}`. The audit sketched a ~15-line implementation.

**Also Chronos-owned:** bounded iteration cap (spec §36.2) — reject or terminate schedules that never fire (e.g. `0 0 31 2 *`) so pathological expressions can't spin the parser. Use `.take(N)` with N corresponding to the schedule's largest reasonable interval.

**Small prototype (~40 lines) before locking `chronos-calendar`'s public API:** three tests confirming behavior at spring-forward, fall-back, and impossible-expression boundaries. Not to pick the crate; to verify what `cron` actually returns at those instants so the DST wrapper handles it correctly. Prototype belongs in `chronos-calendar/tests/dst.rs`.

---

## §44.3 SQLite path — mostly closed, one sub-decision

**Decision stands:** SQLink via `sqlite-component-core` from day one. Every Chronos query shape from the parent doc's §44.3 is expressible today — no SQLink PRs needed.

**But `sqlite-component-core` is deliberately thin** (no async, no `Transaction` combinator, no serde row-decode, no `Statement` caching across calls). Chronos ships ~150–250 lines of internal ergonomics on top:

| Helper | Cost | Notes |
|---|---|---|
| `Transaction<'a>` RAII guard (`BEGIN` on new, `ROLLBACK` in `Drop`, `commit(self)` runs `COMMIT`) | ~30 LOC | Standard pattern. Not a SQLink gap — a convenience. |
| Handwritten row-decoders per table (5 tables × ~15 lines) | ~75 LOC | Matches `wasmos::src::sql.rs` style. No serde `FromRow` in SQLink. |
| Constraint-violation classifier reading SQLite `extended_code` | ~20 LOC | Cleaner than wasmos's message-substring approach at `sql.rs:1573-1608`. |
| Sync↔async bridge in the ProcedureProvider layer | 0 LOC | Reuse the same `Handle::current().block_on` / `block_in_place` pattern as `wasmos-scheduler`. |

Land these under `chronos-store-sqlite::internal` rather than sprinkling `execute_batch("BEGIN...")` across call sites.

### Sub-decision open: `sqlite-component-core` vs `rusqlite` inside Chronos

The audit flagged that `wasmos-capability-authority` uses **`rusqlite`**, not `sqlite-component-core` (`store.rs`), specifically because rusqlite's ergonomics are richer (row-decode, transaction combinator, prepared-statement caching). The parent doc's decision assumed sqlite-component-core; the audit's recommendation is *stick with sqlite-component-core + Chronos-side helpers* to keep the workspace on one substrate.

Two paths, both viable:
1. **`sqlite-component-core` + ~150 LOC helpers** (audit recommendation, matches wasmos SqlService).
2. **`rusqlite` for Chronos internally** (matches capability-authority, less code to write, another workspace crate goes down a divergent path).

Needs a decision before Phase 1 store code lands. Recommendation: **path 1**, on the principle that workspace substrate uniformity beats per-crate ergonomics — capability-authority's rusqlite choice is documented as a self-flagged deviation, not a template to follow.

### Other SQLite specifics that landed

- **WAL not available on wasm32-wasip2** (`memvfs` doesn't implement xShm*; `wasivfs` status unclear). Native: enable WAL at bootstrap via `PRAGMA journal_mode=WAL` for concurrent reader/writer. Wasm: single-connection Mutex serialization. Chronos §5 already segregates native from browser; this codifies the SQLite tuning at that boundary.
- **Extended error codes for constraint discrimination** — `SQLITE_CONSTRAINT_UNIQUE` (2067) etc. are stable numeric ABI. Chronos uses `error.extended_code` matching, not message substrings.
- **DDL via `execute_batch`** at bootstrap. Track schema version in a `chronos_meta` table sentinel row (pattern from `sqlite-cas-cache/tests/migration.rs`). Migration framework is Phase 2.
- **Connection lifecycle:** open one connection at bootstrap, wrap in `Arc<Mutex<Connection>>`. Consider planner-reader + dispatcher-writer split only if contention is measured. `Connection: Send + !Sync` is the SQLink contract.
- **`init_wasivfs()`** must be called once at process start for file-backed opens on wasm32-wasip2. Chronos bootstrap responsibility if wasmos-runtime doesn't already do it — check before Phase 1.

---

## §44.4 Worker invocation protocol — no change

Audits didn't cover this. Parent-doc decision stands: `ProcedureDispatcher::execute_call` for `service` targets in Phase 1; `component` and `actor` targets typed in WIT but rejected at `create-job` with `unsupported-target` until their substrates land.

---

## §44.5 Capability persistence — closed with major shape change

**No `wasmos-capability-authority` PR needed before Phase 1.** The current shape (grant record, `constraints: Vec<{key, value}>` with exact-JSON-equality matching, `revoke(grant_id)`, `Bootstrap::authority().check(...)`) covers everything Phase 1 needs.

**Chronos §10.1 caveats mapped:**

| Chronos caveat | Where it lives |
|---|---|
| allowed component/service | Grant `capability` (ADR-0012 grammar) or `constraints["target"]` |
| allowed function/operation | Grant `capability` or `constraints["operation"]` |
| allowed resources | `constraints["resource"]` (ad-hoc key) |
| argument constraints (typed, e.g. `x < 100`) | **Chronos-side.** Grant JSON exact-equality is too weak. Validate at `create-job` against target WIT interface (`interface-hash` field on `execution-identity`). |
| expiration | Grant `expires_at`. Native, but authority has no TTL sweep — Chronos re-checks at dispatch. |
| maximum executions | **Chronos-side counter** on the `Job` row, keyed by grant UUID. Grants don't observe executions. |
| placement restrictions | `constraints["placement"]` (ad-hoc) or Chronos-side `placement-policy` on the job |
| network/filesystem/secret access | **Separate capabilities.** `execution-identity.grants` holds multiple UUIDs — one per adjacent capability. Not modelled on any single grant. |

**Phase 1 enforcement flow (from the audit, adapted):**

1. Caller invokes `wasmos.chronos.create-job(spec)`. `spec.execution-identity.grants` lists grant UUIDs.
2. Chronos verifies caller holds `wasmos:chronos/admin` via `authority.check(caller_principal, ...)` — works today without waiting for SqlService's S7 flip.
3. Chronos verifies each referenced grant exists and belongs to a principal the caller can delegate as. Persist grant IDs verbatim on the job row.
4. Planner materializes occurrences; dispatcher creates an execution.
5. **Before each invocation attempt**, dispatcher calls `authority.check(execution_principal, dispatch_cap, argument_constraints)` for every grant on the job. Any `Deny` transitions the execution to `blocked` per spec §18.
6. On `Permit`, dispatcher invokes via `ProcedureDispatcher::execute_call` with the execution principal populated in the invocation context.
7. **Between retries**, dispatcher re-runs step 5. Chronos catches revocations pull-only (the authority has no push mechanism). On mid-flight revoke detection, transition execution to `cancelled` with reason `capability-revoked-mid-flight`.

**Follow-up filings — track separately, do not block Phase 1:**
- Authority audit-sink wiring: ADR-0011 says every mutating CALL SHOULD write `audit.capability_grant`/`audit.capability_revoke` events; code doesn't. File as a wasmos-capability-authority issue.
- Revocation push notifications: authority is pull-only today. If revocation-during-execution latency becomes a real requirement, propose a subscription API.
- Structured denial reasons: `Deny(String)` today. Chronos has to string-match to distinguish revoked vs expired vs constraint-mismatched. File as a wasmos-capability-authority enhancement request.

**Chronos-owned audit responsibility:** because the authority isn't emitting audit events yet, Chronos emits its own audit events for job creation/update/delete/revocation-triggered-blocking via `wasmos:audit`. Do not defer to the authority's (missing) audit trail.

---

## New decisions surfaced by the audits

### D6. Argument validation pinned by interface hash

Chronos captures the target's WIT interface hash at `create-job` time (spec §9.5 mentions this) and stores it on `execution-identity`. At dispatch, if the target's current interface hash differs (component upgrade, service reload), Chronos:
- **Default:** transition execution to `blocked` with reason `interface-hash-mismatch`.
- **Opt-in policies:** `pin-at-registration` (default), `compatible-semver-range`, `resolve-latest`.

This gives Chronos the argument-shape gate the capability-authority can't provide.

### D7. Re-check cadence for capability grants

Given the authority is pull-only, Chronos must re-check grants at execution boundaries. Recommended cadence:
- Before every attempt (first + all retries).
- **Not** during a single attempt — that's a mid-flight revocation with no clean interruption story; represented instead by the authority's future push API when it exists.
- On long-running executions (> configurable threshold), a background re-check every N seconds is possible but not Phase 1.

### D8. Constraint-JSON schema convention

Since grant `constraints` are ad-hoc `Vec<{key, value: serde_json::Value}>` and Chronos will populate them with keys like `target`, `operation`, `resource`, `placement`, Chronos should **document a stable convention** for these keys inside the `chronos-security` module (or wherever grant construction lives). Without a convention, callers will fork on key naming and grants become incompatible across Chronos versions.

---

## Status of parent doc's "Open items"

1. **SQLink API audit** — ✅ closed. See §44.3 above. One sub-decision remains: sqlite-component-core vs rusqlite (recommendation: sqlite-component-core).
2. **Cron library prototype** — ✅ closed on selection (`cron 0.15` + `chrono-tz`). Small prototype (~40 lines, 3 tests) still recommended before locking `chronos-calendar`'s public API.
3. **Capability-authority grant model audit** — ✅ closed. See §44.5 above. Two follow-ups filed against authority; none block Phase 1.
4. **Compat adapter mechanics** — still open. Recommendation stands: F2 forward arguments as-is. Confirm during Phase 2 when the adapter is actually written.
5. **ADR-0015 draft** — still open. Number corrected. This addendum + parent doc are the raw material.

---

## New open items

- **D5 sub-decision (parent doc):** which principal-kind for scheduled executions (Service vs inherited-from-caller vs propose Scheduled)?
- **D6:** default policy for interface-hash mismatch — `blocked` seems right but should be confirmed against Chronos §9.5's `resolve-latest`/`pin-at-registration`/`compatible-semver-range` options.
- **§44.3 sub-decision:** `sqlite-component-core` (recommended) vs `rusqlite`.
- **`init_wasivfs()` call site:** does `wasmos-runtime` already call it? 5-minute check before Phase 1 SQLite code.
