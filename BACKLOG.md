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

The ducklink loader is the concrete driver for all four items
below. None of them has an in-tree consumer today; landing
without a driver would violate ADR §7.

- **`register_host_interface` trait method** — `runtime/api/src/runtime.rs:199`.
- **`precompile_to_cache` trait method** — `runtime/api/src/runtime.rs:203`.
- **HMAC-sealed `ComponentSource` variant** — `runtime/api/src/component.rs:64`.
- **`ResourceType` trait expansion** — `runtime/api/src/resource.rs:25,139`.
- **Ducklink loader config surface** — `runtime/api/src/config.rs:253`.

## v48 adapter (dylink follow-ons + strict registration)

Follow-ons from the Phase 6.21 landing (`75529c9e`) — everything
here is workload-driven by fiji-jit-broker's actual migration.
Docs anchor: `docs/design/runtime-abstraction/phase-6-21-dylink-pair.md`.

- **`memory_view` on shared-store instances** — `runtime/wasmtime/v48/src/dylink_pair.rs:174-183`. Currently `CapabilityUnavailable`. The borrow-scoped `MemoryView` can't carry the async mutex guard through the sync trait signature; consumers use async `read_memory` / `write_memory` instead. Needs either a mutex-owning view type or a shared-store-specific sync path.
- **`compile_module_and_install_into_table` on shared-store instances** — `runtime/wasmtime/v48/src/dylink_pair.rs:200-212`. `CapabilityUnavailable`; nesting JIT-install under a shared store needs a separate audit against `docs/design/runtime-abstraction/security-posture.md`.
- **Full GOT (`GOT.func.*` / `GOT.mem.*`) resolution pass** — noted in the phase design doc's "Landed impl notes" section. Current impl auto-wires the 5 standard PIC imports + peer-export re-exposure but doesn't do GOT-mediated late binding. Real wasi-sdk PIC output typically has `GOT.func.<name>` imports for cross-lib function pointers; without the pass, those trap on first use.
- **Strict-registration policy decision** — `runtime/wasmtime/v48/src/host_imports.rs:412` `TODO(phase-3, workload=strict-registration)`. Whether to reject unknown host-import declarations or permit-and-trap-stub them.

## edge adapter (deltas versus v48 + ducklink)

Some of these track the v48 follow-ons above; some are
ducklink-specific. Edge parity with v48 (memory/table trait
methods, Phase 6.18 imports, `WASMOS_FUEL`/`MEMORY_VIEW`/
`CONSUMER_STATE`) landed in `a54c51e1`.

- **Phase 6.21 `instantiate_dylink_pair` on edge** — not present. Deferred until the fiji-side workload proves the v48 design.
- **`compile_module_and_install_into_table` on edge's `WasmtimeModuleInstance`** — v48 has it (`runtime/wasmtime/v48/src/instance.rs:724`); edge doesn't.
- **Ducklink HMAC-verify hook on the precompiled arm** — `runtime/wasmtime/edge/src/runtime.rs:403`.
- **Strict-registration mirror** — `runtime/wasmtime/edge/src/host_imports.rs:399`, same shape as the v48 TODO above.

## publishing

- **Publish 6 runtime crates to crates.io** in dep order per `docs/design/runtime-abstraction/publish-to-crates-io.md`. Blocked on operator credentials.

## FC-0031 (real-runtime integrations behind trait seams)

Per `memory/project_fc0031_status.md`: all 10 phases landed at
the substrate level. What's pending is wiring the substrate to
production backends behind the seams:

- **`PredicateRegistry` real backend** — currently only the wasm-executor path is production-shaped.
- **`AuthorityLookup` real backend** — `security-model-interposer::GenerationAuthorityLookup` (feature `fc0032-generation`) is one such backend; a non-generation-store backend for the direct-grant admin path is still open.
- **`ApprovalRegistry` real backend** — FC-0029 §22-§23 request-management is wired; the approval registry itself still routes through in-memory stubs at some call sites.
- **`security-model-compiler` source-loader consumer** — the compiler crate exists; consumers driving policy compilation from real source repos are pending.

## FC-0032 (solver-adjacent follow-ons)

Substrate + generation-commit glue landed as of 2026-09-17
(`security-model-generation-verify`, commit `964ac018`). What's
left:

- **`CompositeSolver` end-to-end wiring on the commit path** — `security-model-generation-verify::propose_verify_commit_with` accepts any check-closure, so wiring `CompositeSolver::new(ReferenceSolver, Z3Solver)` through it is a caller-side glue task. A demo binary or integration test in a consumer crate would be the natural next slice.
- **Phase 4c pattern-language encoding** — Prefix/Glob coverage beyond V1 in `security-model-verifier-z3-wasmos`. V1 landed; V2/V4 currently downgrade to `EncodingMode::Propositional` on non-exact patterns.
- **Phase 4d Strings-theory V2/V4 coverage** — `EncodingMode::StringTheory` decides V1 via `str.prefixof` / `str.in_re`; V2 (delegation-containment) and V4 (deny-invariants) still fall through.
- **`AuthorityDelegation` verification** (V3) — declared in `VerificationProperty` but not implemented by any solver yet.

## fortunecookie / fc-revocation

Substrate + FC-0024 anchor cleanup landed in `339e44b9`. Open:

- **FC-0021 wire-key alignment for `Principal`** — `fortunecookie/runtime/crates/fc-revocation/src/lib.rs:126-131` still uses on-disk key `"type"` for compatibility with FC-0013 draft 0.1. When FC-0021 codifies the rename, migrate to `"scheme"` on the wire (needs a version bump on the envelope + a decoder-side dual-parse for one release).
- **Persistent cache backend** — `fortunecookie/runtime/crates/fc-revocation/src/lib.rs` ships only `RevocationCache` (in-memory). FC-0024 § Cache directory layout describes the `<cache_root>/revocations/<issuer-fingerprint>/current.fcrev` layout; a filesystem-backed cache implementation is still open.
- **`fc revocation` CLI subcommands** — FC-0024 § CLI enumerates `fc revocation fetch | list | inspect`; no in-tree consumer builds these yet.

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
