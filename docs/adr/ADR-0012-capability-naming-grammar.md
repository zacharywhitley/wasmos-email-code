# ADR 0012 — Grammar for `required_capability` strings

- **Status:** Accepted
- **Date:** 2026-08-01
- **Accepted:** 2026-08-23 — grammar enforced by `every_required_capability_matches_adr_0012_grammar` guardrail tests across sql, capability-authority, component-manager, and chronos crates. Grants stored under the `<namespace>:<subsystem>/<action>` shape throughout.
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `src/procedures.rs` (the `ProcedureDefinition::required_capability: String` field this ADR types),
  `wit/deps/wasmos-sql-procedure/procedure.wit` (WIT origin of the field; also stringly-typed),
  `docs/adr/ADR-0003-http-as-runtime-capability.md` (established `wasmos:runtime/http@0.3.0` shape),
  `docs/adr/ADR-0007-websocket-capability.md` (same shape for websocket),
  `docs/adr/ADR-0009-zerofs-wasm-as-fs-backing.md` §Phase 6 (deferred `wasmos:runtime/object-store@0.1.0` — same shape),
  `docs/adr/ADR-0010-component-manager-procedures.md` *(planned; declares §17 CALLs for component-manager — will follow this grammar)*,
  `docs/adr/ADR-0011-capability-authority-procedures.md` *(planned; declares §17 CALLs for the authority + owns the S7 enforcement flip — will follow this grammar)*,
  `docs/adr/ADR-0013-scheduler-procedures.md` *(planned; declares §17 CALLs for scheduler — will follow this grammar)*
- **Related memory:** `wasip3-phase3-complete` (wit-bindgen 0.60 recipe fixes package-syntax as `<ns>:<pkg>/<iface>@<ver>` across the tree)

## Context

`ProcedureDefinition::required_capability` in `src/procedures.rs` is a bare
`String` today, and Slice-11's central check is "present-but-permissive"
(accepts any principal, comment at `procedures.rs:37-40`). Every §17
implementation plan lands its own string vocabulary; none of them agrees
with the others. Concretely, the four upstream workstream plans in the
S7-enforcement-flip lineage propose:

| Plan | Example `required_capability` string | Shape |
|---|---|---|
| Slice 9c-2 (sql extensions) | *(none declared — extensions register scalars, not procedures)* | n/a |
| Component-manager (`0010-…`, planned) | `components.load`, `components.instantiate`, `components.read`, `components.unload`, `components.stop`, `components.start` | dotted, **no namespace** |
| Capability-authority (`0011-…`, planned) | `wasmos.capability-authority`, `wasmos.capability-authority.read`, `wasmos.capability-authority.recover` | SQL-schema-style dotted |
| Scheduler (`0013-…`, planned) | `wasmos:scheduler/admin` | WIT-style `<ns>:<pkg>/<iface>` |

Three grammars, one field, one central check. When S7 flips
`capability-authority.enforce = true` the authority must resolve every
`required_capability` against its grant index; mixed grammars force it
to either (a) run per-caller normalization heuristics, or (b) reject
whichever grammar drifts. Both are worse than picking a shape now,
while the strings are still in plan documents and none of them is
shipping enforcement.

The shape also has to coexist with two neighbouring string spaces
without being confused for either:

- **SQL identifiers.** `SqlService` dispatches procedures by
  `schema_name.procedure_name` (e.g. `wasmos.components.load` is the
  CALL identifier). Making the capability grammar dotted too invites
  the exact bug where an operator types `wasmos.components.load` and
  can't tell whether it's the CALL or the cap.
- **Capability WITs.** `wasmos:runtime/http@0.3.0` (ADR-0003),
  `wasmos:runtime/websocket@…` (ADR-0007), planned
  `wasmos:runtime/object-store@0.1.0` (ADR-0009 Phase 6) all name
  themselves in the standard WIT `<namespace>:<package>/<interface>@<version>`
  form. The capability *authority* index is going to reason about
  these WIT-declared caps as well as the procedure-guarding caps this
  ADR is about; sharing one grammar keeps that index uniform.

The unified-roadmap synthesis in the parent workflow flagged this
explicitly as **Top Open Design Question #5** — *"Capability naming
convention … Blocks S7 enforcement flip. Needs one ADR fixing the
grammar before the flip goes in."* This ADR is that fix.

## Decision

**All `required_capability` strings — and every capability identifier
the authority indexes, whether procedure-guarding or WIT-interface-
guarding — use the WIT-style grammar**

```
<namespace>:<subsystem>/<action>[@<version>]
```

where

- `<namespace>` is `wasmos` for anything wasmos owns; other namespaces
  are permitted for foreign-issued caps (e.g. `wasmcm:…`, `wasip2:…`)
  and are matched verbatim.
- `<subsystem>` is the wasmos subsystem asserting the cap
  (`component-manager`, `scheduler`, `capability-authority`,
  `runtime`, `sql`, …). Kebab-case, ASCII, `[a-z][a-z0-9-]*`.
- `<action>` is the verb or noun scoped to that subsystem
  (`load`, `instantiate`, `admin`, `read`, `revoke`, `http`, …).
  Kebab-case, `[a-z][a-z0-9-]*`. Dot separators are **not** permitted
  inside `<action>` — sub-actions become extra path segments only if a
  future need surfaces; today one segment is enough.
- `@<version>` is the SemVer of the capability contract, optional at
  the string level but strongly recommended for WIT-interface-guarding
  caps (matches the version on the WIT `package` line). Procedure-
  guarding caps MAY omit it while the authority is still under S7
  transition; once flipped, omitting `@` binds to the authority's
  currently-registered default version (initially `@1.0.0` for every
  procedure-guarding cap).

Concrete examples, per subsystem:

| Subsystem | Old string (per prior plan) | Grammar-compliant form |
|---|---|---|
| component-manager | `components.load` | `wasmos:component-manager/load` |
| component-manager | `components.instantiate` | `wasmos:component-manager/instantiate` |
| component-manager | `components.read` | `wasmos:component-manager/read` |
| component-manager | `components.unload` | `wasmos:component-manager/unload` |
| component-manager | `components.stop` | `wasmos:component-manager/stop` |
| component-manager | `components.start` | `wasmos:component-manager/start` |
| capability-authority | `wasmos.capability-authority` | `wasmos:capability-authority/admin` |
| capability-authority | `wasmos.capability-authority.read` | `wasmos:capability-authority/read` |
| capability-authority | `wasmos.capability-authority.recover` | `wasmos:capability-authority/recover` |
| scheduler | `wasmos:scheduler/admin` | `wasmos:scheduler/admin` *(no rewrite — already compliant)* |
| scheduler *(implied by procedures)* | *(add)* | `wasmos:scheduler/read` |
| runtime (already-shipped WIT caps) | `wasmos:runtime/http@0.3.0` | `wasmos:runtime/http@0.3.0` *(no rewrite — grammar is ADR-0003's precedent)* |
| runtime | `wasmos:runtime/websocket@…` | *(unchanged; ADR-0007)* |
| runtime *(planned)* | `wasmos:runtime/object-store@0.1.0` | *(unchanged; ADR-0009 Phase 6)* |

The `required_capability` field stays `String` in Rust and stays
`string` in `procedure.wit`. This ADR is a **grammar decision**, not a
type-system decision — parsing/validation is a helper on the
authority, and typed representation is a Slice-12+ concern the WIT
survey already flags.

## Rationale

Three properties dominate the choice, in decreasing weight.

### 1. Aligns with the vocabulary the authority will already know

Every capability the authority will hand out to *guests* is already
WIT-named — `wasmos:runtime/http@0.3.0`, `wasmos:runtime/websocket@…`,
`wasmcm:host/core-engine`, `wasip2:host/primitives`, and so on. When
S7 flips, the authority's grant table becomes the single source of
truth for both (a) which principal can invoke which CALL and (b)
which principal can import which WIT interface. Splitting those into
two grammars would either force the authority to normalize at every
lookup, or force operators to memorise which grammar applies to which
row. One grammar collapses that into one lookup path.

### 2. Distinct from the SQL identifier grammar

SQL schema/procedure names are `<schema>.<procedure>` — the CALL
`wasmos.components.load` is `schema=wasmos.components`,
`procedure=load` in the SqlService dispatch (`src/sql.rs`
`execute_call`). If capabilities were spelled the same way, an
operator log line reading

```
denied wasmos.components.load for principal component:abc
```

is ambiguous: is that the CALL name or the cap that gates it? With
the WIT grammar, `wasmos:component-manager/load denied for CALL
wasmos.components.load` is unambiguous — the `:` and `/` visibly
distinguish the cap from the CALL that requires it.

### 3. Headroom for versioning without a second migration

Capability contracts evolve. `wasmos:runtime/http` is already at
`@0.2.0` because the WIT surface bumped once. Procedure-guarding
caps will bump too — as soon as
`wasmos:component-manager/instantiate` grows a required
`caps: list<capability>` argument, the pre-caps `@1.0.0` grant
should stop admitting the post-caps `@2.0.0` invocation. Baking
`@<version>` into the grammar today means the authority never has
to grow a parallel "version" column on grants: the string carries
the pin. Grants without `@` bind to the current default at
registration time and get frozen there (audit-logged), matching how
`Cargo.toml` treats `1.2.3` vs `^1.2`.

### Rejected alternatives (each considered, each with a reason)

- **Dotted `wasmos.<subsystem>.<action>`.** This is the
  capability-authority plan's shape. Rejected because it collides
  visually with the SQL CALL grammar (`wasmos.components.load`) and
  offers no natural place to hang a version. Every log line that
  mixes CALL names and cap names becomes harder to read.
- **Kebab-only `wasmos-<subsystem>-<action>`.** Flat. No delimiter
  between subsystem and action, so parsing has to guess where the
  boundary lies (`wasmos-component-manager-load` — is the action
  `manager-load` or is the subsystem `component-manager` and the
  action `load`?). Rejected on parsing ambiguity alone.
- **Colon-only `wasmos:<subsystem>:<action>`.** Removes the `/` in
  favour of a second `:`. Rejected because it drifts from the WIT
  reference grammar (`<ns>:<pkg>/<iface>`) that ADR-0003, ADR-0007,
  ADR-0009 already establish; adopting it would leave capability-
  guarding caps looking like their WIT-guarding siblings but subtly
  different (three colons instead of one colon + one slash).
- **Bare dotted-verbs `components.load` (the component-manager plan's
  shape).** Namespace-free. Rejected because a foreign cap
  (`wasmcm:host/core-engine`, `wasip2:host/primitives`) can never be
  named in the same table without prefixing something, and the moment
  you prefix `wasmos` you've adopted grammar (1) or grammar (this
  ADR); no gain from the intermediate step.
- **URI-shaped `cap:wasmos:component-manager/load`.** Adds a leading
  `cap:` scheme. Rejected as noise — every string in this field is a
  capability by construction (it's the field's name and its home in
  the WIT); the scheme prefix carries zero information.

## Consequences

### Prior plans that need string rewrites

The plans surveyed above were authored before this grammar existed;
each names strings that predate it. The rewrites are mechanical:

- **Component-manager plan.** All seven `required_capability` strings
  in the Procedures-exposed table (`components.list`,
  `components.load`, `components.unload`, `components.instantiate`,
  `components.instances`, `components.stop`, `components.start`)
  become `wasmos:component-manager/<action>` where `<action>` is
  `read` (for `list`, `instances`), `load`, `unload`, `instantiate`,
  `stop`, `start`. Change is local to the plan document and to the
  Slice-A `ProcedureDefinition` literals; no test or WIT surface
  churn.
- **Capability-authority plan.** All three variants
  (`wasmos.capability-authority`, `…-authority.read`,
  `…-authority.recover`) become
  `wasmos:capability-authority/{admin,read,recover}`. Same locality
  as above; additionally the plan's central-check circularity note
  (§7 risk 1) can now name the exact string the authority
  short-circuits for itself (`wasmos:capability-authority/admin` for
  `Principal::Service("wasmos-runtime")`).
- **Scheduler plan.** `wasmos:scheduler/admin` is already compliant —
  **no rewrite**. Only additive: the read-side procedures (`list`,
  `describe`) should split off `wasmos:scheduler/read` rather than
  reusing `admin`, to match the read/write split the other two plans
  land.
- **Slice 9c-2 plan.** Declares no `required_capability` strings —
  SQL extensions register scalars via a separate wit surface, not via
  `ProcedureProvider`. Nothing to rewrite. The reverse-string demo's
  scalar callback path is unaffected.

### How the three companion §17 ADRs use this

- **`0010-component-manager-procedures.md` (planned)** declares its
  seven CALLs' `required_capability` entries per this grammar and
  cites this ADR as the reference. The Slice-A skeleton, which is
  where the string literals actually live in Rust, adopts the
  post-rewrite form on first landing — no interim string ever ships.
- **`0013-scheduler-procedures.md` (planned)** adopts the same
  reference, adds the missing read-side cap
  (`wasmos:scheduler/read`), and keeps `wasmos:scheduler/admin`
  untouched.
- **`0011-capability-authority-procedures.md` (planned)** is the ADR
  where this grammar becomes load-bearing: the authority's grant
  index keys on strings in this exact form, its S7 enforcement flip
  compares `required_capability` against those keys byte-for-byte
  (after the optional `@<version>` normalization described below),
  and its `check(principal, capability, constraints)` procedure's
  `capability` parameter is typed `capability-id` at the WIT layer
  once the typed-parameter migration lands (Slice 12+).

ADR-0009 (zerofs) is untouched; its Phase-6 deferred capability
already used `wasmos:runtime/object-store@0.1.0`, which is prior art
for this grammar rather than something to migrate.

### Version-suffix normalization

The authority accepts strings with or without `@<version>`. The
normalization rule at S7-flip time is:

1. If the string has `@<version>`, use verbatim as the grant key.
2. If it has no `@`, resolve to `@<default>` where `<default>` is the
   version the subsystem registered for that cap at boot. First
   default for every wasmos-owned procedure-guarding cap is
   `@1.0.0`; subsystem ADRs bump this when their argument shape
   changes.
3. Foreign-namespace caps (`wasmcm:*`, `wasip2:*`, etc.) MUST use the
   version the foreign WIT declares. No implicit `@1.0.0` fallback,
   because the source of truth lives outside wasmos.

Grants stored in `SqliteGrantStore` (per the authority plan) always
carry the resolved form; audit records log both the caller's raw
string and the resolved form so the resolution is traceable.

### Cap granularity: per-action vs `/admin`+`/read`

The grammar admits two granularity shapes and the workspace ships both.
Surfaced by the S7 audit (`docs/design/s7-capability-audit.md`, M-2)
after all four §17 providers landed:

- **Per-action.** One cap per mutating verb, plus a shared reader:
  `wasmos:component-manager/{load,unload,instantiate,start,stop}` +
  `wasmos:component-manager/read`. Precise least-privilege — an operator
  can grant `load` without also granting `unload`, and a runbook that
  wants "restart this component" gets exactly `stop` + `start` without
  a hidden path to `unload`. Downside: N+1 grants per principal per
  subsystem, and easy to seed six of seven and wonder why one CALL
  still 403s.
- **Coarse admin/read.** Two caps per subsystem, mutations collapsed:
  `wasmos:scheduler/{admin,read}`, `wasmos:chronos/{admin,read}`,
  `wasmos:capability-authority/{admin,read}`. Two-cap surface is
  trivial to reason about and trivial to seed. Downside: no way to
  grant "read plus one specific mutation" — the smallest write-capable
  grant is the whole mutation blob.

The trade-off is real and neither shape is wrong. What matters for
operators is that a grant of `wasmos:<subsystem>/admin` behaves
oppositely across the two: for scheduler/chronos/authority it grants
every mutation, for component-manager it grants **nothing** (no
procedure declares `wasmos:component-manager/admin`). This ADR does
not backport uniformity — churning a shipped provider's cap surface
would invalidate existing seeded grants for no operator win — but
does pick a default for what lands next.

**Workspace default: `/admin` + `/read` for new subsystems.**
Per-action is reserved for subsystems where the verbs are qualitatively
different privileges, not merely different verbs on the same object.
`component-manager` earns per-action because `load` (introducing new
code into the runtime) is a categorically different trust decision
from `stop` (halting code already trusted enough to have been loaded).
Most subsystems don't have that split; a scheduler's `pause` and
`cancel` are the same trust decision applied to different rows.

**Current inconsistency stands, documented:**

- `wasmos:component-manager/*` — per-action (five mutating caps + `read`).
- `wasmos:scheduler/*`, `wasmos:chronos/*`,
  `wasmos:capability-authority/*` — admin/read.

Future subsystem authors default to admin/read unless they can name a
concrete operator scenario where a single write cap in the middle of
the surface is worth carrying. If the case is real, per-action is
still fully in-grammar and the authority indexes it identically.

### Non-consequences (things this ADR does NOT change)

- **`ProcedureDefinition::required_capability` stays `String`.** No
  type-system migration lands here. When the Slice-12+ bindgen bridge
  arrives, the field can grow into a typed `capability-id` variant
  without breaking the grammar this ADR pins.
- **`InvocationContext::capabilities: Vec<String>` shape.** Also
  stays stringly-typed; entries in it are the *same* grammar as
  `required_capability`. Nothing about how the SqlService assembles
  the context vector changes.
- **WIT files themselves.** Neither `procedure.wit` nor any
  capability WIT is edited. `procedure.wit`'s
  `required-capability: string` field is already a string; the
  grammar is a *usage* convention documented on the field's rustdoc
  when Slice A lands, not a WIT schema change.
- **Foreign namespaces.** `wasmcm:*`, `wasip2:*`, `host:wasmtime@*`
  etc. are used as-is; wasmos does not re-name them into a
  `wasmos:…` alias. Interop wins over cosmetic uniformity.

### Positive

- **One grammar across procedure-guarding and WIT-guarding caps.** The
  authority's grant index is a single dictionary rather than two.
- **Unambiguous audit log lines.** Cap names (`:` + `/`) never look
  like CALL names (`.`). Log-scrapers and dashboards benefit.
- **Version headroom baked in.** No second migration when caps start
  needing SemVer pins.
- **Migration is cheap now, expensive later.** All three subsystem
  plans are still in plan-document form; changing string literals in
  markdown and unwritten `ProcedureDefinition` initializers costs
  nothing. Post-S7, changing them would require grant-store rewrites
  plus operator-facing communication.

### Negative / open

- **The `@<version>` default binding is stateful.** A cap registered
  with default `@1.0.0` today and bumped to `@2.0.0` later must
  either (a) treat old grants as `@1.0.0` and require re-grant, or
  (b) treat old grants as "any version". The authority plan needs to
  pick one; recommended default is (a) for safety, with an opt-in
  `@*` wildcard for operators who deliberately want floating grants.
  This is a **companion decision** for `0011-…`, not this ADR.
- **Kebab-case on `<subsystem>` and `<action>` is a lint, not a
  parser rule.** The grammar accepts any `[a-z][a-z0-9-]*`; catching
  `wasmos:ComponentManager/Load` at authorship time relies on a
  linter, not on rejection at the string level. The authority MAY
  reject non-lowercase strings at grant time to enforce it; the
  procedure registrar SHOULD warn.
- **No sub-path segments today.** `<action>` is a single kebab token.
  If a subsystem later needs `wasmos:component-manager/instances/gc`
  the grammar allows the extra `/`, but no current plan uses it and
  the authority parser does not need to handle it yet. Reopening
  this ADR (or a successor) is the right move if it becomes a felt
  gap rather than a hypothetical.
