# wasmos backlog

Remaining work snapshot as of 2026-09-17. Every item is anchored
to a specific file, design doc, or CI target so the ask is
actionable. Items are ordered within each section by likely
value; sections themselves are ordered by area.

ADR §7 rule applies throughout: primitives should derive from a
real workload, not speculation. "Speculative" items are listed
below the workload-anchored ones and flagged as such — do not
land them without a driver.

## runtime-api (ducklink-driven Phase-3 additions)

The ducklink loader is the concrete driver for all five items
below. None of them has an in-tree consumer today; landing
without a driver would violate ADR §7.

**Ducklink migration status (surveyed 2026-09-17)**:
Ducklink (`~/git/ducklink/`) is actively migrating from
`wasmtime::component::bindgen!` to `wasmos-runtime-api` per
`docs/wasmos-migration-recipe.md`. Currently mid-Phase-2e
(wedges 1-6 landed, most recent `67d761a1` — logging + config
guest exports). Only one bindgen site remains: `duckdb_core_bindings`
(`duckdb:component/libduckdb` world) in `ducklink-host/src/lib.rs`.
Wedge #5 (`97e61270`) was flagged as "FINAL host-import" — every
host-import is retired; remaining wedges target guest-export
dispatch (`core_db_exports`, `core_runtime_exports`) and the
`convert_pending_registrations` marshaller chain that still
routes native `PendingRegistrationsData` through bindgen
intermediates. Recipe estimate: 5-8 wedges total → 1-3 remain.
Recipe explicitly SKIPS Phase 3-5 under the pragmatic Path-A
wedge — direct wasmtime deps stay in ducklink. The Phase-3
items below unblock only if/when ducklink pivots to Path B
(full `wasmos-runtime-api` adoption), which the recipe gates on
the wasmos-side blockers documented in its "Blockers for
ducklink specifically" section (ResourceTable real API,
sync→async cascade, `WasiHttpCtx` plumbing, native-type
resource storage).

- **`register_host_interface` trait method** — `runtime/api/src/runtime.rs:199`.
- **`precompile_to_cache` trait method** — `runtime/api/src/runtime.rs:203`.
- **HMAC-sealed `ComponentSource` variant** — `runtime/api/src/component.rs:64`.
- **`ResourceType` trait expansion** — `runtime/api/src/resource.rs:25,139`.
- **Ducklink loader config surface** — `runtime/api/src/config.rs:253`.

## v48 adapter (dylink follow-ons + strict registration)

Follow-ons from the Phase 6.21 landing (`75529c9e`).
Docs anchor: `docs/design/runtime-abstraction/phase-6-21-dylink-pair.md`.
All four items landed 2026-09-17; see the design doc's
"Follow-ons landed (2026-09-17)" section for the impl notes,
security rationale, and smoke-test coverage.

- ~~**`memory_view` on shared-store instances**~~ — LANDED
  2026-09-17. Now reports
  `RuntimeError::CapabilityUnavailable(wasmos:memory-view)`
  (was `RuntimeError::msg`) so callers can programmatically
  detect the shape-specific limitation and fall through to
  `read_memory` / `write_memory`. No architectural view type
  since no in-tree workload asks (ADR §7).
- ~~**`compile_module_and_install_into_table` on shared-store
  instances**~~ — REMOVED 2026-09-17. The parent primitive on
  `ModuleInstance` was also removed (no consumer wired it),
  which makes the shared-store variant doubly moot. The
  callback-scope variant on `CoreImportContext` stays; it's
  the shape fiji-substrate actually uses.
- ~~**Full GOT (`GOT.func.*` / `GOT.mem.*`) resolution
  pass**~~ — LANDED 2026-09-17 as `resolve_gots` +
  `GotBindings`; wired into `instantiate_dylink_pair_impl`
  before ctors fire. Two smoke tests cover func-slot install
  and mem-address copy.
- ~~**Strict-registration policy decision**~~ — LANDED
  2026-09-17. Added
  `ExecutionContext::strict_host_registration` (default
  false); v48 + edge both call `require_registrations_used`
  after wiring when the flag is on.

## edge adapter (deltas versus v48 + ducklink)

Some of these track the v48 follow-ons above; some are
ducklink-specific. Edge parity with v48 (memory/table trait
methods, Phase 6.18 imports, `WASMOS_FUEL`/`MEMORY_VIEW`/
`CONSUMER_STATE`) landed in `a54c51e1`.

- **Phase 6.21 `instantiate_dylink_pair` on edge** — not present. Deferred until the fiji-side workload proves the v48 design.
- ~~**`compile_module_and_install_into_table` on edge's `WasmtimeModuleInstance`**~~ — MOOT 2026-09-17. The `ModuleInstance` host-side variant was removed from wasmos-runtime-api (no consumer wired it); edge doesn't need to mirror what no longer exists on v48.
- **Ducklink HMAC-verify hook on the precompiled arm** — `runtime/wasmtime/edge/src/runtime.rs:403`.
- ~~**Strict-registration mirror**~~ — LANDED 2026-09-17
  alongside the v48 opt-in. Same
  `ExecutionContext::strict_host_registration` flag drives
  both adapters; the edge runtime's instantiate path calls
  `require_registrations_used` when the flag is on.

## publishing

- **Publish 6 runtime crates to crates.io** in dep order per `docs/design/runtime-abstraction/publish-to-crates-io.md`. Blocked on operator credentials.

## FC-0031 (real-runtime integrations behind trait seams)

Per `memory/project_fc0031_status.md`: all 10 phases landed at
the substrate level; every real-runtime integration behind an
FC-0031 trait seam has also landed. This section is fully
resolved as of 2026-09-17 verification; retained for
cross-reference so future drift is caught.

- ~~**`PredicateRegistry` real backend**~~ — LANDED as
  `security-model-predicate-wasmos::WasmosRegistry` (2026-09-15).
  Runtime-agnostic wasm-backed executor via
  `wasmos-runtime-api::Runtime`; content-hash + signature-policy
  pre-flight; 20 marshalling tests. Live end-to-end path via
  `security-model-predicate-fixture-verified-user` (`live-predicate`
  feature). `ReferenceRegistry` remains as the closure-backed
  fixture backend; `NoPredicates` as the degenerate variant.
- ~~**`AuthorityLookup` real backend**~~ — LANDED as
  `security-model-interposer::GenerationAuthorityLookup`
  (2026-09-16, feature `fc0032-generation`). Reads the current
  live generation from `Arc<dyn GenerationStore>`, filters by
  PrincipalSelector→PrincipalRef matching, projects rich
  `AuthoritySet` to iam boundary shape. 6 tests.
  `MemoryAuthorityLookup` remains as the direct-grant / admin-
  bootstrap in-tree backend. A persistent (config-file or
  disk-backed) admin variant would layer on the same trait — no
  in-tree workload asks for it (ADR §7 discipline).
- ~~**`ApprovalRegistry` real backend**~~ — LANDED as
  `security-model-approval-fc::FcAuthzApprovalRegistry`
  (2026-09-15). Bridges to `fc-authz-manager`'s persistent
  request store with `ApprovalIdResolver` seam and optional
  state-mapping override. The remaining `MemoryApprovalRegistry`
  call sites (`fc-model eval`, `fc-model explain`) are CLI
  eval-fixture tools that legitimately take inline
  `--approval id=state` seeds — not "stubs to migrate".
- ~~**`security-model-compiler` source-loader consumer**~~ —
  LANDED. `security-model-compiler` ships `load_source`,
  `compile_from_path`, `load_package`, `compile_package`.
  `fc-model` auto-detects source-vs-compiled paths (see
  `inspect.rs:31`), so every subcommand accepts source input
  transparently.

## FC-0032 (solver-adjacent follow-ons)

Substrate + generation-commit glue landed as of 2026-09-17
(`security-model-generation-verify`, commit `964ac018`). What's
left:

- ~~**`CompositeSolver` end-to-end wiring on the commit path**~~
  — LANDED 2026-09-17. Sync side:
  `security-model-generation-verify/tests/composite_commit.rs`
  (5 tests, `CompositeSolver::new(ReferenceSolver, mock)` through
  `propose_verify_commit`). Async-Z3 side:
  `security_model_verifier_z3_wasmos::composite_check_with_z3`
  (async fn packaging reference-first / Z3-on-Unknown, drop-in
  closure for `propose_verify_commit_with`) +
  `security-model-generation-verify/tests/composite_live_z3_commit.rs`
  (4 tests gated on `live-z3`, exercising real z3 as the
  secondary with fast-path skip on Verified/Violated primary +
  escalation on Unknown-primary through to real z3 Verified /
  Violated). No wasmos-api changes needed — the async-composite
  is a FortuneCookie-side concern built entirely on the existing
  wasmos async `Runtime` surface.
- ~~**Phase 4c pattern-language encoding**~~ — CLARIFIED +
  LANDED 2026-09-17. On investigation the backlog's framing was
  inaccurate: V4's `encode_v4` already ran the same
  witness-driven `matches(w)` loop as V1 in code — only tests
  were missing. Added 4 V4 tests exercising Prefix/Glob grants
  against DenyInvariants (prefix-reaches-invariant,
  glob-reaches-invariant, prefix-disjoint-no-shared-triple,
  invariant-all-resources-covers-witnesses). V2's encoding
  uses `(cap, action)` pairs with no resource dimension — Phase
  4c doesn't apply (documented in the module docstring's new
  "Phase 4c coverage across properties" section). Growing V2's
  z3 encoding to resource-aware pattern subsumption is a
  separate design decision gated on a workload asking.
- **Phase 4d Strings-theory V4 coverage** — LANDED 2026-09-17.
  `encode_v4_string_theory` mirrors `encode_v1_string_theory`
  with `deny-invariant(c, a, r)` in place of the envelope
  predicates. Grant patterns lower to `str.prefixof` /
  `str.in_re`; invariants with `resource: Some(exact)` get an
  equality guard, `resource: None` drops the guard (`true`).
  Decoder gains `build_string_theory_v4_counterexample` that
  parses `(get-value (r))` and pins the concrete witness onto
  `Counterexample::DenyInvariantReached`. Six unit tests
  (encoder + decoder) + two live-z3 tests (verified / violated)
  pass end-to-end against real `z3-cli.component.wasm`.
- **Phase 4d Strings-theory V2 coverage** — NOT NEEDED.
  Analysis: V2's reference solver uses grant-id containment,
  which is a complete decision procedure — it never returns
  `Unknown`, so `CompositeSolver` never escalates to z3 for V2.
  z3's current `(cap, action)`-pair encoding is unused in the
  composite pattern. String theory adds nothing to a shape
  reference is already complete on. Documented in the encoder
  module docstring.
- **V3 approval containment** — REFERENCE-SOLVER LANDED.
  FC-0032 §V3 `post_approval = pre_approval ∪ approved_delta`
  now lives at the substrate level:
  `VerificationProperty::ApprovalContainment`, `SolverInput`
  gains `pre_approval` + `approved_delta` (both
  `Option`, additive, `#[serde(default)]`), constructor
  `SolverInput::for_approval_containment`, and two
  counterexample directions on
  `Counterexample::ApprovalContainmentBroken`
  (`ExcessGrant` — smuggled in; `MissingGrant` — dropped
  without approval). Reference solver's `check_v3` is exact
  under GrantId content-addressing (never returns Unknown),
  so the composite never escalates. Six new reference-solver
  tests (verified, excess-grant violation, missing-grant
  violation, ill-formed with either input missing, empty-delta
  vacuous). Structured `explain()` output covers both
  directions with per-direction category / summary /
  recommendation.

  Z3 encoder / decoder for V3 intentionally NOT landed — V3 is
  decided exactly by the reference solver, so the composite
  never escalates, and a z3 encoding would be dead weight per
  ADR §7. The z3 encoder returns
  `EncodeError::ApprovalContainmentNotEncoded` if a caller
  asks for one; the decoder returns `None`.

## fortunecookie / fc-revocation

Substrate + FC-0024 anchor cleanup landed in `339e44b9`. Open:

- ~~**FC-0021 wire-key alignment for `Principal`**~~ — RESOLVED
  BY SPEC 2026-09-17. FC-0021 § Wire form (lines 147-177 of
  the spec) explicitly says "The wire form does NOT change" —
  `"type"` stays on the wire, only the Rust struct field renames
  to `scheme`. `fc-revocation`'s current encoding is already
  FC-0021-compliant (Rust field `scheme`, wire key `"type"`,
  documented at `lib.rs:126-140`). No migration ever needed;
  the backlog item was anticipating a spec change that FC-0021
  ended up explicitly refusing to make.
- ~~**Persistent cache backend**~~ — LANDED 2026-09-17 as
  `fortunecookie/runtime/crates/fc-revocation/src/fs_store.rs`.
  `FsRevocationStore` persists `.fcrev` envelope bytes to
  `<cache_root>/revocations/<issuer-fingerprint>/current.fcrev`
  per FC-0024 § Cache directory layout, with optional
  `history/<epoch>.fcrev` retention. Atomic writes (temp-file +
  fsync + rename), lazy `revocations/` creation, stray-entry
  detection on iteration, fingerprint-ordered `iter_envelopes`
  for deterministic warm-start. Envelope-layer only — signature
  verification stays a higher-layer concern (per the crate's
  stated boundary). 14 unit tests.
- ~~**`fc revocation` CLI subcommands**~~ — LANDED 2026-09-17
  in `fc-cli/src/revocation.rs`: `fc revocation fetch | list |
  inspect` per FC-0024 § CLI. `fetch` uses the poller's new
  `poll_once_capturing` variant to persist envelope bytes via
  `FsRevocationStore::put_envelope` (with optional
  `--keep-history`); `list` walks the directory-layout store
  and emits either a human-readable or `--json` row per issuer;
  `inspect <path>` renders a `.fcrev` file's parsed set (human
  or `--json`). Signature verification is done on `fetch` (via
  the poller) but NOT on `list`/`inspect` — those are cache-
  inspector tools, not trust decisions. 13 in-module tests +
  4 new help-snapshot baselines. The poller gained
  `poll_once_capturing` + `PolledEnvelope` (workload-driven by
  this CLI landing).

## state-of-the-abstraction session-sized pickups

All items here are listed as "additive; no concrete driver yet"
in `docs/design/runtime-abstraction/state-of-the-abstraction.md`
§ Session-sized wasmos pickups (line 1780+). Do NOT land without
a workload asking.

- **`Runtime::supported_wit_shapes()` / `RuntimeMetadata::features()`** — additive introspection.
- **Optional `WitBridge` shapes** — `ErrorContext`, `Future`, `Stream`. `FixedLengthList` landed 2026-09-02; the remaining shapes await a workload.
- **v48 `async_bridge` / `sync_bridge` typed-handler routing** (slice 4 of the typed-args arc) — mirror of `CoreImports` slice 2 for host-imports. Waits on a wasi-heavy workload that pushes the sync host-call path.
- **Async-fiber cost investigation** — Session 8 bench identified per-host-call fiber suspension as the residual 3-20× wasmos-vs-wasmtime-native gap. Needs v48-adapter-side design (route sync-only handlers through a non-fiber path). Speculative until a consumer surfaces a concrete need.

## cross-repo followups (external consumers)

Not in this tree, but blocking the v48 dylink primitive from
retiring code elsewhere:

- **fiji-jit-broker `jit_guest_loader.rs` migration** — becomes a thin `runtime.instantiate_dylink_pair(...)` caller once Slices D-E land. Retires ~1000 LOC of dylink logic that today duplicates what v48 now owns. External repo (`fijivm`).

## how to add to this backlog

New workload-anchored items land under their owning section.
Speculative / awaiting-workload items land under
"state-of-the-abstraction session-sized pickups" or a new
"speculative" subsection — never in the workload-anchored
sections. Every item MUST have a file:line anchor or design-doc
reference so the ask stays actionable; items without an anchor
belong in a design doc, not here.
