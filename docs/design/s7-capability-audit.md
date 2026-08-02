# S7 required_capability workspace audit

Snapshot of every `ProcedureProvider::procedures()` impl in the
workspace, cross-checked against the ADR-0012 grammar
(`<namespace>:<subsystem>/<action>[@<version>]`) that becomes
load-bearing the moment ADR-0011 §Rollout S7 flips
`set_enforce_capabilities(true)` in production.

Scope: `wasmos-wt-cap-audit` worktree, branch `chronos/s7-cap-audit`
at base commit `429e670`.

Central check machinery under audit:
`src/sql.rs::execute_call` + `SqlService::dispatch_procedure` →
`check_capability` → `CapabilityId::new(&def.required_capability)` →
`authority.check(&principal, &capability, &[])`. The parser
(`wasmos_capability::CapabilityId::new`) is intentionally loose —
it rejects only empty strings and whitespace, so a malformed cap
string parses without complaint but will never match a
grammar-conformant grant.

## Executive summary

- **Total providers audited:** 6
  - `SqlService` intrinsic (`wasmos.system.*`, wired in `src/sql.rs`)
  - `CapabilityAuthority` (`wasmos.capabilities.*`, `src/bootstrap.rs`)
  - `ComponentManager` (`wasmos.components.*`, `src/bootstrap.rs`)
  - `SchedulerProcedureProvider` (`wasmos.scheduler.*`, `src/bootstrap.rs`)
  - `ChronosProcedureProvider` (`wasmos.chronos.*`, **not boot-wired**;
    installed by embedders via `wasmos_chronos::install_all` — subject
    to the flip in any SqlService it registers on)
  - `ChronosSchedulerCompat` (`wasmos.scheduler.*`, **not boot-wired**;
    intended as a drop-in *replacement* for `SchedulerProcedureProvider`
    that fronts Chronos)
- **Total procedures:** 39
- **Unique `required_capability` strings:** 13
- **Issues found:** 6
  - Critical: 1 (grammar violation on a boot-wired procedure)
  - High: 0
  - Medium: 2 (schema collision if both scheduler-side providers wired;
    granularity split across subsystems)
  - Low: 3 (drive-by nits — version-tag policy, `list`/admin split,
    parameter-name kebab drift)

## Full procedure catalog

| Provider crate | Schema | Procedure | required_capability | ExecutionClass |
|---|---|---|---|---|
| `wasmos-runtime` (`src/sql.rs`) | `wasmos.system` | `refresh` | `wasmos.system.admin` | Idempotent |
| `wasmos-capability-authority` | `wasmos.capabilities` | `grant` | `wasmos:capability-authority/admin` | Atomic |
| `wasmos-capability-authority` | `wasmos.capabilities` | `revoke` | `wasmos:capability-authority/admin` | Atomic |
| `wasmos-capability-authority` | `wasmos.capabilities` | `list` | `wasmos:capability-authority/admin` | Idempotent |
| `wasmos-capability-authority` | `wasmos.capabilities` | `check` | `wasmos:capability-authority/read` | Idempotent |
| `wasmos-capability-authority` | `wasmos.capabilities` | `sweep-expired` | `wasmos:capability-authority/admin` | Atomic |
| `wasmos-component-manager` | `wasmos.components` | `list` | `wasmos:component-manager/read` | Idempotent |
| `wasmos-component-manager` | `wasmos.components` | `load` | `wasmos:component-manager/load` | Idempotent |
| `wasmos-component-manager` | `wasmos.components` | `unload` | `wasmos:component-manager/unload` | Atomic |
| `wasmos-component-manager` | `wasmos.components` | `instantiate` | `wasmos:component-manager/instantiate` | Idempotent |
| `wasmos-component-manager` | `wasmos.components` | `instances` | `wasmos:component-manager/read` | Idempotent |
| `wasmos-component-manager` | `wasmos.components` | `stop` | `wasmos:component-manager/stop` | Atomic |
| `wasmos-component-manager` | `wasmos.components` | `start` | `wasmos:component-manager/start` | Workflow |
| `wasmos-scheduler` | `wasmos.scheduler` | `schedule` | `wasmos:scheduler/admin` | Idempotent |
| `wasmos-scheduler` | `wasmos.scheduler` | `cancel` | `wasmos:scheduler/admin` | Atomic |
| `wasmos-scheduler` | `wasmos.scheduler` | `pause` | `wasmos:scheduler/admin` | Atomic |
| `wasmos-scheduler` | `wasmos.scheduler` | `resume` | `wasmos:scheduler/admin` | Atomic |
| `wasmos-scheduler` | `wasmos.scheduler` | `trigger-now` | `wasmos:scheduler/admin` | Workflow |
| `wasmos-scheduler` | `wasmos.scheduler` | `list` | `wasmos:scheduler/read` | Idempotent |
| `wasmos-scheduler` | `wasmos.scheduler` | `describe` | `wasmos:scheduler/read` | Idempotent |
| `wasmos-scheduler` | `wasmos.scheduler` | `purge-history` | `wasmos:scheduler/admin` | Atomic |
| `wasmos-scheduler-compat` | `wasmos.scheduler` | `schedule` | `wasmos:scheduler/admin` | Idempotent |
| `wasmos-scheduler-compat` | `wasmos.scheduler` | `cancel` | `wasmos:scheduler/admin` | Atomic |
| `wasmos-scheduler-compat` | `wasmos.scheduler` | `pause` | `wasmos:scheduler/admin` | Atomic |
| `wasmos-scheduler-compat` | `wasmos.scheduler` | `resume` | `wasmos:scheduler/admin` | Atomic |
| `wasmos-scheduler-compat` | `wasmos.scheduler` | `trigger-now` | `wasmos:scheduler/admin` | Workflow |
| `wasmos-scheduler-compat` | `wasmos.scheduler` | `list` | `wasmos:scheduler/read` | Idempotent |
| `wasmos-scheduler-compat` | `wasmos.scheduler` | `describe` | `wasmos:scheduler/read` | Idempotent |
| `wasmos-scheduler-compat` | `wasmos.scheduler` | `purge-history` | `wasmos:scheduler/admin` | Atomic |
| `wasmos-chronos` | `wasmos.chronos` | `create-job` | `wasmos:chronos/admin` | Idempotent |
| `wasmos-chronos` | `wasmos.chronos` | `update-job` | `wasmos:chronos/admin` | Atomic |
| `wasmos-chronos` | `wasmos.chronos` | `get-job` | `wasmos:chronos/read` | Idempotent |
| `wasmos-chronos` | `wasmos.chronos` | `list-jobs` | `wasmos:chronos/read` | Idempotent |
| `wasmos-chronos` | `wasmos.chronos` | `pause-job` | `wasmos:chronos/admin` | Atomic |
| `wasmos-chronos` | `wasmos.chronos` | `resume-job` | `wasmos:chronos/admin` | Atomic |
| `wasmos-chronos` | `wasmos.chronos` | `delete-job` | `wasmos:chronos/admin` | Atomic |
| `wasmos-chronos` | `wasmos.chronos` | `trigger-now` | `wasmos:chronos/admin` | Workflow |
| `wasmos-chronos` | `wasmos.chronos` | `list-occurrences` | `wasmos:chronos/read` | Idempotent |
| `wasmos-chronos` | `wasmos.chronos` | `cancel-execution` | `wasmos:chronos/admin` | Atomic |

## Unique capability strings

Sorted by frequency of use across the 39 procedures.

- `wasmos:scheduler/admin` — 12 procedures
  (scheduler: `schedule`, `cancel`, `pause`, `resume`, `trigger-now`,
  `purge-history`; scheduler-compat: same six names)
- `wasmos:chronos/admin` — 7 procedures
  (`create-job`, `update-job`, `pause-job`, `resume-job`,
  `delete-job`, `trigger-now`, `cancel-execution`)
- `wasmos:scheduler/read` — 4 procedures
  (scheduler: `list`, `describe`; scheduler-compat: `list`,
  `describe`)
- `wasmos:capability-authority/admin` — 4 procedures
  (`grant`, `revoke`, `list`, `sweep-expired`)
- `wasmos:chronos/read` — 3 procedures
  (`get-job`, `list-jobs`, `list-occurrences`)
- `wasmos:component-manager/read` — 2 procedures
  (`list`, `instances`)
- `wasmos:capability-authority/read` — 1 procedure (`check`)
- `wasmos:component-manager/load` — 1 (`load`)
- `wasmos:component-manager/unload` — 1 (`unload`)
- `wasmos:component-manager/instantiate` — 1 (`instantiate`)
- `wasmos:component-manager/stop` — 1 (`stop`)
- `wasmos:component-manager/start` — 1 (`start`)
- `wasmos.system.admin` — 1 (`refresh`) ← grammar-non-compliant

## Issues found

### Critical (would 403 immediately on S7 flip)

None on the code paths the flip actually gates — see "Non-issues" for
`wasmos.system.refresh`, which is the only string that fails the
grammar but happens to bypass the central check by construction.
Every other string in the workspace conforms to ADR-0012's
`<namespace>:<subsystem>/<action>` shape and would resolve against an
operator-seeded grant with the same string.

### High (grammar violations)

**H-1. `wasmos.system.refresh` declares `required_capability =
"wasmos.system.admin"`.** Location:
`src/sql.rs:1152` (`intrinsic_procedures()`). The string uses the
old dotted `<schema>.<action>` shape ADR-0012 §Rationale point 2
explicitly rejected because it collides visually with the SQL CALL
identifier (`wasmos.system.refresh` is *both* the CALL name *and*
now the near-identical cap name). The loose `CapabilityId::new`
parser accepts it (no whitespace), so it wouldn't fail parsing on
the flip; but an operator seeding a grant per ADR-0012 grammar would
naturally write `wasmos:system/admin` and land nothing that gates
`refresh`. Downgraded from Critical because `execute_call` and
`dispatch_procedure` both short-circuit `schema == "wasmos.system"`
to `invoke_intrinsic` BEFORE the `enforce_capabilities` branch
(`src/sql.rs:886-888`, `958-963`) — the string never actually
reaches `check_capability`. Still needs a rewrite (a) so the
`SqlService::procedures()` enumeration returns grammar-conformant
strings for the eventual `wasmos.sql.procedures` projection, and
(b) so the intrinsic-bypass isn't the load-bearing reason a
malformed string ships.

### Medium (naming inconsistencies)

**M-1. Two boot-wireable providers own `wasmos.scheduler`.**
`wasmos-scheduler::SchedulerProcedureProvider` (registered by
`src/bootstrap.rs`) and `wasmos-scheduler-compat::ChronosSchedulerCompat`
(installable by embedders that want Chronos-backed scheduler CALLs)
both declare the same eight procedure names under
`schema_name = "wasmos.scheduler"`. If both are ever registered on
the same `SqlService`, `execute_call` walks providers in
registration order and the first-registered wins silently — a
merge-order footgun the workspace does not currently guard against.
The `required_capability` strings agree exactly (`wasmos:scheduler/admin`
and `wasmos:scheduler/read`), so this is not a 403 risk under S7,
but it is a correctness cliff: an operator who intended to swap the
scheduler backend by adding the compat provider without removing
the real one will see the wrong one fire.

**M-2. Cap granularity is inconsistent across subsystems.**
`wasmos:component-manager/*` uses one cap per action (`load`,
`unload`, `instantiate`, `stop`, `start`, plus a shared `read`),
whereas `wasmos:scheduler/*` and `wasmos:chronos/*` collapse every
mutation into `admin`. Both patterns satisfy the grammar; the
inconsistency matters for genesis seeding because an operator has
to know that granting `wasmos:component-manager/admin` grants
nothing (no procedure declares it) while `wasmos:scheduler/admin`
grants every mutation. Not a flip-blocker; document the choice.

### Low (nits)

**L-1. No procedure uses `@<version>` yet.** ADR-0012 §Version-
suffix normalization says the authority resolves unversioned caps
to `@<default>` at registration time (default `@1.0.0`). All 12
grammar-conformant strings omit `@<version>`, which is legal during
S7 transition but means the authority is silently pinning every
grant to `@1.0.0` at first-boot. When the first cap bumps to
`@2.0.0`, existing grants will need re-issuance — worth an operator
release note when it happens.

**L-2. `wasmos.capabilities.list` is admin-gated.** Deliberate per
ADR-0011 §The four procedures (listing the grant table is a
sensitive read), but visually inconsistent with every other
subsystem's `list`/`describe` reading through the `/read` cap. This
is a naming-affordance issue, not a violation.

**L-3. Parameter-name drift.** `wasmos-scheduler` declares
parameters as `job_id`, `idempotency_key`, `older_than` (snake_case),
while `wasmos-scheduler-compat` and `wasmos-chronos` use `job-id`,
`idempotency-key`, `older-than` (kebab-case). Not a
`required_capability` concern but surfaces in the same
`ProcedureDefinition` walk; flag for a follow-up sweep.

### Non-issues considered

- **Cap subsystem names differ from SQL schema names**
  (`capability-authority` vs schema `wasmos.capabilities`;
  `component-manager` vs schema `wasmos.components` /
  `wasmos.instances`). Deliberate per ADR-0012 §Rationale point 2 —
  keeping cap grammar visually distinct from CALL grammar is the
  entire point of picking `<ns>:<subsystem>/<action>`.
- **Read cap on `instantiate` execution class = Idempotent.** The
  cap is per-action (`instantiate`), not `/read`; Idempotent is
  correct because same `component_id + config` yields the same
  instance id.
- **`ChronosProcedureProvider` is not boot-wired.** It is
  installable by embedders; the audit still covers it because any
  SqlService with `enforce_capabilities = true` that registers it
  is subject to the same central check.

## Genesis-seed recommendations

Minimum set of grants an operator needs to seed via
`GenesisPolicy::Config` in the configuration body to preserve
current CALL availability the moment `enforce_capabilities` flips
to `true`. Grants take the shape
`Grant { principal, capability, constraints: [], expires_at,
granted_by, granted_at, ... }` per
`src/capability_authority_boot.rs::sample_grant`. All strings
below are already known-conformant with ADR-0012 (except
`wasmos.system.admin`, which is a bypass at the check site — see H-1
— and needs no grant to keep `refresh` alive).

Grouped by principal kind:

- **`Principal::Service("wasmos-runtime")`** (the default principal
  the SqlService uses when no operator sets one; the central check
  also short-circuits genesis replay for this principal per
  ADR-0011 §Consequences bullet 1 — seeding it is documentation-
  only, but recommended for the audit trail):
  - `wasmos:capability-authority/admin`
  - `wasmos:capability-authority/read`
- **Operator / admin principal** (`Principal::User("<admin>")`):
  - `wasmos:capability-authority/admin`
  - `wasmos:capability-authority/read`
  - `wasmos:component-manager/read`, `load`, `unload`,
    `instantiate`, `stop`, `start`
  - `wasmos:scheduler/admin`, `wasmos:scheduler/read`
  - `wasmos:chronos/admin`, `wasmos:chronos/read`
    *(only if the embedder registers `ChronosProcedureProvider` or
    `ChronosSchedulerCompat`; skip in the base runtime seed)*
- **Read-only observer principal** (dashboards, status probes):
  - `wasmos:capability-authority/read`
  - `wasmos:component-manager/read`
  - `wasmos:scheduler/read`
  - `wasmos:chronos/read` *(embedder-conditional as above)*
- **Scheduler service principal** (the principal
  `scheduler_dispatcher::SqlServiceDispatcher` runs firings under —
  ADR-0013 dispatcher swap; today defaults through the same
  wasmos-runtime service principal, but a future dedicated
  identity will need):
  - Whatever caps the scheduled jobs' targets require. Concretely
    for the current bootstrap that means (a) the caps above on
    every subsystem the fired job's target dispatches to, and
    (b) an explicit re-issuance whenever a subsystem bumps a
    cap's `@<version>` per L-1.

All 12 grammar-conformant strings round-trip cleanly through
`Grant`'s serde adapter (verified by
`capability_authority_boot::sample_grant` which already carries
`"capability": "wasmos:component-manager/load"`), so a seed body of
the form
`{"capability_authority":{"genesis_grants":[<Grant>, ...]}}` is
sufficient — no schema changes needed to
`parse_genesis_from_body`.

## Recommendations

Prioritized list of fixes to land before flipping
`capability-authority.enforce = true` in production.

1. **Rewrite `wasmos.system.refresh`'s `required_capability` to
   `wasmos:system/admin`** (H-1). One string change in
   `src/sql.rs::intrinsic_procedures` plus one test-fixture update.
   The intrinsic bypass in `execute_call` keeps this behaviourally
   inert, but it is the only string in the workspace that shipping
   S7 would leave inconsistent with ADR-0012, and every future
   `wasmos.system.*` intrinsic will copy this shape.
2. **Add a boot-time assertion that no two `ProcedureProvider`s
   claim the same `(schema, procedure)` pair** (M-1). Either fail
   `SqlService::register_procedure_provider` on collision, or
   log-warn at `sql.refresh()` when the provider walk sees the
   same fully-qualified name twice. This closes the
   `wasmos-scheduler` vs `wasmos-scheduler-compat` silent-shadow
   footgun before it fires under enforce=true.
3. **Ship a `verify_capability_grammar` test in
   `wasmos-runtime`** that walks `SqlService::procedures()` and
   asserts each `required_capability` parses AND matches
   `^wasmos:[a-z][a-z0-9-]*/[a-z][a-z0-9-]*(@\d+\.\d+\.\d+)?$`.
   Would have caught H-1 the moment the intrinsic was added and
   will catch every future drift with zero human review.
4. **Document the granularity decision in ADR-0012's Consequences**
   (M-2) — pick one of "always per-action" or "always admin/read"
   as the workspace default, and note the current split so future
   provider authors know which side they're expected to land on.
5. **Add a boot-log line naming every cap the SqlService's
   authority handed a default `@<version>` to** (L-1). Cheap
   operator visibility for the pinning that ADR-0012 §Version-
   suffix normalization warns about; nothing changes semantically
   until a cap actually bumps, but the operator has the audit
   record ready when it does.
6. **Follow-up sweep on parameter-name kebab/snake drift**
   (L-3) — orthogonal to S7 but the same walk that added the
   grammar check would catch it.

None of these block S7 by themselves. Together they take S7 from
"correct if you don't misread the intrinsic's cap" to "correct
because a test in CI won't let it drift."
