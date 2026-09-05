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

## Open questions

- **Should the composer slice also expose a streaming `compose_streaming` API for large graphs?** wac-graph's current shape is buffer-in / buffer-out. A streaming API is possible but adds surface for zero benefit at Phase S1 sizes. Deferred; log a marker in the S1 slice's crate docs if this comes up in practice.
- **Emit-key envelope schema-tag rotation policy.** This ADR fixes tag `1`. A future ADR must define the collision-avoidance protocol (probably: never re-use a retired tag).
