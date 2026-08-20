# ADR 0026 — Capability translation: WIT labels → wasmos grants

- **Status:** Accepted (F.1-F.7 + F.5b/c + F.6a-e all landed 2026-08; workload E2E positive on both build variants per commit 5781d5d)
- **Date:** 2026-08-08
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `docs/adr/ADR-0010-component-manager-procedures.md` §Slice F (the consumer of this ADR — CM's `instantiate` finally honours `policy-json` caps once translation lands),
  `docs/adr/ADR-0011-capability-authority-procedures.md` (the authority side; every translated cap flows through `CapabilityAuthority::check`),
  `docs/adr/ADR-0012-capability-naming-grammar.md` (the wasmos-native cap-string grammar the WIT `capability{name}` field maps into),
  `docs/adr/ADR-0014-workflow-substrate.md` §S4 (existing `bulk-grant` — the authority-side complement to per-instantiate cap requests),
  `docs/adr/ADR-0022-cm-linker-sharing.md` (LinkerBuilder — the native-lane analogue of the router this ADR introduces on the WasmCM lane; renumbered 2026-08-16 from 0021),
  `../wasm-cm/hosts/rust-cm/src/lib.rs:1341-1373` (the empty-caps rejection this ADR closes),
  `../wasm-cm/wit/adr-014/component-runtime.wit:85` (the `capability` WIT record whose interpretation this ADR pins)
- **Related memory:** —

## Context

ADR-0010 §Slice F, in the current text, reads:

> Once the wasm-cm upstream lifts the non-empty-`caps` rejection,
> honour `instantiate`'s `policy-json` capability list on the WasmCM
> lane. Native-lane parity ships in the same slice.

Two facts have held that slice open since Slice C landed:

**Fact 1 — wasm-cm rejects any non-empty `caps` list at instantiate.**
The blocker at `../wasm-cm/hosts/rust-cm/src/lib.rs:1346` returns
`unsupported("capability translation is a follow-up; MVP requires
empty caps")` for any `caps: Vec<Capability>` that is not empty. The
CM's `handle_instantiate` therefore has no useful way to forward a
requested cap list — either it forwards `vec![]` (and the caller's
requested caps get silently dropped), or it forwards a non-empty
list (and every instantiate errors).

**Fact 2 — the WIT-level `capability` record is opaque.** The record
at `../wasm-cm/wit/adr-014/component-runtime.wit:85` is:

```wit
record capability {
    name: string,          // "wasi:filesystem", "wasi:network"
    scope: option<string>,
}
```

The docstring says "Interpretation is host-side." Nothing in
wasm-cm or wasmos-runtime today tells you what `name = "wasi:filesystem"`
actually maps to on a live component instance, nor how `scope` narrows
it. Lifting Fact 1's rejection without a translation layer makes the
caps silently ignored; that is worse than the current explicit
rejection because callers cannot tell whether a requested cap took
effect.

## Decision

**Introduce a `CapabilityRouter` trait in wasm-cm that translates
WIT `capability` records into runtime-guest-consumable imports-frame
entries. Provide a `RejectAllRouter` default that preserves today's
"non-empty caps rejected" shape. wasmos-runtime supplies a
`WasmosCapabilityRouter` that maps WIT `name` to an ADR-0012
cap-string, consults `CapabilityAuthority::check` for the invoking
principal + constraints, and produces a translated cap on Permit or
aborts instantiate on Deny.**

The router seam lives on wasm-cm because that is where the
non-empty-caps rejection lives; the concrete impl lives on
wasmos-runtime because that is where `CapabilityAuthority` and the
ADR-0012 cap-string grammar live. Same dependency-inversion shape
as ADR-0022's `LinkerBuilder<S>` uses for the native lane, applied
to the WasmCM lane.

### The name mapping

`capability.name` is a wasmos-native ADR-0012 cap-string, verbatim.

Rationale:
- Every wasmos-side consumer of a capability today (chronos, cm,
  authority, host caps) speaks the ADR-0012 grammar. Introducing a
  separate WIT alias table would double the vocabulary and require
  an operator lookup step for every audit event.
- The WIT docstring's examples (`"wasi:filesystem"`, `"wasi:network"`)
  are lowercase-kebab labels compatible with the ADR-0012
  `<namespace>:<subsystem>` prefix shape; a translated wasi cap
  simply gets the `/action[@constraint]` suffix appended when it
  crosses the boundary.
- Guest components building against wasmos on the WasmCM lane
  already need to know the wasmos cap-string to request it via
  `wasmos:host/grants.request-grant`; requiring a second name at
  the CM boundary would be a needless mismatch.

`capability.scope`, when present, is an ADR-0012 constraint value
(e.g. `"target=chronos.dispatch.job-42"`). The router splits it on
`=` into `(key, value)` and includes it in the authority check's
constraint list. `None` scope means the caller is asking for the
unconstrained variant.

### The router contract

```rust
pub trait CapabilityRouter: Send + Sync {
    /// Translate one WIT capability into a runtime-guest-consumable
    /// grant. Called once per entry in the caps list handed to
    /// `instantiate`. Returns `Ok(TranslatedCap)` on Permit,
    /// `Err(RouterError::Denied)` on Deny (which aborts the whole
    /// instantiate), `Err(RouterError::Unknown)` if the name does
    /// not map to any known capability.
    fn translate(
        &self,
        cap: &Capability,
        principal: &Principal,
    ) -> Result<TranslatedCap, RouterError>;
}

pub struct TranslatedCap {
    /// The ADR-0012 cap-string the WIT name resolved to. Included so
    /// audit + downstream layers can log the wasmos-native form.
    pub resolved_name: String,
    /// The grant id from CapabilityAuthority::check's Permit outcome.
    /// Threaded into the imports frame so the runtime-guest knows
    /// which grant authorises which import.
    pub grant_id: Uuid,
    /// Opaque bytes the runtime-guest consumes. Concrete shape is
    /// wasm-cm-internal; today it is a serde-encoded grant record.
    pub frame_bytes: Vec<u8>,
}

pub enum RouterError {
    /// Authority returned Decision::Deny. Carries the deny reason
    /// (as the authority formatted it) so the instantiate error
    /// surfaces something operators can act on.
    Denied(String),
    /// Name did not resolve to any known cap. Carries the offending
    /// name so operators can tell typos from missing translations.
    Unknown(String),
    /// Translation-side plumbing failure — malformed scope, encoder
    /// error, etc.
    Internal(String),
}
```

The trait is sync (matches wasm-cm's sync `ComponentRuntime`
contract). It is `Send + Sync` so the host state that holds it can
be shared across threads.

### The instantiate flow

```
wasmos-side handle_instantiate(cid, config)
  ↓
extract requested_caps from config.policy-json  (ADR-0010 §Slice F.4)
  ↓
route through cm.lane_dispatcher.instantiate(lane, ..., caps)
  ↓
WasmCm arm: RuntimeLaneDispatcher forwards to wasm-cm
  ↓
wasm-cm host state's CapabilityRouter.translate(cap, principal)
  ├─ WasmosCapabilityRouter: parse cap.name as CapabilityId
  │  ↓ CapabilityAuthority.check(principal, cap_id, constraints)
  │  ├─ Permit(grant_id) → TranslatedCap { resolved_name, grant_id, frame_bytes }
  │  └─ Deny(reason)     → RouterError::Denied(reason)
  │
  ↓ (Vec<TranslatedCap>)
build imports frame from translated caps
  ↓
RuntimeGuest::instantiate_component_with_imports(handle, frame)
  ↓
wasm-cm returns Resource<Instance>
```

Any router deny aborts the whole instantiate — the ADR-0011
authority is the single source of truth, and a partial-grant
instantiate would leave the guest with a cap set that does not
match what the operator authorised.

### Native-lane parity

The native lane uses the ADR-0022 `LinkerBuilder<S>` seam, not the
router. Parity — "honour policy-json caps on the native lane too"
— means: `handle_instantiate` builds a per-instantiate variant of
the linker that registers only the requested + authorised caps,
instead of registering the full Layer-1 set unconditionally.

Concretely: `LinkerBuilder<S>` grows an optional `add_to_linker_scoped(
&self, linker, requested_caps)` method that consults the same
`CapabilityAuthority` and skips registration for any cap the
principal does not hold. The ADR-0022 default full-linker path
stays the default; the scoped path is opt-in via the same
policy-json entry point Slice F.4 wires.

Both lanes therefore route through `CapabilityAuthority` for the
same principal + cap-string + constraints. Operators auditing
"who asked for what" see the same shape regardless of lane.

## Rationale

**Why a trait, not a callback function.** The router holds state
(the wasmos side needs an `Arc<CapabilityAuthority>` + tenant + audit
sink). A trait is the natural shape for stateful pluggability. Same
reason `LinkerBuilder<S>` is a trait in ADR-0022.

**Why the router lives on wasm-cm, not wasmos-runtime.** The
non-empty-caps rejection lives on wasm-cm. Every consumer of
wasm-cm's `component-runtime` interface — not just wasmos — hits
the same rejection today. Putting the router seam upstream means
the fix is available to any wasm-cm embedder; putting it downstream
would force each embedder to re-implement the interception logic.

**Why the concrete impl lives on wasmos-runtime, not wasm-cm.**
`CapabilityAuthority`, ADR-0012 cap-strings, and the tenant/audit
plumbing are wasmos-native concepts. wasm-cm cannot import them
without acquiring a dep on the wasmos stack — the same cycle
argument that keeps the CM crate `wasmos-runtime`-free (ADR-0010
§Rationale, ADR-0022 §Rationale). Trait+impl split closes that
cycle: wasm-cm holds the trait, wasmos-runtime supplies the impl.

**Why name = ADR-0012 cap-string verbatim.** Alternative was a
lookup table `WITName → wasmos cap-string`. Rejected because (a)
operator-facing audit gets confused when the same cap has two
names, (b) guest developers reading the cap list already have to
know the wasmos-native form to request grants, (c) new caps land
by extending the ADR-0012 grammar; a separate lookup table would
require a second update per addition.

**Why scope is `key=value`, not free-form.** Alternative was
opaque bytes the router decodes however it likes. Rejected because
the authority side already commits to `Constraint{key, value}` per
ADR-0011; matching the WIT scope shape to the authority's
constraint shape means the router is a straight pass-through
rather than a translator. Operators reading `wasmos.grants.list`
rows + wasm-cm audit events see the same key + value strings.

**Why deny aborts instantiate rather than degrading to a subset.**
Alternative: on deny for cap X, drop X from the imports frame and
proceed. Rejected because (a) the guest may have imports the
dropped cap satisfies, so instantiate then fails with an
unresolved-import error one layer down — worse operator experience
than a clean deny at the boundary, (b) a policy of "silently
partial grants" invites confusion about what a running guest can
actually do, (c) atomic-succeed-or-fail matches how single-grant
`wasmos.capabilities.grant` behaves.

### Pros and cons summary

**Pros.**
- Closes the ADR-0010 §Slice F blocker at the right layer.
- Reuses ADR-0011 authority + ADR-0012 grammar; no new naming.
- Dependency-inversion keeps wasm-cm wasmos-agnostic.
- Same audit shape as every other cap-authorisation event.

**Cons.**
- Adds a trait to wasm-cm that its non-wasmos embedders must
  handle (default `RejectAllRouter` mitigates — same behavior they
  see today).
- Cross-repo coordination — updates to the trait signature require
  bumping both crates in lock-step.
- Constraint value semantics are still string-typed at the WIT
  boundary; typed constraint payloads (ADR-0011 §Non-goals) are a
  separate follow-up.

## Consequences

**wasm-cm.**
- New `crates/wasmcm-runtime-api/src/router.rs` (or equivalent
  location — the wasm-cm repo's crate topology dictates the exact
  spot) defining `CapabilityRouter`, `TranslatedCap`, `RouterError`,
  `Capability` (re-exported from the WIT bindings so hosts don't
  need to import both crates).
- `RejectAllRouter` default — returns `RouterError::Unknown` for
  every cap. Preserves the current empty-caps-only behavior for
  every embedder that hasn't wired a real router.
- `hosts/rust-cm/src/lib.rs::instantiate` at line 1341 rewritten
  to consult the router on non-empty caps. Empty caps stay on the
  existing `RuntimeGuest::instantiate_component(handle)` fast path.

**wasmos-runtime.**
- New `WasmosCapabilityRouter` in `src/capability_translation.rs`
  (or similar) holding `Arc<CapabilityAuthority>`.
- `HostState::with_capability_router(router)` builder wires it.
- Bootstrap wires the router alongside the existing authority
  attach.

**wasmos-component-manager.**
- `handle_instantiate` extended to parse a `caps: [...]` field
  from the config policy-json. Absent field = empty list =
  today's shape. Present list = per-lane caps.
- Native lane uses a new `LinkerBuilder::add_to_linker_scoped` path
  that filters registration by authority-checked cap.
- WasmCM lane forwards the cap list into
  `LaneDispatcher::instantiate` via a new signature parameter.

**Substrate ripples.**
- ADR-0022 `LinkerBuilder<S>` grows the optional scoped variant.
- ADR-0010 §Slice F gets marked landed on both lanes.

**Testing.**
- wasm-cm side: unit test that `RejectAllRouter` returns Unknown;
  unit test that a hand-rolled `AlwaysAllowRouter` produces a
  translated frame; integration test that instantiate with a
  non-empty caps list actually calls the router.
- wasmos-runtime side: unit tests for the name-parse + scope-parse
  path; integration test that authority-denied caps abort
  instantiate with the deny reason.
- CM side: E2E through `wasmos.components.start` +
  `wasmos.components.instantiate` with granted vs ungranted caps
  on both lanes.

## Rollout

- **F.1 — Router trait in wasm-cm.** New trait +
  `RejectAllRouter` default. Hooked into the host state via a
  builder method. No behavior change — the default router
  preserves the empty-caps-only rejection shape (just with the
  new error variant).
- **F.2 — instantiate consults the router.** Lift the empty-caps
  rejection. Route through the router. Non-router-configured
  embedders still see the original error shape via the default
  router's Unknown variant.
- **F.3 — wasmos-runtime WasmosCapabilityRouter.** Concrete impl
  that parses WIT names as ADR-0012 cap-strings, consults
  CapabilityAuthority, produces TranslatedCap on Permit.
  Bootstrap wires it.
- **F.4 — CM `handle_instantiate` honours policy-json caps.**
  Parse `caps` from config; forward to lane dispatch. Native
  lane gets a scoped LinkerBuilder path. E2E tests.
  - **F.4a (landed)** — `RequestedCap` type + `LaneDispatcher::
    instantiate` grows a `caps: &[RequestedCap]` arg + policy-json
    parser.
  - **F.4b (landed, gate-only)** — `RuntimeLaneDispatcher`'s WasmCm
    arm consults the router. Deny/Unknown aborts. Permit falls
    through to the standard no-imports `RuntimeGuest::instantiate_component`
    path: the runtime-guest's `_v2` import ABI expects component-
    provider `(name_ptr, name_len, provider_handle)` rows, not the
    host-grant `(resolved_name, frame_bytes)` records the router
    produces. The authority gate — the operator-visible contract of
    F.4 — still runs on every Permit; guest-visible grant records
    are a wasm-cm follow-up (new runtime-guest export that consumes
    the grant frame).
  - **F.4c (landed)** — bootstrap wires `WasmosCapabilityRouter`
    onto both the happy-path and recovery-mode CM so policy-json
    caps hit `CapabilityAuthority::check` end-to-end.
- **F.5 (landed)** — native-arm cap gate mirrors the F.4b
  WasmCm-arm contract: any cap in `caps[]` that the router denies
  aborts the whole instantiate. Empty caps preserves the pre-F.4
  native-lane path (full Layer-1 surface registered as before).
- **F.5b (landed)** — `LinkerBuilder::add_to_linker_scoped` +
  `instantiate_component_scoped` helpers land in the CM crate;
  `RuntimeLinkerBuilder` overrides the scoped path to register the
  Layer-1 sibling `caps::*` fns per-cap-string against a filter
  table (`wasmos:host/kv`, `wasmos:continuity/*`,
  `wasip2:host/primitives`, `wasmos:runtime/timers`,
  `wasmos:host/invocation-context`, `wasmos:host/audit-scope`,
  `wasmos:host/network`). The always-on tier (`RuntimeHost` world:
  `host:wasmtime/*`, `host:bootstrap`, `host:caps`, `host:grants`,
  and the bundled Layer-1 `wasmos:host/timers|http|http-streaming|websocket`)
  registers unconditionally — decomposing that bindgen world into
  per-interface bindings is the **F.5c** follow-up.
- **F.5c (landed)** — the four previously-bundled Layer-1 caps
  (`wasmos:host/timers`, `wasmos:host/http`,
  `wasmos:host/http-streaming`, `wasmos:host/websocket`) are now
  individually per-cap gate-able alongside the F.5b siblings.
  Approach did NOT require splitting the runtime-host bindgen
  world: each Layer-1 interface already had a standalone
  `caps::*` wrapper (used for hand-composition by tests), so
  `add_to_linker_scoped` now calls a new
  `add_bootstrap_infra_to_linker` helper (bootstrap-only
  interfaces from the runtime-host world) instead of the
  monolithic `RuntimeHost::add_to_linker`, then adds the four
  Layer-1 caps per filter table entry. The runtime-host world
  itself is unchanged — the unscoped `add_all_to_linker` path
  still uses `RuntimeHost::add_to_linker` unmodified.
- **F.7 (landed)** — per-invocation principal on the router.
  `LaneDispatcher::instantiate` grows a `principal: &str` param
  (wire form `kind:id` matching
  `InvocationContext::principal`); `handle_instantiate` +
  `handle_start` thread `ctx.principal` through; the runtime-side
  dispatcher calls `WasmosCapabilityRouter::set_principal` before
  every `translate_caps` so `CapabilityAuthority::check` runs
  against the actual caller instead of the router's default
  boot-service principal. Empty / unparseable principal falls
  back to the router's ambient identity, matching ADR-0018
  §Fallback shape. Router storage on the dispatcher changed from
  the trait-object `SharedCapabilityRouter` to the concrete
  `Arc<WasmosCapabilityRouter>` so `set_principal` is callable
  without a downcast; a new `WasmosCapabilityRouter::arc(...)`
  constructor exposes the concrete shape.
- **F.6a (landed, cross-repo)** — runtime-guest gains
  `wasmcm_instantiate_with_grants_v1(component_handle, grants_ptr,
  grants_len, out_err_ptr)` export whose frame layout matches
  `wasmcm_cm_host::encode_translated_caps_frame` verbatim.
  Grant records land on a per-instance `Vec<GrantRecord>` in the
  runtime-guest's `RuntimeState.instance_grants` (parallel to the
  existing `instances` vec so pre-F.6a register call sites don't
  synthesize empty entries). Host-side
  `RuntimeGuest::instantiate_component_with_grants(handle, frame)`
  mirrors the existing `instantiate_component_with_imports` shape.
  `RuntimeLaneDispatcher`'s WasmCm arm switches from plain
  `instantiate_component` on Permit to the new `_with_grants`
  path so resolved records reach the guest instead of being
  discarded. ABI version stays at 1 (additive export, no encoding
  change on existing primitives).
- **F.6b (landed)** — operator-visible grants on `instances(...)`
  rows. `InstanceRecord` grows a `grants: Vec<String>` field
  populated from the caller's `caps` list at instantiate time
  (echoed rather than re-derived because on a successful
  instantiate the resolved list equals the requested list — the
  authority gate already ran on every entry). Surfaced via the
  `grants` field on the `instances(...)` JSON row shape so a
  dashboard SQL query can answer "what caps did instance X get?"
  without a second authority lookup. Empty array for pre-F.4 and
  no-caps instantiates (the field is always emitted for shape
  stability).
- **F.6c (landed, native lane)** — new
  `wasmos:host/grants-introspect@0.1.0` WIT interface. Ultimate
  workloads call `list-grants() -> list<grant>` (each grant carries
  `name` + opaque `body: list<u8>`) or `has-grant(name)` from inside
  the sandbox to enumerate their own router-resolved grants.
  Wired via:
  - New `HostState.instance_grants: Vec<GuestGrant>` field +
    `with_instance_grants` builder + `instance_grants_ref` accessor.
  - New `src/grants_introspect.rs` module owns the bindgen block
    (`inline: ...`) + the `Host` trait impl on `HostState` + a
    `caps::grants_introspect`-style `add_to_linker` fn.
  - Registered always-on in `add_bootstrap_infra_to_linker` — the
    interface returns an empty list for pre-F.6c instances so
    unconditional registration has no observable downside and
    lets defensive workloads always find the import resolved.
  - New CM trait method `LinkerBuilder::build_store_state_with_grants(
    grants: Vec<(String, Vec<u8>)>) -> S` with a default fallback
    to `build_store_state` (so pre-F.6c embedders keep working).
    New CM helper `instantiate_component_scoped_with_grants` that
    calls the new build method + otherwise mirrors
    `instantiate_component_scoped`.
  - `RuntimeLinkerBuilder` overrides `build_store_state_with_grants`
    to attach the grants to `HostState` via `with_instance_grants`.
  - `RuntimeLaneDispatcher`'s Native arm on Permit builds
    `(name, body)` pairs from the router's `TranslatedCap` output
    and calls the new helper — the guest sees the router's opaque
    body via `grants-introspect.list-grants()`.

  Comparison shape (guest sees the resolved cap-string OR the
  router-emitted JSON body, per the router's contract):
  ```wit
  interface grants-introspect {
    record grant { name: string, body: list<u8> }
    list-grants: func() -> list<grant>;
    has-grant: func(name: string) -> bool;
  }
  ```
- **F.6d (landed, cross-repo — host-side readback)** —
  runtime-guest export `wasmcm_read_grants_v1(instance_handle,
  out_len_ptr, out_err_ptr) -> ptr` emits the per-instance grants
  table F.6a stored, using the same v1 frame layout the input
  side consumes. Host-side wrapper
  `RuntimeGuest::read_grants(handle) -> Vec<(String, Vec<u8>)>`
  decodes the frame + reports stale/malformed handles as
  `HOST_ERR_INVALID_HANDLE`. Enables host-side verification of the
  F.6a wire round-trip + lets an outer runtime mirror the
  runtime-guest view into its own InstanceRecord grants list
  without re-deriving from the caller's original `caps` list.
  Bit-exact round-trip verified via the
  `f6d_host_side_reads_back_grants_stored_at_instantiate` fixture
  test.
- **F.6e (landed as WIT scaffold, cross-repo)** — the
  workload-visible surface for grants introspection from inside a
  WasmCm sandbox. Interface shape (`wasmcm:host/grants-introspect@0.1.0`)
  is fixed and lives in the wasm-cm sibling at
  `wit/wasmos-host/grants-introspect.wit`; identical shape to
  `wasmos:host/grants-introspect@0.1.0` (F.6c native lane) so a
  workload composed against either package sees the same surface.
  Runtime wire-up is NOT yet landed; the WIT file records the
  target shape and the two blockers on the two viable paths:
  1. Runtime-guest built-in — the runtime-guest currently has no
     facility for "runtime resolves this import against
     runtime-internal Rust code" (every hosted-workload import
     goes through host-callback dispatch). Adding an internal-
     resolution path is a wasm-cm architecture change.
  2. Host-provider via `instantiate_with_imports_v2` — blocked on
     `mint_host_callback_handle` refusing non-scalar params +
     returns (`string` args, `list<record>` results). Both
     `list-grants() -> list<grant>` and `has-grant(name: string)`
     hit this; closing it is the "handle-/aggregate-typed
     canon-lower signatures" milestone tracked in wasm-cm's
     runtime-guest docstring §Remaining gaps.
  A scalar-only poll/copy shape (`count-grants` + `grant-name-len` +
  `grant-name(idx, out_ptr, out_len)` + ...) was considered and
  rejected in the WIT docstring — sidesteps canon-lower blockers
  but ergonomics regress hard (three-grant enumeration takes 10+
  round-trips), not worth the migration cost when the natural
  shape will work once dispatch unblocks.
  Landing the WIT scaffold now locks the shape so a workload
  library can code against it, and the wiring becomes a small
  slice the day either blocker clears.

  **2026-08-11 update — reassessment after the marshal fix:** the
  marshal fix (wasm-cm `7000309`, wasmos ADR-0026 F.6 marshal-fix
  arc) advanced the aggregate side of canon-lower via the
  synthetic-type-store sidecar on `Component`. Follow-up
  investigation on `val_shape_of` (wasm-cm
  `crates/wasmcm-runtime/src/lib.rs:10213`) confirmed the
  memory-mode path (`ValShape::MemoryMode` → `mint_host_callback_handle_memfull`)
  handles `string` params + `list<record>` returns end-to-end
  through the retptr protocol — **when the caller supplies a
  `HostCallbackMemory` context**. So Path 2 (host-provider via
  `instantiate_with_imports_v2`) is now viable; the "refuses non-
  scalar" note was referring to the scalar-only fast path
  (`scalar_kind_of`), not the whole pipeline.

  **F.6e step 1 landed (2026-08-11, wasm-cm `e3ca192`):** new
  `RuntimeGuest::register_host_provider(interface_name, num_funcs)`
  + `attach_host_provider_memory(handle, mem, realloc, encoding)`
  methods on the cm-host wrapper. Foundation for the wasmos-side
  `WasmosGrantsIntrospectProvider`.

  **Architectural decision for step 3 (host-callback dispatcher)
  — Option 2 picked:** fork `HostedLinker` from `hosts/rust` into
  a `CmHostedLinker` (or similar) in `hosts/rust-cm`. `hosts/rust`
  keeps its portable-CM validation role with the trap-stub
  `wasmcm_host_call`; `hosts/rust-cm` gets a real dispatcher
  wired to a shared callback registry on `HostState`. Larger
  code change (~4-6h) but preserves architectural separation
  and lets the two crates stay independently useful.

  **F.6e step 2 landed (2026-08-12, wasm-cm `64943ec`):**
  `CmHostedLinker` in `hosts/rust-cm/src/cm_hosted_linker.rs`
  wraps `HostedLinker` via `Deref`, enables
  `allow_shadowing(true)`, and registers real
  `wasmcm_host_call` (v1) + `wasmcm_host_call_v2` bindings that
  consult a shared `CallbackRegistry`. Dispatcher reads args-frame
  bytes out of guest memory, invokes the registered closure,
  allocates a result buffer via `wasmcm_alloc`, writes result
  bytes back, publishes `(ptr, len)` to caller's out slots.
  `RuntimeGuest` field flipped to `Arc<Mutex<CmHostedLinker>>`
  (existing 110+ `hl.store` / `hl.linker` call sites work
  unchanged via the Deref shim). New
  `RuntimeGuest::register_provider_callback(handle, func_idx,
  closure)` method + `#[doc(hidden)]` `__callbacks()` accessor.
  4 new unit tests + 1 new integration test.

  **F.6e step 3 landed (2026-08-12, wasmos-runtime — no separate
  commit hash yet):** new `src/grants_introspect_provider.rs` with
  a `register(runtime_guest, grants) -> WasmosGrantsIntrospectHandle`
  factory. Registers via `RuntimeGuest::register_host_provider`
  (interface `wasmcm:host/grants-introspect@0.1.0`, 2 funcs), then
  two closures via `register_provider_callback`:
  - `list-grants` (func_idx 0) — captures the instance's
    `Vec<GuestGrant>` in an `Arc`, encodes `list<record{name,body}>`
    as a runtime-guest-codec results-frame (TAG_LIST(13) +
    TAG_RECORD(14) fields; body uses the TAG_LIST_U8_VIEW(25)
    fast-path).
  - `has-grant` (func_idx 1) — decodes the incoming `VString(name)`
    args-frame, returns TAG_BOOL result.

  Codec tags mirror `wasmcm-runtime-guest::codec` as literal
  constants — the runtime-guest crate is wasm32-targeted, so
  pulling it in as a native dep would be awkward. The tag set is
  small enough (7 constants) to duplicate rather than depend on.

  6 unit tests cover frame layouts + string-arg decoding. 1
  integration smoke (`tests/adr_0026_f6e_provider_smoke.rs`,
  fixture-gated) proves the registration surface lands both
  callbacks in the shared registry + invoking them produces
  well-formed result-frames the runtime-guest codec's inverse
  can decode.

  **F.6e step 4 landed (2026-08-12, wasm-cm `718e85e` +
  wasmos `a727e88`):** new runtime-guest export
  `wasmcm_instantiate_with_grants_and_imports_v1` combines the
  grants frame + imports frame into a single instantiate call
  (three-phase JSPI-safe pattern from v2), cm-host adds
  `RuntimeGuest::instantiate_component_with_grants_and_imports` +
  `build_imports_frame` wrappers. The wasmos F.4b arm registers a
  per-instance `WasmosGrantsIntrospectProvider` and threads its
  handle through an imports frame naming
  `wasmcm:host/grants-introspect@0.1.0`. Step 4a (task #81 —
  exposing workload memory/realloc handles for a memfull provider
  `attach_host_provider_memory` call) turned out to be OPTIONAL:
  investigation confirmed `attach_host_provider_memory` is
  additive per its docstring, and the runtime-guest derives the
  memory context from the workload's canon-lift opts by default —
  step 4 lands without step 4a.

  **F.6e step 4a landed (2026-08-12, wasm-cm `51e588e`):**
  even though the step-4 wiring works without it, the "no way
  to source real workload handles" gap was still real — any
  future path that wanted to call `attach_host_provider_memory`
  with real (non-stub) handles had no accessor to reach into
  the workload's core-instance memory / `cabi_realloc`. Two
  new runtime-guest C-ABI exports close it:
  `wasmcm_instance_get_memory_handle(instance, name, err) -> u64`
  and `wasmcm_instance_get_export_func_handle(instance, name, err) -> u64`
  walk the resolved `RuntimeInstance`'s core-instance list
  via new `wasmcm-runtime` methods
  `RuntimeInstance::find_core_export_memory` /
  `find_core_export_func` (both flavours: engine-backed cores
  round-trip through `HostEngine::instance_export_*`, inline
  bag-of-exports cores read the map directly). Cm-host wrappers
  `RuntimeGuest::get_instance_memory_handle` /
  `get_instance_export_func_handle` mirror the wire. Unit
  coverage in `hosts/rust-cm/tests/host_provider_registration.rs`
  builds a hand-rolled minimal component exporting `memory` +
  `cabi_realloc`, instantiates it, and asserts both accessors
  return non-zero `u64`s; negative case asserts an unknown
  export name surfaces the err-tag rather than silently
  returning zero. This is prerequisite plumbing only; no
  wasmos-side consumer wires it yet.

  **F.6e step 5 landed (2026-08-12, wasm-cm `1022be3` +
  wasmos `342ef0c`):** two small cm-host surfaces
  (`component_top_level_import_names` — walks a component's
  declared imports via wasmparser; `CallbackRegistry::keys()` —
  test-only snapshot for identifying freshly-minted provider
  handles) unblock (a) a step-4 follow-up fix and (b) the
  end-to-end test.
  - Step-4 follow-up: the initial step-4 F.4b arm wiring named
    grants-introspect in every imports frame unconditionally,
    tripping the wasmcm runtime's silent-typo guard for any
    component that doesn't declare the interface. Fix: F.4b arm
    inspects the component's declared imports first and only
    threads the provider when the workload asks for it —
    components that don't declare it fall back to the F.6a
    grants-only path.
  - Prototype end-to-end test (`tests/adr_0026_f6e_step5_e2e.rs`,
    `#[ignore]`-gated on runtime-guest fixture): instantiates a
    minimal WAT component that declares grants-introspect as an
    import through the full F.4b arm, observes that exactly
    two callbacks (list-grants=0, has-grant=1) land under a
    single fresh provider handle, and drives has-grant /
    list-grants closures with synthetic arg frames to verify the
    returned result frames match the router-permitted cap set.

  What the step-5 test DOES NOT do: instantiate a workload that
  actually canon-lifts the imports and calls them from inside
  the sandbox. Doing so needs either a `wit-component`-built
  guest or hand-rolled canon-lift/lower WAT covering
  `list<grant>` + record types — an order-of-magnitude larger
  scaffolding effort than the "prototype end-to-end" scope
  warrants. Follow-up landed as XFAIL below.

  **F.6e workload E2E (POSITIVE on BOTH build variants, 2026-08-12,
  wasm-cm `877f39e` + `<pending>` + wasmos `e81ba21` + `<pending>`):**
  wit-bindgen'd wasm-guest that imports the interface (crate at
  `tests/e2e-grants-introspect-wasm/guest/`) + native driver at
  `tests/adr_0026_f6e_workload_e2e.rs` proving the whole
  runtime-guest → cm-host dispatcher → provider closure wire.
  Investigation surfaced TWO gaps in the wasmos rust host stack;
  both are now closed:

  - **Gap 1 (FIXED, wasm-cm `877f39e`)**: the runtime-guest's
    canon-lower memfull trampoline routes host-provider dispatch
    through `wasmos::host::embedder_callbacks::host_call
    (provider, func, args)` (WIT-wire binding), NOT the raw-extern
    `wasmcm_host_call_v2` (which is only used with
    `--features trampoline-inline`). `hosts/rust`'s
    `install_wit_embedder_callbacks` handler was an always-error
    stub. F.6e step 2's `CmHostedLinker` initially only shadowed
    the raw-extern wire, so the WIT-wire path went straight to
    the stub. Fix: `CmHostedLinker::install_shadowing_dispatcher`
    now ALSO shadows the WIT-wire and routes through the same
    `CallbackRegistry`. With that in place, the workload's
    `has-grant(cap)` call reaches the wasmos-side provider closure
    end-to-end and the closure returns the correct bool frame.

  - **Gap 2 (FIXED, wasm-cm `<pending>`)**: with Gap 1 fixed, the
    WIT-wire dispatch chain reached the callback closure and the
    closure returned the correct bool frame, but a deeper trap
    still fired ~10 wasm frames inside the runtime-guest's
    post-dispatch chain. Root cause: `CmHostedLinker::dispatch_wit`
    allocated the WIT `list<u8>` result buffer through the
    runtime-guest's dispatch-scratch `wasmcm_alloc` (a static bump
    allocator disjoint from the Rust global heap). wit-bindgen on
    the runtime-guest side takes ownership of the returned buffer
    via `Vec::from_raw_parts` and eventually drops it — calling
    `alloc::dealloc(ptr, layout)` against dlmalloc, which trips a
    heap-invariant trap. Fix: `dispatch_wit` (and its `write_wit_err`
    sibling) now allocate through `cabi_realloc` (matching how
    `hosts/rust::install_wit_embedder_callbacks` already did on the
    error stub path). Both allocators had always been available as
    runtime-guest exports; the shadowing binding just needed to
    pick the one wit-bindgen expects.

  With both fixes landed, the workload E2E POSITIVELY passes on
  both runtime-guest build variants with the expected summary
  string:
  ```
  has-kv=true,has-audit=false,list=wasmos:host/kv/get|wasmos:host/timers/now
  ```
  That's the full end-to-end proof: the workload actually called
  `has-grant` and `list-grants` from inside the sandbox, the
  sandbox reached the router-permitted grants, and the returned
  answers matched the router's cap set exactly.

  The workload E2E test's dual-mode branching stays in place as a
  regression guard: the `Err` arm now panics with a diagnostic
  pointing at `dispatch_wit`'s allocator choice, so any re-open of
  Gap 2 surfaces loud with the file+function to inspect.

  **Step 4 design question (resolved via the step-5 fix):**
  F.4b keeps BOTH F.6a runtime-guest grants storage AND F.6e
  host-provider serving. The conditional wiring makes this
  cheap: workloads that don't import grants-introspect skip the
  provider entirely and stay on the F.6a-only path (preserves
  F.6d readback for those instances too); workloads that DO
  import the interface pay the small extra cost of a provider
  registration but still get F.6a storage as a side effect. No
  choice needs to be made between them.

Slice F.1 + F.2 are wasm-cm-only and can land in one commit each.
F.3 through F.4c are wasmos-runtime and depend on F.2 being present in
the wasm-cm crate wasmos-runtime paths at (`Cargo.toml`:
`wasmcm-cm-host-rust = { path = "../wasm-cm/hosts/rust-cm" }`).

## Rejected alternatives

- **Ship an `AllowAllRouter` in wasm-cm as the default.** Rejected:
  silently permitting everything would break the security posture
  every embedder relies on today. `RejectAllRouter` is the safe
  default — non-wasmos embedders keep seeing the "unsupported"
  error until they wire a real router.
- **Put the router impl in wasm-cm.** Rejected on the cycle
  argument — wasm-cm would have to depend on wasmos-runtime for
  the authority.
- **Skip the router; add cap-checking directly in wasmos-runtime
  before calling wasm-cm.** Rejected: wasm-cm's non-empty-caps
  rejection would still fire. And the wasmos-runtime side has no
  way to satisfy the WIT `Capability` → runtime-guest imports
  translation without reaching into wasm-cm internals.
- **Do the translation in the runtime-guest.wasm itself.**
  Rejected: the runtime-guest is a wasm workload; giving it access
  to the authority requires exposing a host cap to a workload
  that today has no host caps by design. The router lives outside
  the sandbox on purpose.

## Open questions

- **Should the trait be `async fn translate`?** The authority
  `check` is sync today; making the router async would force the
  invoke stack async, which fights the sync `ProcedureProvider::
  invoke` contract wasmos-runtime relies on. Recommendation: keep
  sync. Revisit if a future router needs to make an async
  authority call (unlikely — the authority is in-process).
- **How does the router see the invoking principal?** Options:
  (a) trait method takes `principal: &Principal` — explicit,
  matches the shape above; (b) router impl holds a thread-local
  or InvocationScope pointer set by the caller. Recommendation:
  (a) — explicit is safer and matches ADR-0018 §Fallback shape.
- **What happens when the same cap appears twice in the list?**
  Recommendation: deduplicate at the wasm-cm side before calling
  the router; two entries with the same `(name, scope)` collapse
  to one call. Different scopes are legitimately different caps.
- **Do we need per-request scope narrowing?** E.g. can a caller
  ask for `wasmos:host/kv/read@key-prefix=user/` if the grant is
  `wasmos:host/kv/read@key-prefix=*`? Recommendation: no in F.4 —
  the requested cap-string must match a grant exactly. Scope
  narrowing lands as a follow-up sub-slice if a real consumer
  needs it.
