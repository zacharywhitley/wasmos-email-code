# Phase 4.6 (external) — `wasmos-girder-continuity` peer-repo migration

**Status:** plan landed 2026-08-28. Execution is external — this workspace can only prepare the migration shape and hand it off to the girder team.
**Preceded by:** [Phase 0 girder inventory](./inventory-girder.md), [Phase 4.2 transitive-consumer coupling inventory](./inventory-phase-4-transitive-consumers.md).

## The remaining `MIGRATION_EXCEPTIONS` entry

After Phase 4.8, `runtime/dep-check/src/policy.rs::MIGRATION_EXCEPTIONS` contains one entry: `wasmos-girder-continuity`. Its path to wasmtime per the scan:

```
wasmos-girder-continuity -> girder-runtime -> wasmtime
```

Where `girder-runtime` is a path-dep into `../../../girder/crates/girder-runtime` — a peer-repo checkout, not a workspace member. Every earlier Phase 4 drain was addressable inside this workspace; this one is not. The migration lives on the girder team's schedule, not ours.

## Why the drain waits on girder

`wasmos-girder-continuity` (in `crates/wasmos-girder-continuity/`, ~700 lines) bridges Chronos's execution lifecycle to girder-runtime's substrate driver. Its production `[dependencies]` includes `girder-runtime = { path = "../../../girder/crates/girder-runtime" }`. As long as `girder-runtime` names `wasmtime::*` in its public API, `wasmos-girder-continuity` transitively pulls wasmtime — the ADR-0029 dep-check scan surfaces this as a real coupling because a production build of `wasmos-girder-continuity` DOES compile wasmtime.

The girder team owns `girder-runtime`. Draining `wasmos-girder-continuity` from `MIGRATION_EXCEPTIONS` requires `girder-runtime` to either (a) migrate to `wasmos-runtime-api`, (b) be reclassified as its own "wasmtime distribution" (analogous to Phase 4.8), or (c) hide wasmtime behind a Cargo feature the way `wasmos-runtime-provider` does (per Phase 0 inventory finding #5).

## The girder-side situation as of Phase 0

From `docs/design/runtime-abstraction/inventory-girder.md`:

- Girder has 144 lines of wasmtime coupling across 8 files.
- **~79% is centralised in `crates/girder-wasmtime`** — engine construction, `PoolingAllocationConfig`, `ResourceLimiter`, `SharedMemory`, epoch interruption, WASI-p2 async linker, `TypedFunc` calls into TVM guests.
- **~21% bleeds into `crates/girder-runtime`** — mostly `wasmtime::Result` in constructor + spawn returns, plus one `HashMap<u64, wasmtime::component::Component>` map value.
- `girder-core`, `girder-cli`, `girder-transport` have zero direct wasmtime hits.
- `girder-runtime`'s public API surfaces `ActorRef`, `ModuleRef`, `SharedRegionId`, `FailureClass` — no bare wasmtime types per the inventory.
- The wasmtime-leak sites in `girder-runtime`'s public API are the `wasmtime::Result` return type on constructors + spawn, and `HashMap<u64, wasmtime::component::Component>` in some internal state (verify at girder-side migration time).

## Recommended girder-side path

Three options exist for `girder-runtime`; all three unblock the wasmos-side drain:

### Option G1 — girder-runtime adopts `wasmos-runtime-api`

`girder-runtime` swaps its wasmtime-direct engine construction + component compile + instantiate + Val marshalling for calls against `wasmos-runtime-api`. Its public API's `wasmtime::Result` becomes `wasmos_runtime_api::RuntimeResult`. The `HashMap<u64, wasmtime::component::Component>` becomes `HashMap<u64, wasmos_runtime_api::CompiledComponent>`. Ecosystem cost: girder team also updates their `crates/girder-wasmtime` to be the wasmtime-adapter analogue of what `wasmos-runtime` does today; or wires directly through `wasmos-runtime-select`.

- **Wins:** girder becomes portable through the abstraction. Consumers can pick LTS vs edge wasmtime just as wasmos consumers can. Future WAMR/browser adopters get girder for free.
- **Cost:** substantial — every advanced wasmtime feature girder uses (pooling allocator, `ResourceLimiter`, `SharedMemory`, epoch interruption, TypedFunc, async streams) must be modeled in the abstraction. Some already are; some aren't yet. The abstraction's capability model would need to grow to cover the girder-specific gaps.
- **Effort:** a Phase-4.3.a-shaped landing per subsystem, plus abstraction API growth. Weeks of work.

### Option G2 — girder-runtime reclassifies its own wasmtime coupling

Following the same architectural framing this workspace's ADR-0029 Phase 4.7.b + 4.8 used: recognize that `girder-runtime` is the wasmtime distribution of girder's runtime, and reclassify the wasmos-side dep-check policy to allowlist `wasmos-girder-continuity` (which transitively pulls wasmtime through girder-runtime by design).

Concretely, the wasmos-side change would be a Phase 4.6.a landing:
- Add `wasmos-girder-continuity` to `ADAPTER_ALLOWLIST` with a new eligibility bullet: *"peer-repo runtime distribution bridges"* — crates that consume a peer repo's runtime distribution (girder, in this case) and inherit its wasmtime coupling as an intrinsic part of the peer's design.

This doesn't require girder to change anything. It's the same "reclassify what's wasmtime-native by design" pattern that closed Phase 4.7.b and 4.8. Requires a girder-side confirmation that they consider `girder-runtime` a wasmtime distribution (their equivalent of our Phase 4.8 decision) — but that's a note, not a refactor.

- **Wins:** immediate close of the last `MIGRATION_EXCEPTIONS` entry. Zero girder-side code work. Architecturally honest if girder considers `girder-runtime` a wasmtime distribution.
- **Cost:** locks the girder-continuity bridge to wasmtime for the foreseeable future. A future WAMR-based girder would require a new peer-repo `wasmos-girder-continuity-wamr` bridge crate.
- **Effort:** ~30 lines of policy + docs on the wasmos side + a girder-team ack.

### Option G3 — girder-runtime hides wasmtime behind a Cargo feature

Model after `wasmos-runtime-provider` (per Phase 0 inventory finding #5): `wasmtime = { workspace = true, optional = true }` in `girder-runtime/Cargo.toml`, plus a `wasmtime` feature that gates every `use wasmtime::*` and every `pub fn` that names a wasmtime type. Consumers who don't need wasmtime turn the feature off; the dep-check scan then no longer sees `wasmos-girder-continuity → girder-runtime → wasmtime` because the wasmtime edge is feature-gated-off in the default build.

- **Wins:** girder-runtime stays wasmtime-first but consumers can build without wasmtime for capability-negotiation-only use cases.
- **Cost:** girder team ships two flavours of their crate. Every wasmtime-specific method needs a `#[cfg(feature = "wasmtime")]` gate. Real code work in the girder repo, but bounded.
- **Effort:** medium — a Phase-4.3.a-shaped landing in the girder repo alone.

## Recommendation

**Default to Option G2 (reclassify wasmos-side, subject to girder team ack)**, with Options G1 and G3 available as girder-side follow-ups if a concrete portability need surfaces on the girder side.

Same reasoning applied in Phase 4.7.b and 4.8: reclassification is architecturally honest for crates that ARE wasmtime-native by design of the ecosystem, and the escape hatch remains available when a concrete non-wasmtime consumer arrives. `girder-runtime` is analogous to `wasmos-runtime` in this framing — the wasmtime distribution of its ecosystem's runtime.

The girder team may prefer a different framing (G1 or G3) based on their own strategic direction. This document is a handoff, not a mandate; the point is to lay out the three options with tradeoffs so the girder team can pick.

## Handoff artifacts

If the girder team picks G2, the wasmos-side landing is a Phase 4.6.a commit that:
- Adds `wasmos-girder-continuity` to `ADAPTER_ALLOWLIST` under a new eligibility bullet ("peer-repo runtime distribution bridges").
- Removes `wasmos-girder-continuity` from `MIGRATION_EXCEPTIONS`.
- Documents the reclassification in ADR-0029 as Phase 4.6.a with a link back to this design note.
- Result: `MIGRATION_EXCEPTIONS` = 0. ADR-0029 exit criterion fully met.

If the girder team picks G1 or G3, the wasmos-side landing is a Phase 4.6.b commit that drops `wasmos-girder-continuity` from `MIGRATION_EXCEPTIONS` after verifying the scan no longer surfaces it. Same result: `MIGRATION_EXCEPTIONS` = 0.

## Communication artifact

Recommended handoff to the girder team:

- Link to this document.
- Link to the Phase 0 girder inventory (`inventory-girder.md`).
- Link to ADR-0029 Phase 4.8 (`docs/adr/ADR-0029-runtime-abstraction-wasmtime-versioning.md`) as the reclassification precedent — same architectural framing they'd apply to `girder-runtime` under Option G2.
- Note: no wasmos-side work is required for G1 or G3; wasmos-side executes a follow-up landing after the girder team's decision.

The wasmos-side dep-check will keep passing regardless (the exception is on the current allowlist union until a landing removes it), so there's no blocking pressure — this is a coordination handoff, not a critical-path dependency.
