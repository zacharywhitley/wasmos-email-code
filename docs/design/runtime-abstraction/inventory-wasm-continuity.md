# Phase 0 inventory — `wasm-continuity`

- **Repo:** `~/git/wasm-continuity`
- **Scan date:** 2026-08-30
- **Scope:** `.rs` files (excluded `.claude/worktrees/`, `target/`)
- **Raw matches:** ~79 `wasmtime::` symbol references across
  16 files
- **`wasmtime_wasi::*` / `wasmtime_wasi_http::*`:** none anywhere

Smallest wasmtime-consumer footprint of the peer repos so far
(ducklink's `ExtensionStoreState` alone is 64 refs;
wasm-cm ~459; tvm-wasm ~670). Concentration is 58%
in ONE crate: `wasm-continuity-preemption-wasmtime`.

## Cargo.toml pins

Five crates declare a `wasmtime` dep:

| file | line | dep | version | features |
|---|---:|---|---|---|
| `crates/wasm-continuity-engine-browser/Cargo.toml` | doc | — | — | doc-only reference; no actual dep in `[dependencies]` |
| `crates/wasm-continuity-girder/Cargo.toml` | 28 | `wasmtime` | `47` | (defaults) |
| `crates/wasm-continuity-graph-girder/Cargo.toml` | — | (transitively via `-preemption-wasmtime` + `-girder`) | — | — |
| `crates/wasm-continuity-instrument/Cargo.toml` | 27 | `wasmtime` | `47` | `[dev-dependencies]` only |
| `crates/wasm-continuity-preemption-wasmtime/Cargo.toml` | 20 | `wasmtime` | `47` | (defaults) |

**Version pin: wasmtime 47** — one major behind wasmos-runtime-
wasmtime-v48 (LTS). This is the first inventory-repo to declare
a wasmtime version that DOESN'T match wasmos's LTS pin. See
"Distinctions the ADR should flag" below for the implication.

## `wasmtime::component::bindgen!` blocks

**Zero.** wasm-continuity does not use wit-bindgen at all.
Every wasmtime touchpoint is against the raw `Linker` /
`Func` / `Store` / `Engine` APIs. This is a notable difference
from every other peer repo (wasm-cm has 1 bindgen site;
ducklink + tvm-wasm each have 1-2; girder has multiple). The
absence means there's nothing to replace with `#[host_iface]`
+ WitBridge derives.

## Per-crate hit rollup

| crate | wasmtime hits | files | Role |
|---|---:|---:|---|
| `wasm-continuity-preemption-wasmtime` | 46 | 4 | The yield-injection preemption adapter — hooks a `wasm-continuity:substrate::yield` host import against a `PreemptibleRunner` running instrumented guests |
| `wasm-continuity-girder` | 24 | 5 | Girder integration — bridges wasm-continuity's substrate concept onto girder's execution model |
| `wasm-continuity-instrument` | 6 | 4 | Instrumentation binary + lib (transforms wasm binaries to inject yield calls at every function entry) |
| `wasm-continuity-graph-girder` | 2 | 2 | Graph-side glue for girder |
| `wasm-continuity-engine-browser` | 1 | 1 | Doc-only mention — no runtime dep |
| **Total** | **~79** | **16** | |

## Category rollup

| category | approximate hits | note |
|---|---:|---|
| linking | 12 | `Linker::new`, `linker.func_wrap` (4), `component::LinkerInstance::func_wrap` (2), `component::Linker` (3), `link_yield_handler_component` (1) |
| **preemption / cooperative-yield** | 10 | `PreemptibleRunner` (3+ mentions), `UpdateDeadline::YieldCustom`, `YIELD_COMPONENT_IMPORT_INSTANCE` — **THE distinguishing feature** |
| engine / config | 8 | `Engine::new` (3), `Store::new` (2), `StoreContextMut` (1) |
| invocation | 8 | `component::Func::call` (3), `component::Func` (2), `Func::call` (1), `component::Val` (2) |
| errors + traps | 5 | `wasmtime::Error` (3), `wasmtime::Trap` (1), `Val` in trap payloads (1) |
| module compilation | 3 | `wasmtime::Module` (1), + downstream compile paths |
| runtime internals | 3 | `wasmtime::runtime::component::store` (1), `component` mod (2) |

Zero WASI usage anywhere, matching the pattern of every other
peer repo. But this is the first inventory to show
**cooperative-preemption API usage**, which is an advanced
wasmtime feature wasmos doesn't currently model (see below).

## Files with heaviest usage (top 6)

| rank | file | approximate hits |
|---:|---|---:|
| 1 | `crates/wasm-continuity-preemption-wasmtime/src/lib.rs` | ~35 |
| 2 | `crates/wasm-continuity-girder/src/lib.rs` | ~12 |
| 3 | `crates/wasm-continuity-girder/tests/...` | ~8 |
| 4 | `crates/wasm-continuity-preemption-wasmtime/tests/...` | ~8 |
| 5 | `crates/wasm-continuity-instrument/src/` | ~5 |
| 6 | remaining | ~11 |

`preemption-wasmtime/src/lib.rs` is the concentration point —
if wasmos ever grows a cooperative-preemption primitive, this
is where the migration proof-of-concept would go.

## Distinctions the ADR should flag

1. **The wasmtime-version pin is `47`, not `48`.** Every other
   peer repo's Cargo.toml uses wasmtime 48.x matching wasmos-
   runtime-wasmtime-v48. wasm-continuity is a major version
   behind. If it migrates onto wasmos while keeping its
   preemption dependencies, EITHER (a) it bumps to wasmtime 48
   first, OR (b) wasmos ships a `wasmos-runtime-wasmtime-v47`
   crate (currently doesn't exist; ADR §6.2 permits
   version-pinned adapters). Option (a) is the natural
   direction.

   **RESOLVED post-inventory:** the ecosystem-wide wasmtime
   48.0.x upgrade has since landed on the wasm-continuity
   side; option (a) chose itself. No co-existence blocker
   remains on the wasmtime-version axis. Preserved above as
   historical inventory-scan-time snapshot.

2. **Uses `PreemptibleRunner` + `UpdateDeadline::YieldCustom` +
   `link_yield_handler_component` — cooperative-preemption
   API surface wasmos does NOT model.** This is the "distinctive
   twist" for the future recon:
   - `PreemptibleRunner` is wasmtime's cooperative-yield
     execution wrapper. Guests instrumented with
     `wasm-continuity-instrument` call a yield import at every
     function entry; the runner drives the yield-decision loop.
   - Wasmos's `Runtime::instantiate` returns an `Instance` and
     `Instance::call_export` runs to completion. There's no
     abstraction for "run this export, but check a predicate on
     every yield." Wasmos's `epoch_interruption` primitive
     (Phase 6.2 wall-clock deadline) is the closest existing
     shape, but it's coarser — it TRAPS on the next epoch check
     rather than yielding control back to the host with a
     rich decision.
   - Migration would need EITHER (a) a `Runtime::call_export_preemptible`
     primitive on the wasmos side, OR (b) keeping the
     `preemption-wasmtime` crate wasmtime-native even after
     the rest of wasm-continuity migrates.

3. **Zero bindgen! sites — nothing to replace with
   `#[host_iface]` + WitBridge derives.** wasm-continuity's
   host-import surface is entirely raw
   `linker.func_wrap` closures for the yield-import path.
   Under a wasmos migration, these become `CoreImports` or
   `HostImports` registrations depending on core-vs-component;
   the Tier 2 macro suite is not the primary lever here.

4. **`wasm-continuity-preemption-wasmtime` IS the wasmtime
   adapter** — analogous to wasm-cm's `hosts/wasmtime-native`
   or tvm-wasm's `tvm-wasmtime`. The crate name explicitly
   couples "preemption" + "wasmtime" as a pair; a hypothetical
   `wasm-continuity-preemption-wasmos` would be the natural
   parallel under a D1 (bridge) disposition.

5. **`wasm-continuity-engine-browser` is a natural WAMR /
   browser cross-runtime target.** The crate exists to run
   the substrate against a browser's `WebAssembly.Memory`
   via wasm-bindgen — a non-wasmtime runtime by definition.
   If wasmos ever grows a browser-adapter (Phase 6.10?), this
   is where it would first prove out.

6. **~10 preemption-specific hits are the "will they, won't
   they" of the migration.** The other ~69 hits are all
   stock Linker/Store/Func mechanics wasmos already covers.
   The migration decision comes down to: does wasm-continuity
   want preemption abstracted into wasmos, or is the wasmtime-
   native preemption path acceptable as a wasmtime-only path?

## Not yet done

- **Public-API surface audit** — which items in the five
  crates' public API leak `wasmtime::` types. The pattern from
  tvm-wasm's inventory (a full `pub` surface audit) would apply
  but is deferred to when the recon actually runs.
- **Categorical hit breakdown deeper than category-rollup** —
  awk-based frequency count of every `wasmtime::` symbol reference
  across the tree. Rough numbers above are enough for the
  recon; sharpen if needed.
- **Downstream-consumer chase** — who consumes the
  `wasm-continuity-preemption-wasmtime` public API? A quick
  `cargo tree` from downstream would show the coupling depth.

## Sequencing recommendation

If wasm-continuity migration ever kicks off:

1. Do the **Phase 6.10 recon** on top of this inventory,
   deciding disposition (bridge / merge / defer / split) —
   same D1-D4 shape as wasm-cm + tvm-wasm recons. The
   preemption-API-surface question dominates the decision.
2. ~~If proceeding, **bump wasmtime 47 → 48 first** (independent
   of any wasmos work).~~ DONE post-inventory (see the
   "Distinctions the ADR should flag" #1 update above).
3. Then decide: extend wasmos with a preemption primitive
   (Phase 6.11.a?) OR keep `-preemption-wasmtime` as a
   wasmtime-only adapter alongside a hypothetical
   `-preemption-wasmos`.
4. Migrate the ~69 non-preemption hits mechanically.

Estimated inventory-recon-execution split similar to the
other peers: this inventory (~1 hour, done); recon (~1
session); execution 4-6 sessions depending on preemption
disposition.

## Related docs

- `inventory-wasm-cm.md` — parallel Phase 0 inventory shape
- `inventory-tvm-wasm.md` — parallel Phase 0 inventory shape
- `phase-6-9-tvm-wasm-recon.md` — how the recon that follows
  an inventory looks
- `state-of-the-abstraction.md` §Consumer migration status
