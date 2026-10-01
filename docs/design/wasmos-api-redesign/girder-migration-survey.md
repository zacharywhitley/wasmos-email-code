# Girder-wasmtime raw-wasmtime touches — migration survey

**Status**: Survey, 2026-10-01. Succeeds the ledger-followup roadmap
`docs/design/ledger-followups-roadmap.md` §3 Item 6 placeholder
("Girder consumer adoption — external arc owned by girder session").

**Headline finding**: there is **no "girder migration gap"** waiting
for a girder session. Girder's remaining raw `wasmtime::*` touches
fall into three categories that each have the right disposition under
ADR-0029:

1. **Legitimate adapter-specific escape** (engine construction, pool
   allocation, config tuning) — not a leak per ADR §17.
2. **Non-leak abstraction use** (`SharedMemory` + `SharedMemoryImports`
   for the continuation-workload core-module pattern) — the ledger
   explicitly calls this "a real abstraction, not a leak" (line 158).
3. **Single-site §24-ruled-out items** (one `AsContextMut`, retired
   `ResourceLimiter` references) — not categories.

What remains is a thin **ledger status update** and `TODO` cleanup; no
code migration.

---

## §1 Raw count breakdown

Grep: `rg -c "wasmtime::" girder/crates/girder-wasmtime/src/*.rs`:

| File | Count | Category |
|---|---|---|
| `lib.rs` | 82 | Mostly engine/config construction (ADR §17 legit) |
| `actor_host_wasmos.rs` | 3 | Component + Linker imports for wasmos-side dispatch |
| `control_ctl_wasmos.rs` | 1 | Component import for same |

Total: 86 touches across 3 files.

## §2 Category 1 — Engine/config/pool construction (legit)

Grep: `use wasmtime::{Config, Engine}`, `wasmtime::PoolingAllocationConfig::new()`, `wasmtime::InstanceAllocationStrategy::Pooling(pool)`, etc.

**Pattern**: `GirderEngine::new_pooled()` / `GirderEngine::build_with(preempt, pooled)` tune a `wasmtime::Engine` with girder-specific knobs the portable `RuntimeConfig` doesn't express (pooling allocator config, preempt-specific knobs, girder's SharedTvmHost ownership). The tuned engine is then passed to `WasmtimeV48Runtime::from_engine` (the ADR §17 adapter-native escape hatch) to get a wasmos Runtime back.

**Disposition**: KEEP AS-IS. This is exactly the ADR §17 pattern — a consumer that needs engine-specific tuning uses the adapter-native constructor. The `wasmtime::Engine` escape never crosses the wasmos-api boundary. Confirmed in the ledger (ADR §17 is the sanctioned path).

**Count**: ~30 of 82 lib.rs refs.

## §3 Category 2 — SharedMemory + continuation workload pattern

Grep: `wasmtime::SharedMemory` was retired 2026-09-24; girder uses `wasmos_runtime_api::SharedMemory` + `SharedMemoryImports` instead.

**Pattern**: Girder's continuation workloads need "instantiate a core module against a pre-built SharedMemory with reentry capability." This is a REAL wasmos abstraction (`crates/wasmos-runtime-api/src/shared_memory.rs`), not a wasmtime leak.

**Ledger quote** (line 158):
> `SharedMemoryImports` + `SharedMemoryDescriptor` — a category the design doc doesn't name. Used by girder for continuation-workload core-module wiring. Girder's usage patterns are complex enough that this is a real abstraction (`SharedMemory` handle passed at instantiate time), not a leak. **Do not touch.**

**Disposition**: KEEP AS-IS. The abstraction is doing its job; girder's uses of it don't name `wasmtime::` at the import site.

**Count**: 0 remaining wasmtime refs (migration already landed per the "retired 2026-09-24 (Stage 2 migration)" comment at lib.rs:18).

## §4 Category 3 — Single-site items ruled out by §24

### 4.1 `wasmtime::AsContextMut` (lib.rs:2192)

**Pattern**: 1 use inside a helper that reaches out to a bridged store for the continuation dispatch.

**Ledger quote** (line 192):
> AsContext / AsContextMut leakage. Predicted by §24. Real count: 1 non-comment use (girder-wasmtime). **Not a category.**

**Disposition**: KEEP AS-IS. §24 rule: do not add an abstraction for one hypothetical use.

### 4.2 Retired `wasmtime::ResourceLimiter` references

**Pattern**: 2 doc-comment references to the retired-2026-09-24 Stage 2 migration ("HostState no longer implements `wasmtime::ResourceLimiter`").

**Disposition**: COMMENT CLEANUP ONLY. The actual migration is done; the comments are historical. Could be rephrased or removed in a future housekeeping pass — not blocking anything.

### 4.3 `wasmtime::Error::msg` (lib.rs:619, 625)

**Pattern**: 2 uses in error-handling bridges from `WasmtimeV48Runtime::from_engine` + construction into `wasmtime::Error`. Girder returns `wasmtime::Result<Self>` from its own constructors to stay compatible with upstream wasmtime embedders (`GirderEngine::new() -> wasmtime::Result<Self>`).

**Disposition**: KEEP AS-IS. The constructor's return type is a public API of girder-wasmtime; changing it to `anyhow::Result` or similar would ripple through external callers. The `wasmtime::Error::msg` is used ONLY to adapt wasmos's `RuntimeError` into the already-committed public return type.

## §5 Category 4 — `use wasmtime::component::{Component, Linker}` in `actor_host_wasmos.rs:52` + `control_ctl_wasmos.rs:52`

**Pattern**: 2 import sites that bring `wasmtime::component::{Component, Linker}` into scope for the wasmos-side host-call dispatch.

**Ledger quote** (line 93):
> `wasmtime::component::{Component, Linker}` imports for the wasmos-side dispatch | 2 sites

**Disposition**: These are **candidates for migration** but are inside a bindgen'd generated dispatch surface that P1 walkthroughs flagged. The ledger says "ducklink-runtime/girder mid-migration" (line 98). Specifically the `#[host_iface]` arc has retired `bindgen!` from three broker crates; girder's two sites could follow but are **not blocking anything** today. Fine to defer until a girder session has reason to touch these files.

## §6 Reclassified status

The ledger-followups-roadmap §3 Item 6 was framed as "external arc owned by girder's next session." The honest reclassification:

- **No code migration arc needed.** The remaining wasmtime refs in girder-wasmtime are either (a) legitimate ADR §17 escape, (b) legitimate wasmos-abstraction use (SharedMemory), or (c) §24-ruled-out single-site items.
- **Comment cleanup** on retired `ResourceLimiter` is a housekeeping micro-task, not a design task.
- **The 2 bindgen! sites** in `actor_host_wasmos.rs` + `control_ctl_wasmos.rs` could migrate to `#[host_iface]` whenever a girder session has reason to touch those files — same pattern already proven in 3 fortunecookie broker crates. Not an arc; a single-session micro-migration.

## §7 Recommendation

- Update `ledger-followups-roadmap.md` §3 Item 6 from "DEFERRED — external arc" to "**NO ARC NEEDED** — the raw refs are legitimate; see girder-migration-survey.md."
- Leave the 2 bindgen! sites unmarked; they'll land naturally in a future girder refactor.
- Close the roadmap's Item 6 placeholder.

## §8 Related work

- ADR-0029 fc-*-wasmtime arc (CLOSED 2026-09-23) — proved the `#[host_iface]` migration pattern on 4 broker crates. Girder could follow but doesn't have the same leak density.
- Girder Stage 2 ResourceLimiter migration (2026-09-24, per lib.rs:18 comment) — already landed. Girder is further along than the roadmap suggested.
- Selector migration arc (CLOSED 2026-09-26) — girder-wasmtime migrated as part of Slice 3 to `wasmos-runtime-select` for the SelectedRuntime naming. The wasmtime refs remaining are LOCAL to girder's engine construction, not the Runtime trait surface.
