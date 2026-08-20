# ADR 0010 — Component manager procedure surface (`wasmos.components.*`)

- **Status:** Accepted (Slices A-E + Task-20 landed; Slice F merges into ADR-0026 rollout)
- **Date:** 2026-08-01
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `docs/adr/ADR-0001-capability-resolved-assembly.md` (the Layer-1/2/3 model
  the component manager sits inside),
  `docs/adr/ADR-0004-portable-adapter-owns-capability-semantics.md` (the
  ADR-0004 sandwich the component manager consumes when picking a lane
  for a loaded component),
  `docs/adr/ADR-0006-wasmos-init-bootstrap.md` (Phases 6-11 that already
  supply the wiring hooks — `GraphSet`, `wasmos-control-plane-ref`,
  `RuntimeProvider`),
  `wit/deps/wasmos-sql-procedure/procedure.wit`
  (`wasmos:sql-procedure/provider@1.0.0` — the ABI this ADR fills in
  for the component-manager slot),
  `src/procedures.rs` (native Rust `ProcedureProvider` trait; the
  Slice-11 stub whose "external provider" TODO this ADR closes for
  the first of the three named consumers),
  `src/sql.rs` §`register_procedure_provider` (the registration hook),
  `crates/wasmos-cm-provider/`, `crates/wasmos-cm-selector/`
  (the wasm-cm lane the component manager reuses; ADR-0006 Phase 8),
  `crates/wasmos-runtime-provider/` (Phase-11 `RuntimeProvider`; the
  component manager reads the `Engine` / `RuntimeGuest` it hands out)
- **Related repos:**
  `tegmentum/wasm-cm` (`hosts/rust-cm` — `RuntimeGuest::parse_component`
  / `instantiate_component` / `call_export`, the WasmCM-lane entry
  points the component manager drives)
- **Related memory:** `wasmos-portability-pillar` (Pillars 1 + 2 — the
  same guest bytes load unchanged on either lane; capability
  semantics stay in wasm)

## Context

Slice 11 of the SQL-system-interface arc landed the infrastructure
for administrative CALLs: the `wasmos:sql-procedure/provider@1.0.0`
WIT interface, its Rust mirror in `src/procedures.rs`, the
`SqlService::register_procedure_provider` hook, central-capability
enforcement (present-but-permissive), and audit-correlation IDs on
`InvocationContext`. It shipped with exactly one working procedure —
the intrinsic `wasmos.system.refresh()` — as a proof that the whole
pipeline dispatches end-to-end.

The Slice-11 module docstring at `src/procedures.rs:17` names three
service crates that were left as TODOs, to arrive as their subsystems
land:

> External providers land as real service crates arrive
> (**component manager, capability authority, scheduler**); each
> implements this trait and registers via
> `SqlService::register_procedure_provider`.

Adjacent ADR-0006 phases already stand up almost everything an
external component manager needs. Phase 6 populates the resolved
`GraphSet` with subsystem nodes. Phase 8 (`wasmos-cm-provider`,
`wasmos-cm-selector`) picks the component-model lane — native
pass-through via `wasmtime::component::Component`, or synthesized via
the WasmCM `RuntimeGuest` — and exposes both on `HostState`. Phase 11
(`wasmos-runtime-provider`) owns engine construction and hands the
runnable `Engine` (plus, on the WasmCM lane, the `RuntimeGuest`
handle) to the boot pipeline. What is missing is the **CALL-level
control surface**: today there is no in-tree way to `CALL
wasmos.components.load(...)`, `.instantiate(...)`, or `.start(...)`
against those already-built lanes. Every load-and-run path in the
tree is host-Rust code inside `src/lib.rs`; operators, scripts, and
future control-plane clients have no SQL-shaped door.

The WIT header at `wasmos-sql-procedure/procedure.wit:3` cites
`CALL wasmos.components.start(...)` as the poster child for the
whole §17 pattern. Filling it in is the natural first external
provider to write, because everything the manager depends on (native
`Engine`, WasmCM `RuntimeGuest`, boot-log/audit sinks, `GraphSet`
subsystem node) is already there — no upstream blockers, no new
Layer-1 primitives, no wasm-cm follow-ups on the critical path.

This ADR fixes the procedure surface for that first external
provider. It does **not** attempt to author the SQL-system-interface
`§17` spec that the surrounding WIT + Rust modules cite; it fills the
component-manager row of that (still-external) §17 table with the
concrete catalog implementers can build against.

## Decision

**Publish seven procedures under the `wasmos.components` schema,
exposed through a new `crates/wasmos-component-manager` crate that
implements the `ProcedureProvider` trait and is registered against
`SqlService` at the same wiring point projection providers already
use. The provider drives both the native pass-through and the
WasmCM lanes that Phases 8 and 11 already stood up.**

Every procedure lives under schema `wasmos.components`. Every
procedure's `required_capability` is a `wasmos.components.*` string
chosen so a future capability authority (the second named consumer)
can bind grants against them without renaming. All parameter types
use the Slice-11 opaque-string convention (`parameter_type` as a
tag such as `"component-id"`, `"policy-json"`); the typed-shape
migration is a whole-of-catalog change tracked separately.

### The procedure catalog

| Procedure | Parameters (`parameter-type`) | `return-shape` | `execution-class` | `required-capability` |
|---|---|---|---|---|
| `wasmos.components.list()` | — | `table` (rows: `id, name, sha256, size, loaded_at, principal`) | `idempotent` | `wasmos.components.read` |
| `wasmos.components.load(name, source, provenance)` | `string`, `bytes-or-path`, `policy-json` | `scalar` (`component-id`) | `idempotent` | `wasmos.components.load` |
| `wasmos.components.unload(component_id)` | `component-id` | `void` | `atomic` | `wasmos.components.unload` |
| `wasmos.components.instantiate(component_id, config)` | `component-id`, `policy-json` | `scalar` (`instance-id`) | `idempotent` | `wasmos.components.instantiate` |
| `wasmos.components.instances(component_id?)` | `component-id?` | `table` (rows: `instance_id, component_id, started_at, principal`) | `idempotent` | `wasmos.components.read` |
| `wasmos.components.stop(instance_id)` | `instance-id` | `void` | `atomic` | `wasmos.components.stop` |
| `wasmos.components.start(name, source, config)` | `string`, `bytes-or-path`, `policy-json` | `workflow-id` | **`workflow`** | `wasmos.components.start` |

Notes on the surface:

- **Handle types are opaque UUIDv7 strings.** `component-id` and
  `instance-id` flow through `procedure-result::rows(vec![Value::String(id)])`
  and back through parameters with matching tags. This keeps the SQL
  layer from having to know anything about wasm-cm resource shapes.
- **`load` accepts either inline bytes or a path.** The
  `bytes-or-path` tag denotes a `policy-json`-shaped envelope
  `{ "bytes": "<base64>" } | { "path": "<abs-path>" } | { "cas": "<digest>" }`.
  The `cas` variant is a hook for a future content-addressed store
  and is `NotFound` in the initial landing.
- **`load` and `instantiate` are `idempotent`, not `atomic`.** Both
  are keyed on `InvocationContext.operation_id`: a repeated
  `operation-id` returns the previously assigned handle rather than
  creating a new one. This lets a control-plane client retry a
  network blip without leaking half-loaded components. `unload` and
  `stop` are `atomic` because they are single-row state mutations
  with no external side effect worth checkpointing.
- **`start` is the sole `workflow`-class member.** Semantically it is
  `load` → `instantiate` → (optional) capability wiring, and the SQL
  layer must be able to surface intermediate progress to a poller of
  `wasmos.workflows.workflows`. Until the workflow substrate lands,
  `start` executes synchronously and returns a synthetic
  already-terminal `workflow-id`; the class stays `workflow` so the
  guest-visible contract does not change when the substrate arrives.
- **`list` and `instances` share `wasmos.components.read`.** One
  read capability covers all inspection paths, matching how
  projection providers already expose read-side state.

### Where the code lives

A new workspace member `crates/wasmos-component-manager/` (not
`src/`, which is the wasmtime-linked runtime crate; see ADR-0006
Phase-11 for the same subsystem-crate discipline that
`wasmos-runtime-provider` follows). Public surface:

```rust
pub struct ComponentManager { /* registry + loader */ }

impl ComponentManager {
    pub fn new(cfg: ComponentManagerConfig) -> Result<Self, Error>;
    pub fn attach_runtime(&self, runtime: RuntimeGuestHandle);  // WasmCM lane
    pub fn install(self: Arc<Self>, svc: &mut SqlService);      // registers as ProcedureProvider
}

impl ProcedureProvider for ComponentManager { /* the seven procedures above */ }
```

`install` is a single call at the same boot phase where projection
providers are wired — after `SqlService::new()` succeeds and before
the first CALL can arrive. The manager reads the `Engine` and,
where present, the `RuntimeGuest` from `HostState`; it does **not**
build its own engine and it does **not** register anything on the
wasmtime `Linker` (that stays owned by `caps::wasmcm_host` /
`caps::wasmcm_component_runtime`, per `src/lib.rs:1428,1439`).

### Lane selection

`load` picks a lane per component, honouring — in order — an
explicit override in the `policy-json` (`{"engine": "native" | "wasmcm"}`),
then the `BootResult.cm_selection` already surfaced by
`wasmos-cm-selector`, and finally `native` as the default when both
are silent and the component parses under `wasmtime::component`.
Once selected, the lane is recorded on the `ComponentEntry` and
`instantiate` uses the same lane deterministically. This matches
ADR-0006's Phase-8 posture: the selector runs once at load time,
not per-instantiation.

## Rationale

**Why this shape at all.** The three tasks a control-plane client
actually needs to perform on wasm components — list what is loaded,
push a new one, run it — decompose exactly into the seven
procedures above. Anything smaller (only `list` + `start`) hides the
load / instantiate boundary and forecloses on the workflow
decomposition of `start`; anything larger (per-import wiring, per-
export dispatch) is guest-code territory, not administrative CALLs.
Seven is the smallest surface that lets an operator drive the same
lifecycle the Rust host code already drives.

**Why the `wasmos.components` schema.** Three constraints converged
on this namespace:

1. The Slice-11 WIT and Rust module docs both name
   `wasmos.components.start(...)` as the poster-child example.
   Publishing under any other schema would leave the seed doc
   pointing at a non-existent surface.
2. `wasmos.system.*` is already claimed by the intrinsic
   catalog-refresh procedure and by convention for SqlService-owned
   operations. A provider that owns component lifecycle should not
   share a schema with SqlService intrinsics.
3. The parallel entries the other two named consumers will publish
   — `wasmos.capabilities.*` (capability authority) and
   `wasmos.scheduler.*` (scheduler) — are one-word-plural sibling
   namespaces. `wasmos.components` matches that pattern and keeps
   the `wasmos.<subsystem>.*` grammar uniform, which the future
   `wasmos.capabilities.grant` cap grant story assumes.

**Why these execution classes.** Each class is chosen for the
retry / audit / result-timing behaviour the SQL layer applies to
that class, per the WIT enum's own semantics
(`wasmos-sql-procedure/procedure.wit:58-73`):

- `atomic` for `unload` and `stop`: single-row state mutations with
  no external side effect. A SQL transaction rollback safely rolls
  the operation back, and there is no correctness benefit to
  workflow-shaping a single-row delete.
- `idempotent` for `load`, `instantiate`, `list`, `instances`:
  reads (`list`, `instances`) are trivially idempotent; loads and
  instantiations are keyed on `operation-id` so the provider can
  return the previously-assigned handle when a client retries. This
  matches how `wasmos-cm-provider` already treats parse-and-cache
  as memoisable.
- `workflow` for `start`: semantically multi-step
  (`load` → `instantiate` → possibly capability wiring), needs an
  observable id even when synchronous today, and is the only
  procedure whose completion time may exceed a reasonable
  synchronous-CALL budget once real capability wiring lands. Class
  stays `workflow` even for the synchronous initial landing so the
  guest-visible contract does not migrate later.
- `best-effort` is intentionally unused. No component-manager
  operation partially completes in a way that makes per-step
  reporting useful; a `load` either succeeds and produces a handle
  or fails cleanly, and `start` decomposes into steps the workflow
  substrate will track individually.

**Why `required_capability` strings shipped now, gated later.**
Slice 11's central capability check is deliberately permissive
until the capability authority lands. Publishing the
`wasmos.components.*` cap strings today with a permissive checker
is strictly better than shipping without them: (a) the capability
authority ADR can bind grants against a stable set of names
without renegotiation, (b) audit records already carry the intended
capability so the tamper-evident log (see the daemon audit commit
`f9b0621`) is complete on day one, and (c) the flip to enforcement
is a single call-site change in `SqlService::execute_call` rather
than a rename of every consumer's cap string.

**Why a new crate, not `src/`.** `src/` is the wasmtime-linked
runtime crate (`src/lib.rs` = 5,205 LoC and growing). ADR-0006
Phase-11 already picked `wasmos-runtime-provider` as a sibling
workspace member for exactly the same reason. Component-manager
state and its per-lane loader belong under the same discipline;
folding them into `src/` would keep growing the surface that has
to be reasoned about atomically.

**Why not lift `Value` / `ProcedureProvider` into a shared crate
today.** The new crate needs `crate::procedures::ProcedureProvider`
+ `crate::projections::Value` from the root crate, which would
create a workspace-member → root-crate arrow that the tree does
not yet have. When the root crate later imports the component
manager for boot wiring, that arrow closes a cycle. The fix — lift
those types into a small `wasmos-sql-types` sibling — is
mechanical (~156 lines + the `Value` enum) but crosses two crates;
this ADR flags it as a prerequisite refactor and does not perform
it.

## Consequences

Positive:

- **CALL-based control surface for wasm components.** Operators,
  scripts, and future control-plane clients gain a SQL door onto the
  same load-and-run pipeline the host code already drives.
  `wasmos.components.start(...)` — the exact example the Slice-11
  WIT cites — is a real, dispatchable CALL.
- **Both wasm-cm lanes exercised uniformly.** The native pass-
  through lane and the WasmCM lane converge on one `component-id`
  handle type; downstream tooling does not need lane-specific code
  to inspect or drive components.
- **Idempotent retries out of the gate.** `operation-id`-keyed
  memoisation on `load` and `instantiate` lets thin control-plane
  clients retry without accumulating half-loaded state — a property
  that would be much harder to add after the fact.
- **Audit records complete on day one.** Every mutating CALL flows
  through the central capability check + tamper-evident log with
  the intended `wasmos.components.*` cap already recorded, even
  though the check is still permissive.
- **First of the three named consumers.** Establishes the pattern
  the sibling ADRs for capability-authority and scheduler will
  follow: subsystem crate, `wasmos.<subsystem>.*` schema, opaque-
  string parameters, `required_capability` strings shipped ahead of
  the authority.

Negative / open:

- **`start` is workflow-shaped without a workflow substrate.** The
  initial landing returns a synthetic terminal `workflow-id`;
  polling `wasmos.workflows.workflows` for that id returns
  `NotFound`. This is a documented stub, not a bug, and is
  resolved by whichever ADR introduces the workflow service. The
  guest-visible `execution-class::workflow` classification does
  not need to change when the substrate lands.
- **Central capability check remains permissive.** Until the
  capability authority ADR flips enforcement on, any principal can
  invoke any `wasmos.components.*` procedure. The cap strings are
  published so the authority can bind against them without a
  compat break, but there is no live enforcement yet. Document in
  the crate's Rustdoc.
- **`parameter_type` is stringly-typed.** `policy-json` envelopes
  (`source`, `config`, `filter`) are parsed inside `invoke`. The
  typed-shape migration is a whole-of-`ProcedureProvider` change
  (Slice-12+ per the Slice-11 module docs); this ADR does not
  attempt it and does not preclude it.
- **Crate-cycle prerequisite.** Extracting `procedures` +
  `projections::Value` into `wasmos-sql-types` must land before
  the runtime crate imports the component manager for boot wiring,
  or the workspace won't compile. This is called out as a
  Rollout-Phase-0 prerequisite; it is small and mechanical.
- **State is process-local.** The registry (`components`,
  `instances`, `bindings`) lives in an `IndexMap` under one
  `RwLock`. Adequate for single-process wasmos; a real deployment
  wants durability. Follow-up: promote the registry into a
  `wasmos.components.state` schema on the existing SqlService
  connection so `refresh` re-materialises it on restart.
- **Capability translation is MVP-blocked on wasm-cm.** The
  WasmCM lane's `instantiate_component` currently rejects non-
  empty `caps` (wasm-cm `hosts/rust-cm/src/lib.rs:1346-1350`).
  Until that upstream MVP-follow-up lands, `instantiate`'s
  `policy-json` capability list is accepted but ignored on the
  WasmCM lane and honoured on the native lane. Same delta on
  either lane once upstream unblocks.

## Rollout

Sequenced so each landing is independently useful and each slice
is testable against the existing infrastructure.

1. **Prerequisite — lift shared SQL types.** Extract
   `procedures::{ProcedureProvider, ProcedureDefinition, …}` and
   `projections::Value` into a new `crates/wasmos-sql-types`
   workspace member. Mechanical refactor; the root crate re-exports
   from the new crate so no downstream imports change.
2. **Slice A — crate skeleton + `ProcedureProvider` stub.**
   `crates/wasmos-component-manager/` lands with `ComponentManager`
   holding an empty registry. All seven procedures are declared;
   `list`, `instances`, `unload`, `stop` operate against the
   in-memory registry; `load`, `instantiate`, `start` record intent
   and return fabricated handles without touching wasmtime.
   Integration test drives `CALL wasmos.components.load(...)`
   through `SqlService::execute` end-to-end.
3. **Slice B — native pass-through `load` + `unload`.** `load`
   calls `wasmtime::component::Component::from_binary` (already
   used at `src/lib.rs:4137`) and stores the compiled component
   on `ComponentEntry`. `unload` drops it.
4. **Slice C — native `instantiate` + `stop`.** Reuse the existing
   `HostComponentLinker` at `src/lib.rs:287` to build an
   `Instance` in a fresh sub-store; wire the Layer-1 capability
   set the host already builds. `stop` drops the store handle.
5. **Slice D — WasmCM lane.** Route `load` /`instantiate` through
   `RuntimeGuest::parse_component` / `instantiate_component`
   (wasm-cm `hosts/rust-cm/src/lib.rs:1331,1362`) when the
   selector or override picks that lane. Lane selection is
   deterministic per component after `load`.
6. **Slice E — real `start` on the workflow substrate.** **Landed.**
   `start` returns `cm:<uuidv7>` per ADR-0014 §S3
   (workflow-substrate consumer). Underlying pipeline routes
   through the real `loader::load` (compile via
   `wasmtime::component::Component::from_binary` + sha256/size +
   `LaneHint` from provenance) and `cm.lane_dispatcher.instantiate`
   (native lane produces a live sub-store; WasmCm lane produces a
   `WasmCmInstance`). Substrate's step history walks the five
   transitions `pending → running → loaded → instantiated →
   completed` with per-step payloads carrying the component_id,
   sha256, size, lane, and instance_id. On any failure, the
   workflow transitions to Failed with an error payload but the
   CALL still returns the workflow-id — workflow-class contract:
   SQL returns the id immediately; caller polls for outcome.
   Sync execution today (matches ADR-0014 §S3 sync-invoke shape);
   a future slice that lifts a tokio worker (returning immediately
   with Running while the work continues off-thread) can plug in
   without changing the substrate-visible surface. The
   `wasmos.components` projection ships alongside Slice C.
7. **Slice F — capability wiring on `instantiate`.** Once the
   wasm-cm upstream lifts the non-empty-`caps` rejection, honour
   `instantiate`'s `policy-json` capability list on the WasmCM
   lane. Native-lane parity ships in the same slice.

Slices A + B + C are the minimum viable landing that provides a
usable native-lane CALL surface. Slices D-F are per-capability
pushes, each independently useful. The `required_capability`
strings are stable across all slices.

### Task-20 — idle-instance reap infrastructure

Between Slices C and D, `InstanceRecord` grew a `last_used_ns`
atomic (`Arc<AtomicU64>`, `Ordering::Relaxed`) plus an
`InstanceRecord::touch()` method, and `Registry` grew a
`sweep_expired_instances(now_ns, ttl_secs) -> Vec<Uuid>` method
that reaps every instance whose `now_ns - last_used_ns` exceeds
the TTL. Instances live until an explicit `stop` (unchanged) OR
until the sweep reaps them; the sweep drops the last
`Arc<Mutex<Store<CmStoreState>>>` and the wasmtime store goes
with it — same drop chain `Registry::remove_instance` uses.

The `wasmos.components` provider owns a background `tokio::task`
that ticks every 60s (hardcoded interval — expose as a config
knob only if operators ask), reads `SystemTime::now()`, and calls
`ComponentManager::sweep_expired_instances(now_ns, ttl_secs)`.
The task holds a `Weak<ComponentManager>` so it does not extend
the manager's lifetime, and selects on a shutdown `Notify` fired
by the manager's `Drop` impl (and by the public
`ComponentManager::stop_idle_sweeper` for tests). Each reaped
instance produces one `wasmos.components.instance.expired`
(action `instance-reap`, `Outcome::Success`) audit event with
`subject = "wasmos.component-manager.idle-sweep"` and `resource =
"instance:<id>"`; audit emit happens AFTER the registry mutex is
released so a panicking fail-closed sink cannot poison the
registry mid-sweep.

Configured via `Config::idle_instance_ttl_secs: Option<u64>`.
Off by default (`None`) — turning on the sweep is a behavior
change (an instance a caller held for future re-use will vanish
under them), so operators must opt in. Bootstrap picks up the
knob through the existing `SystemConfiguration` flow without
touching the daemon; a follow-up may thread a
`WASMOS_COMPONENT_IDLE_TTL_SECS` env var through
`bootstrap::init` for env-driven configuration.

Slice-D dependency: `touch()` must fire at every export-
invocation site once the invoke procedure lands. Today the only
touch site is the operator-visible `instances(...)` read
(`handle_instances` in `procedures.rs`) — a thin idle signal
("operator is watching → not idle") but nonzero. A
`TODO(Slice-D)` on `InstanceRecord::touch` flags the future
call-site expansion.

## Rejected alternatives

- **Publish the manager as a wasm component that itself exports
  `wasmos:sql-procedure/provider`.** Rejected as the primary path
  for the initial landing: the component would need direct access
  to `wasmtime::Engine` and the WasmCM `RuntimeGuest` handle from
  inside a guest, which is exactly the reach-back that
  `procedure-provider` does not model
  (`wasmos-sql-procedure/procedure.wit:140-146` names the
  `component-admin` downstream world for exactly this hole, but
  the world's host imports are still empty). Kept as a follow-up
  once the downstream-world imports are authored — the native
  Rust `ProcedureProvider` implementation this ADR ships is a
  strict subset of what a wasm-composed variant would need.
- **Fold the component manager into `src/lib.rs` alongside the
  existing loader helpers.** Rejected on the same grounds
  ADR-0006 Phase-11 rejected folding `wasmos-runtime-provider`
  into `src/`: the runtime crate is already the largest surface
  in the tree and every additional subsystem widens the atom of
  code that has to be reasoned about together.
- **Split component manager into two providers (`load`/`unload`
  vs `instantiate`/`stop`/`start`).** Rejected: the registries
  are linked (an instance references a component), the audit
  correlation makes more sense with one owner, and the
  operator-visible "what components does this host know about"
  question is one question, not two.
- **Skip the `list` / `instances` procedures; publish only
  mutations and let projection providers serve reads.** Rejected
  for the initial landing: the projection surface for
  `wasmos.components` is a Slice-E follow-up (see Rollout), and
  shipping mutations without any read path forces every operator
  to keep a shadow view of what they loaded. Publishing the two
  procedures now costs nothing (both are trivial reads of the
  same registry the mutations write) and lets projections
  supersede them later without a compat break.
- **Return typed records from `list` / `instances` instead of
  opaque `table` rows.** Rejected under the Slice-11 constraint
  that `parameter_type` and row shapes are stringly-typed. Typed
  rows are the same whole-catalog migration as typed parameters
  and belong in the Slice-12+ change, not here.
- **Attach `load` policy directly to the `load` procedure
  (allowlisted paths, provenance requirements, size caps).**
  Rejected as out of scope: policy about *who* can load *what*
  is capability-authority territory. The `required_capability`
  string is the seam; the authority ADR fills in what a grant of
  `wasmos.components.load` may constrain.

## Non-goals

- **Authoring the SQL-system-interface `§17` spec.** The WIT and
  Rust modules cite `§17` but that spec is not in-repo (the
  extraction report on the workflow that produced this ADR
  documents the search). This ADR fills the component-manager
  row of what `§17` would enumerate; capturing the surrounding
  framework belongs in whichever doc becomes the canonical
  spec home.
- **A `wasmos.workflows.*` catalog.** `start` returns a
  `workflow-id`; the polling surface (`wasmos.workflows.workflows`)
  is authored by whichever ADR introduces the workflow
  substrate. This ADR contracts against that substrate but does
  not build it.
- **Persistent component / instance state across host restart.**
  The registry is in-memory. Durability is a Slice-E follow-up
  that promotes the registry into a `wasmos.components.state`
  schema on the SqlService's SQLite connection; the CALL surface
  above does not change.
- **Per-import / per-export CALL surfaces.** Wiring individual
  imports on a loaded component, or dispatching individual
  exports, is guest-code territory (or the workflow substrate's
  territory once it lands). The seven procedures above cover
  lifecycle, not runtime data-plane.
- **Cross-host component migration.** `girder`-shaped
  cross-host movement of instances is `wasmos-girder-continuity`
  territory and gets its own ADR when the continuity primitives
  stabilise. The `component-id` / `instance-id` handles this ADR
  ships are single-host by construction.
