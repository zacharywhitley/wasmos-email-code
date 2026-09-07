# ADR 0030 — `sys:compose/emit` — native Rust implementer

- **Status:** Proposed (2026-09-05)
- **Date:** 2026-09-05
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `wit/deps/sys-compose/emit.wit` — the WIT this ADR implements (`compose`, `get-artifact`, `check-cache`),
  `wit/deps/sys-compose/plan.wit` — the plan-v1 record whose canonical CBOR codec this ADR owns; the `import-binding.rename` doc names "the composer's wac-graph wiring loop" that this ADR consumes,
  `wit/deps/sys-compose/types.wit` — the `error-code` and `linkage-mode` variants this ADR mirrors 1:1 into Rust,
  `docs/adr/ADR-0017-wasmos-delivery.md` — the sibling delivery layer whose `wasmos-artifact-cache` this ADR reuses for the blob store rather than inventing a second CAS,
  `crates/wasmos-artifact-cache/src/lib.rs` — the ADR-0017 crate whose fetch surface `get-artifact` delegates to,
  `crates/wasmos-compose/src/plan.rs` — the plan-v1 codec introduced by this ADR,
  `crates/wasmos-compose/src/emit_key.rs` — the emit-key derivation introduced by this ADR
- **Related memory:** —

## Context

`wit/deps/sys-compose/emit.wit` has declared `compose(plan-v1) -> composition-result` since the sys-compose interface tree landed, but no Rust implementer exists in the workspace. Every current caller either:

- Uses the WIT declaration as a design anchor but composes elsewhere (the `wac` CLI at build time — `tests/e2e_smoke.rs`, external fixture builds), or
- Stops short of composition and hands off to a future in-tree component.

`plan.wit`'s doc-comments on `import-binding.rename` and `explicit-exports` are explicit about the intended composer being wac-graph — the Rust library that the `wac` CLI is built on. What's missing is the Rust glue that

1. Deserializes the plan-v1 CBOR into typed structs,
2. Feeds them through wac-graph,
3. Emits + caches the resulting artifact under a stable emit-key.

Two design pressures shape this ADR:

**No second CAS.** ADR-0017 already ships a content-addressed artifact cache. The emit interface's `get-artifact` / `check-cache` methods must delegate to `wasmos-artifact-cache`, not invent a parallel content-addressed store — the failure modes there would slowly diverge and the trust-verification wiring in ADR-0017 would have to be duplicated.

**No `wac` CLI shell-out.** The whole point of shipping a Rust implementer is to keep composition in-process. Depending on `wac-graph` as a library achieves that; shelling out to the `wac` CLI would defeat it and would reintroduce the exact build-time toolchain assumption the WIT was designed to remove.

## Decision

Ship `crates/wasmos-compose` as a new native Rust crate implementing the emit interface.

**Composition of this ADR's slice:**

1. Plan-v1 Rust structs + canonical CBOR codec + `validate` + `compute_digest`. Canonical rules follow `wasmos-audit::canonical` — definite-length items, sorted map keys, absent-not-null for optional fields.
2. `derive_emit_key(&plan) -> Digest` — SHA-256 over a schema-tagged CBOR envelope containing the plan's canonical digest and a sorted `(component-id, component-digest)` list. Schema-tag `1` on the wire, bumped whenever the envelope shape changes.
3. Error taxonomy exhaustively mirroring `types::error-code`.

Composer, blob delegation, and guest binding are separate follow-up slices sequenced immediately after this ADR is accepted.

**Composer library**: wac-graph (crates.io `wac-graph = "0.7"`) consumed as a library — never the `wac` CLI. wac-graph's `CompositionGraph` maps naturally onto plan-v1's shape:

- Each `ComponentSpec` is a package registered with `register_package(id, bytes)`.
- Each `ImportBinding` becomes an instantiation-argument or a top-world re-export edge.
- `ImportBinding.rename` maps onto wac-graph's per-edge interface override.
- `ExplicitExport` maps onto a top-world re-export edge for the named plug.
- `LinkageMode::Static` uses the sealed-artifact path; `LinkageMode::Runtime` returns `EmitCompositionFailed` with a clear "runtime linkage requires compose:dynlink" message until the bridge is wired (deliberate MVP scope).

**Blob store**: `get-artifact` and `check-cache` delegate to `wasmos-artifact-cache`. A `store(bytes) -> Digest` addition on that crate's `WritableSource` is expected to land alongside the composer slice — this ADR notes the dependency but does not extend `wasmos-artifact-cache` here.

**Emit-key derivation** (this ADR's foundation slice):

```
emit_key = SHA-256( CBOR({
    "components":  [ {"digest": <bytes>, "id": <text>}, ... ] sorted by id,
    "plan-digest": <bytes: SHA-256 over canonical CBOR of the plan>,
    "schema":      1,
}))
```

- **Deterministic** — the same plan bytes produce the same key on any host.
- **Independent of composer output digest** — two composer versions producing different output bytes for the same plan share the same emit-key. That is the correct cache semantics: cache-by-input, not by-output.
- **Schema-tag bumped** whenever the envelope shape changes. Existing entries under an old tag are simply cache misses under the new one — the callers re-emit, and the two tags never collide.

## Rationale

**Why a new crate rather than extending an existing one.** `wasmos-manifest-codec` is scoped to the ADR-0017 delivery-layer manifest (JSON codec over `wasmos:manifest@0.1.0`) — different WIT, different concerns. Hijacking it would drag delivery-layer types into every compose caller. `wasmos-cm-provider` is `#![no_std]` and Phase-8-scoped ("no runtime work" per its own docs). A new crate named after the domain (`wasmos-compose`) matches sibling crate naming (`wasmos-artifact-cache`, `wasmos-manifest-codec`) and keeps this ADR's blast radius local.

**Why cache-by-input for emit-key.** The alternative is cache-by-output — hash the composed bytes. Two problems: (1) the composed digest changes when the composer's internal encoding tweaks (wac-graph is not yet fully deterministic-encoding-normalized), so any composer bump would gratuitously invalidate the whole cache; (2) `check-cache` becomes useless — the caller only knows the plan, not the eventual output digest, so they can't ask "have I emitted this plan before?" without emitting it again. Cache-by-input avoids both.

**Why canonical CBOR — not just any CBOR.** The plan's canonical bytes are the single source of digest identity across sessions, hosts, and languages. Any implementer that re-serializes with a different map-key order or emits `null` for absent optionals produces a different digest, which cascades into a different emit-key, which invalidates every downstream cache. `wasmos-audit::canonical` already documents the rules; this ADR re-uses that exact contract rather than defining a competing one.

**Why not include composer-version in the emit-key.** See emit-key §Rationale above. A future ADR may introduce a **build-key** (which does include composer version) as an orthogonal cache dimension for callers that want output-byte-identity guarantees; this ADR does not preempt that.

## Consequences

Direct consequences of accepting this ADR:

- `wasmos-compose` becomes the canonical Rust surface for compose semantics. Any downstream caller (`cognitionc pack`, wasmos-daemon, future admission-time compose hooks) consumes this crate rather than reaching for wac-graph directly.
- The plan-v1 CBOR contract has a normative Rust reference implementation. Cross-language plan handlers can validate their encoding against this crate's `to_cbor`/`from_cbor` round-trip.
- `wasmos-artifact-cache` gains a `WritableSource` obligation in the follow-up composer slice (`store(bytes) -> Digest`). Scoped explicitly to that slice, not this one.
- The workspace picks up new dev-dep on `wasm-encoder` for the composer slice's inline round-trip test. Native rebuild-cost impact is negligible.

Deliberate non-consequences:

- No change to any existing WIT — this ADR implements an interface that has been declared since sys-compose landed.
- No hook into `wasmos-runtime::bootstrap::init_with` yet — the guest binding lands in a follow-up slice and the runtime satisfier for `sys:compose/emit` follows the ADR-0027 pattern.
- `sys:compose/trust` — signature verification integration — is deferred to a dedicated ADR, since a genuine trust story wants tenant-level policy plumbing that this ADR does not touch.

## Rollout

- **S0 (this ADR)** — accept the design, land `wasmos-compose` foundation: plan-v1 codec, emit-key derivation, error taxonomy, unit tests. **Done as part of this ADR's landing commit.**
- **S1** — composer slice: wac-graph integration + `store()` on `wasmos-artifact-cache::WritableSource` + inline `wasm-encoder` round-trip test. Follow-up commit within a few days of this ADR.
- **S2** — guest binding + runtime satisfier + bootstrap wiring. Registers `sys:compose/emit` on the default `RuntimeLinkerBuilder` per ADR-0027.
- **S3** — `LinkageMode::Runtime` via `compose:dynlink`. Separate ADR because the dynlink bridge is its own capability surface.
- **S4** — trust integration (signature verification during compose). Separate ADR.

### Status ledger

Point-in-time snapshot of what is actually shipped vs. still deferred, so a reader coming to this ADR knows which slices are load-bearing today.

- **S0 — DONE.** `wasmos-compose` crate ships plan-v1 codec (`plan::PlanV1::{to_cbor, from_cbor, validate, compute_digest}`), emit-key derivation (`derive_emit_key`), error taxonomy (`error::{Error, ErrorCode}`), full unit-test coverage.
- **S1 — DONE.** `wasmos-compose::compose(plan, blobs)` wraps `wac-graph` as a library and lays a `LinkageMode::Static` composition. Blob provider seam is a small trait (`BlobProvider`) implemented on `HashMap<Vec<u8>, Vec<u8>>` + closures. Round-trip tests parse `wat::parse_str("(component)")` fixtures so the crate doesn't depend on external fixture binaries.
- **S2 — DONE, in a shape that differs from the original wording.** Rather than a `RuntimeLinkerBuilder` registration, the S2 leg landed as a set of ergonomic caller-side helpers plus a matching adapter-level boot hook:
  - **Runtime satisfier.** `wasmos-compose-host` crate — `HostSysComposeEmit` wraps `wasmos_compose::compose` behind a `wasmos_runtime_api::SyncHostCall`; `HostSysComposePlan` wraps the plan-v1 codec identically for `sys:compose/plan@1.0.0`. Both use the `#[host_iface(sync)]` dispatch macro, both take `plan-v1` records via a `PlanV1Wire` mirror carrying `#[derive(WitRecord)]` / `#[derive(WitEnum)]` derives (an initial `Vec<u8>` CBOR-shim shape was migrated onto the real record shape at commit `a5241a23`).
  - **Guest binding.** `wasmos-compose-guest` rlib — downstream `wasm32-wasip2` cdylibs `use wasmos_compose_guest::{compose, empty_plan, ...}` and skip owning their own `wit_bindgen::generate!` call. `examples/guest-demo-compose-via-wrapper/` is the round-trip fixture; runner tests in `wasmos-compose-host/tests/runner_via_v48.rs` drive both the negative-path (`EmitMissingBlob`) and positive-path (real 32-byte composed digest) end-to-end through the LTS wasmtime v48 adapter.
  - **Bootstrap wiring.** Rather than registering on a global `RuntimeLinkerBuilder`, `wasmos-compose-host` ships three progressive helpers:
    - `install_full_sys_compose_surface(imports, blobs, cache)` — blind install of both handlers.
    - `install_sys_compose_with_defaults(imports, blobs)` — as above, with `InMemoryArtifactCache::default()`.
    - `install_sys_compose_matching(imports, component, blobs, cache)` — reads `CompiledComponent::imported_instance_names()` and installs only the handlers the component actually imports. The adapter-level boot-hook the S2 vision named, reshaped as an opt-in caller-side helper so consumers who don't need compose pay nothing.
  - **Cross-repo close.** cognitionc's `pack` composes via `wasmos_compose::compose` (Task #135, commit `2cb031a`); `submit-plan --xet-store` deposits the composed `.wasm` bytes into a Xet CAS at `<store>/objects/sha256/<aa>/<bb>/<hex>` (commit `d617a84`).
- **S3 — DEFERRED.** `LinkageMode::Runtime` still bails with `EmitCompositionFailed` at `wasmos_compose::compose`. The `compose:dynlink` bridge lives in `crates/compose-dynlink-adapter/` as its own capability surface; wiring `LinkageMode::Runtime` through it is a separate slice.
- **S4 — DEFERRED.** `sys:compose/trust` integration remains a follow-up ADR. `wasmos-trust-verifier` ships a v0.2 signed-time-window path that a future S4 slice can graft onto the emit-key derivation without re-plumbing the compose flow.

### Platform-side fixes uncovered by the S2 landing

Two runtime-abstraction issues that only surfaced once real `plan-v1` records started round-tripping through `WitBridge`. Both are landed and named here so a future reader tracing an odd behaviour has the context:

- **Empty `list<T>` mis-canonicalisation** (commit `56601f3c`). The wasmtime v48 adapter's `Val::List → Value::Bytes` fast path fired vacuously on empty lists (all-U8 is true on `[]`), so an empty `list<record>` would silently canonicalise to `Value::Bytes(b"")` — which `WitBridge<Vec<Record>>::from_value` correctly rejected. Fix guards the fast path with `!elems.is_empty()`; `WitBridge<Bytes>::from_value` now accepts `Value::List(vec![])` too so Bytes-typed fields stay symmetric across the empty/non-empty split.
- **Conformance skip taxonomy** (commit `d2d02fa7`). The `cargo_component_fixture.*` checks skip when their fixture wasm hasn't been built via `cargo component build`. That's not a capability-regression signal but the v48 conformance suite's skip-ratio guard was counting it as one. Fix splits `Outcome::Skipped` from `Outcome::SkippedPrerequisite`; the guard reads only the regression-relevant kind. `runtime/conformance/` and `runtime/differential/` updated in sync.

### Cross-crate symmetry with `wasmos-artifact-service-host`

The `install_matching` shape landed on `wasmos-compose-host` is now also present on `wasmos-artifact-service-host` (commit `98626cab`). Both handler crates expose the same three-tier surface: direct `install_on`, static-shape bundler, and component-driven `install_matching`. A future handler crate should follow the same convention.

## Open questions

- **Should the composer slice also expose a streaming `compose_streaming` API for large graphs?** wac-graph's current shape is buffer-in / buffer-out. A streaming API is possible but adds surface for zero benefit at Phase S1 sizes. Deferred; log a marker in the S1 slice's crate docs if this comes up in practice.
- **Emit-key envelope schema-tag rotation policy.** This ADR fixes tag `1`. A future ADR must define the collision-avoidance protocol (probably: never re-use a retired tag).
