# ADR 0024 — Typed parameter migration (Slice-12+)

- **Status:** Proposed
- **Date:** 2026-08-07
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `docs/adr/0010-component-manager-procedures.md` §Rejected alternatives ("row-shape migration Slice-12+ concern"),
  `docs/adr/0011-capability-authority-procedures.md` §Consequences ("`parameter-type` remains stringly-typed (Slice-11 shape) … when the Slice-12+ bindgen bridge lands"),
  `docs/adr/0012-capability-naming-grammar.md` §Rationale ("typed representation is a Slice-12+ concern the WIT authority defers"),
  `docs/adr/0013-scheduler-procedures.md` (early scheduler ADR that established the Slice-11 shape),
  `wit/deps/wasmos-sql-procedure/procedure.wit` (§`parameter-definition.parameter-type` — the string field this ADR replaces),
  `crates/wasmos-sql-types/src/procedures.rs` (`ParameterDefinition::parameter_type: String` — the Rust mirror this ADR replaces).

## Context

`wasmos:sql-procedure@1.0.0`'s
`parameter-definition.parameter-type` is a string —
`"uuid"`, `"policy-json"`, `"instance-id"`, `"capability-id"`,
`"principal-ref"`, `"bytes-or-path"`, `"string"`, `"u32"`. The
SQL service passes the raw `value` variant through without
coercion; every provider re-parses it, mostly by hand-rolled
`match arms + type_name` scaffolding.

The Slice-11 module docstrings + every Slice-11-era ADR flag
this as **temporary**. From ADR-0010 §Rationale: *"the
Slice-11 opaque-string convention (`parameter_type` as a
string) is a bridge until the typed-parameter migration lands."*
From ADR-0011 §Consequences: *"`parameter-type` remains
stringly-typed. When the Slice-12+ bindgen bridge lands, the
parameter types get real WIT variants and the authority's
parse step becomes a decode step."*

The cost of NOT landing Slice-12:

1. **Argument-parsing bugs are a whole class of latent
   vulnerabilities.** Every provider owns its own decode step.
   A provider that mishandles a malformed `principal-ref`
   string (missing colon, invalid kind, wrong quoting) fails
   ways the SQL service cannot pre-empt. Concrete history: two
   of the three current providers have had at least one
   Slice-11-shape decode bug caught in code review; nothing
   guarantees they were the last.

2. **The central capability check cannot enforce type-shape
   constraints.** ADR-0011's `authority.check(...)` sees
   `capability: string` and untyped constraint values; a grant
   scoped to `tenant = "acme-prod"` cannot know whether the
   caller's `tenant` argument is even a valid tenant string
   until the provider decodes it. Type-safe grants require
   type-safe parameters.

3. **wit-bindgen produces `String` for every argument.** A
   Rust host client of a WIT-defined procedure sees
   `parameter_type: String` and gets zero type-checking help;
   every downstream client re-implements the same decode
   ladder. Migrating to typed variants means bindgen emits a
   real Rust enum + destructuring; every caller gets exhaustive
   match compiled at type-check time.

4. **Documentation and tooling drift.** The `parameter-type`
   string is not a formal enum anywhere — no derived docs, no
   IDE autocomplete, no OpenAPI-style catalog. Adding a new
   type today is "grep the existing strings and pick a
   convention." Every ADR references the same nine types with
   subtly different phrasing.

The migration has been referenced as "Slice-12+" for over a
year. Nothing external is blocking it — the entire
`wasmos:sql-procedure` package is workspace-owned, and every
consuming provider is in the workspace or in isolated-workspace
sibling crates (`wasmos-chronos-guest`, `wasmos-secure-log-
admin`, `wasmos-audit-provider`, `wasmos-chronos-admin-client`).
This ADR scopes the migration and commits to shipping it.

## Decision

**Grow `wasmos:sql-procedure` to a coordinated `@2.0.0` bump**
that:

1. Replaces `parameter-definition.parameter-type: string`
   with `parameter-definition.parameter-type: parameter-type-
   kind` — a WIT `variant` with one arm per primitive type.
2. Ships a matching Rust `enum ParameterType` in
   `wasmos-sql-types::procedures` behind the same Slice-11
   `ParameterDefinition::parameter_type` field name.
3. Adds central type-check pre-invoke in the SQL service:
   arguments whose `value` variant does not match the declared
   `parameter-type-kind` are rejected with
   `ProcedureError::InvalidArgument` BEFORE the provider's
   `invoke` runs.
4. Migrates every workspace provider (`wasmos-capability-
   authority`, `wasmos-component-manager`, `wasmos-scheduler`,
   `wasmos-chronos`) to typed parameter declarations in one
   coordinated commit series.
5. Bumps every isolated-workspace guest crate
   (`wasmos-chronos-guest`, `wasmos-secure-log-admin`,
   `wasmos-audit-provider`, `wasmos-chronos-admin-client`) to
   consume `@2.0.0`.

**No `@1.0.0` compatibility bridge ships.** The workspace is
small enough (3 in-tree provider crates + 4 isolated-workspace
consumer crates) that flip-everything-at-once is
straightforwardly safer than maintaining two parallel type
shapes. See §Rationale.

### The `parameter-type-kind` variant

Nine arms, one per string in current use plus room for
extension:

```wit
variant parameter-type-kind {
    /// UUID (RFC 9562) — 128-bit tag. Wire form: `value.string`
    /// carrying the canonical 8-4-4-4-12 hex string, OR
    /// `value.bytes` carrying the 16-byte binary form. Both are
    /// accepted; the SQL service normalises to `Uuid` before
    /// invoke.
    uuid,

    /// String matching the ADR-0018 principal-ref grammar
    /// `<kind>:<id>` where kind is a kebab-case
    /// `PrincipalKind` slug. Rejected at type-check if the
    /// string does not match; the provider sees a decoded
    /// `PrincipalRef` in its argument slot.
    principal-ref,

    /// Capability id string per ADR-0012 grammar
    /// `<namespace>:<subsystem>/<action>[@<version>]`. Rejected
    /// at type-check on grammar failure.
    capability-id,

    /// Free-form UTF-8 string. No structural constraint.
    text,

    /// Unsigned 32-bit integer. Value is `value.s64` narrowed
    /// (rejected if outside `u32::MIN..=u32::MAX`).
    u32,

    /// Unsigned 64-bit integer. Value is `value.s64` narrowed
    /// (rejected if negative).
    u64,

    /// Signed 64-bit integer.
    s64,

    /// Opaque bytes. Value is `value.bytes` verbatim.
    bytes,

    /// Bytes OR a filesystem path — component-manager pattern
    /// for "wasm module inline or on disk". Value is either
    /// `value.bytes` (inline) or `value.string` (path).
    bytes-or-path,

    /// Opaque JSON blob. Value is `value.string` and MUST parse
    /// as JSON — the SQL service validates parseability, not
    /// schema. Providers own schema validation.
    ///
    /// A future ADR MAY grow `json-typed(schema-uri)` for
    /// per-procedure schema pinning; that is deliberately not
    /// this ADR's shape (schema pinning is an ecosystem-scale
    /// decision that would delay this landing).
    json,
}
```

**Renamed arms** (from the current string form to canonical
variant names):
- `"string"` → `text` (`string` is a WIT reserved-adjacent
  identifier in some tooling; `text` is unambiguous).
- `"policy-json"` → `json` (the string called out "policy"
  but the shape is just JSON; the "policy" part was schema
  intent the provider owned anyway).
- `"instance-id"` / `"component-id"` → `uuid` (both are UUIDs
  today; provider-side newtypes remain to distinguish them at
  the Rust type-check layer).

**Not added in this landing** (future ADR fodder):
- `datetime` — WASI-preview2 wall-clock semantics have a v0.2
  vs. v0.3 tension worth resolving separately.
- `duration` — same.
- `json-typed(schema)` — schema-pinning is workspace-scale
  design work.
- `enum(name, values)` — enum-shaped parameters today encode as
  `text`; typed enum arms require per-procedure catalog
  registration.

### Rust-side `ParameterType`

```rust
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ParameterType {
    Uuid,
    PrincipalRef,
    CapabilityId,
    Text,
    U32,
    U64,
    S64,
    Bytes,
    BytesOrPath,
    Json,
}
```

`#[non_exhaustive]` so a future ADR can add variants without
breaking downstream `match` — every consumer writes
`match … { … , _ => ProcedureError::InvalidArgument(...) }` from
the outset.

### Central type-check

The SQL service's `invoke` path gains one pre-invoke pass:

```rust
for (def, arg) in procedure.parameters.iter().zip(args.iter()) {
    match (&def.parameter_type, arg) {
        (ParameterType::Uuid, Value::String(s)) => Uuid::parse_str(s)?,
        (ParameterType::Uuid, Value::Bytes(b)) if b.len() == 16 => Uuid::from_bytes(b.try_into()?),
        (ParameterType::PrincipalRef, Value::String(s)) => parse_principal_ref(s)?,
        // ... etc, one arm per (type, wire-shape) tuple.
        _ => return Err(ProcedureError::InvalidArgument(...)),
    }
}
```

The pre-invoke pass produces a `Vec<TypedArgument>` — a typed
mirror of the raw `Vec<Value>` — that the provider consumes
directly. Providers drop their hand-rolled decoders; the SQL
service is the one place that decodes.

This closes the argument-parsing-bug class flagged in §Context:
a malformed `principal-ref` NEVER reaches the provider — the
central check rejects it with a diagnostic string BEFORE the
provider's own logic runs.

### Package version bump

`wasmos:sql-procedure@1.0.0` → `@2.0.0` for the WIT package.
Every downstream world / bindgen consumer updates in the same
commit series. No `@1.0.0` remains in the workspace after S6
(the migration slice cleans up the old vendored copies).

## Rationale

- **Flip-everything vs. side-by-side bridge.** A `@1.0.0` +
  `@2.0.0` bridge would require every provider to declare
  parameters twice (string form for old callers, variant form
  for new), the SQL service to maintain two central-check
  paths, and every guest to negotiate. The workspace is small
  enough (3 in-tree providers, 4 isolated-workspace consumers)
  that one atomic migration commit series is honestly simpler.
  Downstream third-party consumers (of which there are zero as
  of this ADR's date) can pin to `@1.0.0` in a fork if needed.

- **Nine arms, not fewer.** Consolidating `instance-id` /
  `component-id` / `uuid` into one arm loses provider-side
  type-check leverage — a `wasmos.components.stop(instance-id
  UUID)` accepting any UUID (including one that never named an
  instance) is worse ergonomics. The reason those don't need
  distinct WIT arms is that provider-side newtypes
  (`InstanceId(Uuid)`) do the discrimination at the Rust
  layer; the WIT surface only needs to carry the wire shape.

- **`json` stays opaque, no schema pinning.** Schema-pinned
  parameters (`json-typed(uri)`) would be nice but require an
  ecosystem-scale schema registry decision. Keep `json` as the
  MVP; a future ADR grows the typed variant additively
  (`variant parameter-type-kind { …, json-typed(string) }`).

- **`#[non_exhaustive]` on the Rust enum from S1.** Every
  future arm addition is additive; consumers pinning strict
  match arms break at compile time (the desired failure mode).

- **Bytes vs. bytes-or-path.** Component-manager's
  `wasmos.components.start(wasm-bytes-or-path bytes-or-path)`
  is the sole current caller of `bytes-or-path`. Merging it
  into `bytes` would need every callsite to distinguish "inline
  bytes" from "path to file with bytes" out-of-band. Keep the
  arm; it's honest about the polymorphism.

- **Renaming `"string"` to `text`.** WIT parsers vary on
  whether `string` is a reserved identifier in variant arms
  (wit-bindgen 0.44's parser accepts it; wit-parser 0.220+
  rejects). `text` avoids the tooling coin-flip.

## Consequences

- **`wasmos:sql-procedure@2.0.0` WIT package** replaces
  `@1.0.0`. Every `include`/`import` in the workspace and every
  isolated-workspace consumer updates in the S3 migration commit.

- **`wasmos_sql_types::procedures::ParameterDefinition`** grows
  `parameter_type: ParameterType` (was `String`). Every provider
  crate updates its parameter declarations from string literals
  to enum variants — mechanical, one commit per crate.

- **Central type-check in the SQL service** (`SqlService::
  invoke` path) — new pre-invoke pass validates + decodes
  arguments. Provider `invoke` signatures grow a
  `TypedArgument` slice parameter; the string-form path is
  removed.

- **Every provider crate's `invoke` impl shrinks.** Hand-rolled
  decoders (`match value { Value::String(s) => parse_uuid(s)?
  , _ => Err(...) }`) delete in favor of the central pass. Net
  code reduction estimated at 200-300 lines across the three
  workspace providers.

- **Every guest crate re-generates bindings.** `cargo build
  --target wasm32-wasip2` for each isolated-workspace consumer
  in the S5 migration commit. Fixture wasm binaries (in
  `tests/e2e-*/fixtures/`) need operator rebuild.

- **`wasmos:capability-authority`'s `check(...)` argument
  shape** — `capability: string, constraints_json: string`
  today. Migrates to `capability: capability-id,
  constraints: list<constraint>` in S6 as a load-bearing
  demonstration of typed constraints. ADR-0011 §Non-goals
  ("The capability naming grammar itself. Deferred to ADR
  0012.") is unaffected — grammar is unchanged; only the type
  of the argument carrying it changes.

- **Audit log format is stable.** ADR-0016's audit events
  encode arguments as JSON blobs; the typed migration
  preserves the wire encoding (a `ParameterType::Uuid`
  argument serialises to a JSON string of the canonical UUID
  form, exactly as `String` did). Historic audit rows do not
  need migration.

- **Backwards-compat for tooling.** The `wasmosctl` CLI reads
  procedure definitions and pretty-prints their parameters;
  the string-form pretty-print (`"uuid"`) is preserved by
  serializing `ParameterType::Uuid` to `"uuid"` via serde's
  `rename_all = "kebab-case"`. Downstream tools that grep for
  `parameter_type = "uuid"` in JSON still work.

- **Fixture wasm binaries in `tests/e2e-*/fixtures/`** are
  operator-built and .gitignored — no fixture-migration cost
  for the repo (operators rebuild on next test invocation).
  Fixture-build recipes in the crate READMEs stay the same.

## Rollout

Six slices. S1 lands the type shape and adapters against
`@1.0.0` still in place (allows in-place review of the enum
without breaking anything). S2–S5 flip crates one at a time.
S6 cleans up.

- **S1 — type shape.** ✅ Landed as `e1f1758`. Added
  `ParameterType` enum to `wasmos-sql-types::procedures`
  (`#[non_exhaustive]`, serde `rename_all = "kebab-case"`),
  flipped `ParameterDefinition::parameter_type` from `String`
  to `ParameterType`, added `From<&str>` bridge (every
  Slice-11 string maps to a variant; unknowns fall through to
  `Text` with `log::warn!`), and the reverse `From<ParameterType>
  for String` for WIT-bindgen callsites. Every workspace
  provider compiles unchanged because their `.into()`-based
  declarations still land the same variants. 5 new tests
  exercise the parse table + serde wire form. Single one-line
  callsite fix in `wasmos-chronos-guest`.

- **S2 — WIT `@2.0.0` add.** ✅ Landed. Vendored
  `wit/deps/wasmos-sql-procedure-v2/procedure.wit` alongside
  the existing `@1.0.0` file. The new package carries the
  10-arm `parameter-type-kind` variant + the same `types` +
  `provider` interfaces at the new version. Everything else in
  the ABI is byte-identical to `@1.0.0`. Nothing imports the
  new package yet — landing this file lets downstream review
  happen against the actual WIT shape before §S3 wires the
  central type-check.

- **S3 — SQL service central type-check.** SqlService's
  `invoke` path gains the pre-invoke pass. Behind a build
  flag `typed-args` gated on `parameter_type ==
  ParameterType::Text` — the default (Slice-11 stringly
  shape) round-trips untouched. Under `--features typed-args`
  the pre-invoke pass activates + validates. **Load-bearing**:
  central-check unit tests cover every arm's (type,
  wire-shape) tuple.

- **S4 — provider migration (workspace).** `wasmos-scheduler`,
  `wasmos-capability-authority`, `wasmos-component-manager`
  update their `procedures()` returns to use enum variants
  instead of string literals. `invoke` impls consume
  `TypedArgument` slices. Old string-parse paths deleted.
  Provider-side tests updated. One commit per crate.

- **S5 — isolated-workspace guest migration.**
  `wasmos-chronos-guest`, `wasmos-secure-log-admin`,
  `wasmos-audit-provider`, `wasmos-chronos-admin-client`
  update their `wit/deps/` to `@2.0.0` and re-generate
  bindgen. `cargo build --target wasm32-wasip2` for each
  crate. Fixture-wasm rebuild noted in each crate's README.

- **S6 — cleanup.** Delete `wit/deps/wasmos-sql-procedure/
  procedure.wit` for `@1.0.0`. Remove the string-form
  `impl From<&str> for ParameterType` migration bridge.
  Delete every `--features typed-args` flag — typed args is
  the default posture. Bump `wasmos-sql-types` semver-major.

Each slice ships independently useful; S1–S3 land the type
shape + validation without breaking any caller (Slice-11
default posture unchanged). S4–S6 are the actual behavioural
flip.

## Rejected alternatives

- **Do the migration as a big-bang single commit.**
  Rejected: the SQL service change, WIT add, provider
  migrations, and guest rebuilds each have distinct review
  concerns. A 6-slice rollout keeps each PR reviewable in a
  single sitting.

- **Keep the string form forever with a lint-based
  validator.** Rejected: a lint at commit time cannot catch
  the runtime argument-parsing bug class (§Context concern
  #1). The whole point of typed parameters is runtime type
  enforcement.

- **Grow `parameter-type: variant` with per-provider open-
  ended variants (registered dynamically).** Rejected: a
  variant whose arm set depends on runtime provider
  registration cannot be code-generated by wit-bindgen; the
  Rust surface would degrade to `enum ParameterType {
  Registered(String) }` — no net gain over today. If
  per-provider extension is ever needed, add
  `json-typed(schema-uri)` as a future ADR.

- **Ship `wasmos:sql-procedure@2.0.0` in parallel with
  `@1.0.0` and let providers opt in.** Rejected: doubles the
  workspace's SQL-provider surface for a transition period
  that would in practice last forever (no forcing function to
  migrate). Flip-everything in the same commit series is
  cleaner.

- **Add datetime + duration in the same landing.** Rejected:
  WASI Preview 2 vs. Preview 3 has an open decision on
  wall-clock semantics that touches this shape; adding those
  arms now would tie us to whichever decision lands. Add
  later, additively.

- **Add `json-typed(schema-uri)` in the same landing.**
  Rejected: needs ecosystem-scale schema registry design +
  security review (schema fetch is an unresolved capability
  question). Punt to a future ADR; opaque `json` is the S1
  ship-shape.

- **Rename `capability-id` to `capability-string` since it's
  really just a formatted string.** Rejected: `capability-id`
  is the ADR-0012 grammar term operators know; keeping the
  variant name matches the domain vocabulary.

## Non-goals

- **Datetime / duration variants.** Deferred pending WASI
  Preview 2 vs. Preview 3 wall-clock decision.

- **Schema-pinned JSON (`json-typed(schema-uri)`).** Requires
  ecosystem-scale registry decisions; future ADR when the
  requirement surfaces.

- **Enum-shaped parameters.** Every provider today encodes
  enum-shaped args as strings and validates on receive.
  A `variant enum-arg(name, values)` arm is future work.

- **Compound parameter types (record, list, option).** WIT
  supports these on the language side; the argument shape at
  the SQL boundary stays flat. A `record` argument would
  encode as `json` at the SQL boundary — the provider
  decodes.

- **Per-procedure argument validation beyond type-check.**
  Range checks, dependent-argument constraints, cross-argument
  invariants — the provider's own concern. The central
  type-check is the type-shape gate only.

- **Backwards-compat for third-party @1.0.0 consumers.** There
  are none as of this ADR's date. If any surface, they fork
  their own bridge.

## Open questions

- **Should the pre-invoke pass produce `TypedArgument` (an
  enum with typed variants) or continue passing `Value` +
  decoded metadata to providers?** S1 lands the enum shape;
  the provider-facing type is a S3-decision that can go
  either way. `TypedArgument` is cleaner but requires an
  extra type; passing decoded `Value` + a `ParameterType`
  slice preserves today's `Value`-centric provider code.

- **Bindgen guest surface for `parameter-type-kind`.**
  wit-bindgen produces an idiomatic Rust enum for a WIT
  `variant`; the exact identifier casing (`ParameterTypeKind`
  vs. `ParameterType` vs. per-arm rename) needs a naming
  pass. Not blocking; land whatever bindgen emits and
  re-export under a stable name in the workspace.

- **Should the S3 central check emit an audit event on
  type-check rejection?** Argues for observability
  (operators want to know when malformed args hit the
  service). Argues against (potentially high volume from
  buggy clients would swamp the log). Recommend: single
  aggregated `wasmos.sql-service.type-check.rejected.count`
  metric per procedure, no per-rejection audit event. S3
  decision.

- **How to test `bytes-or-path` polymorphism.** Wire form is
  `value.bytes` OR `value.string`. The central check accepts
  both; the provider decides which was supplied. Test-suite
  shape: parametrised test firing both wire forms per
  callsite.
