# S6 — tvm-wasm fast path: region-to-region vs raw/imported (resolved)

Resolves design spike **S6** from `IMPLEMENTATION.md`. Decision + scoped
plan, **not code**. Follows T1 phases 1–3 (substrate wired, cross-actor
sharing, spill/load lifecycle, §8.4 fault taxonomy). Section refs (§) point
into `DESIGN.md`. Grounded in tvm-wasm `docs/fast-paths.md`,
`raw_linker.rs`, `engine_config.rs`, and Girder's existing SIR machinery.

## The finding: it is two strategies, not one

"The fast path" is not a single thing. tvm-wasm exposes **three** call
paths; they split cleanly into a cheap component-lane win and a deep
core-module fork:

| Path | Cost/byte | Lane | Fork? |
|---|---|---|---|
| WIT `bytes.read/write` (phases 1–3) | ~2 copies + canonical-ABI lift/lower + trampoline | component | — |
| **WIT region-to-region** (`copy-region`, `read-into`, `write-from`) | host scratch only — **no guest-linear-memory round-trip** | **component** | **no** |
| **Raw imports** (`add_raw_imports`, module `tvm`, `(i64,i32,i32)->i32`, `i32` errors) | 1 host copy, no ABI | **core-module** | **yes** |
| Imported-memory regions (`ImportedRegion`, region *is* a wasm memory) | ~0 (zero-copy into guest address space) | core-module | yes (deepest) |

The decisive fact: **region-to-region is already reachable.** The
`tvm-actor` world imports the whole `tvm:memory/bytes` interface, so the
fixture's generated bindings *already contain* `copy_region`, `read_into`,
`write_from` (verified in `fixtures/tvm-actor/src/bindings.rs`). No new
world, no new flavor, no engine-config change, no fork.

Raw imports use the **core-wasm `Linker`** (`Caller::get_export("memory")`,
`func_wrap`), not `component::Linker` — so a raw-fast-path actor is a
*core-module* actor: architecturally a sibling of SIR (§13.3), not a
variant of the component `tvm-actor` world.

## Decisions

| # | Decision | Rationale |
|---|---|---|
| D1 | **Phase 4 = WIT region-to-region, component lane, no fork.** A fixture op moves data region→region via `copy-region`/`read-into`/`write-from` (host scratch only — never through guest linear memory), gated. Reuses phases 1–3 wholesale: same world, same `bytes` import, `ExecMode::Tvm`, same engine. | This *is* the §19.2 data-plane bulk-movement win (move large data between regions without copying through actor memory) at near-zero risk. Smallest meaningful increment; the discipline's sweet spot. |
| D2 | **Raw imports (S6-B) + imported-memory zero-copy (S6-C) = a core-module trusted-actor flavor fork, deferred behind its own resolution.** Not built speculatively. | It is a genuine new actor flavor (sibling of SIR), Rust/C-only guests, custom non-component ABI, with an *unresolved engine-config conflict* (below). A performance optimization should be justified by a **measured** need, not anticipated — same bar as every prior fork (S0–S5, C1). |
| D3 | **Perf is asserted by tvm-wasm's own benches, not re-measured in Girder CI.** Phase-4's gate asserts *correctness* of the region-to-region path under the runtime/supervisor; the copy-count win is cited from `docs/fast-paths.md`. | Project stance (§18): integration tests hold correctness; `examples/` + upstream benches hold perf. Re-measuring copies in CI is flaky and duplicative. |
| D4 | **When S6-B/C is promoted it reuses SIR's machinery**, not the component path: a `SirActorInstance`-parallel core-module instance, `Module` (compile-once cache already exists), a `run_sir`-style supervised loop, a custom export ABI (SIR's is `handle(off_i64,count_i64)->i64`), `i32` tvm error codes (already defined in `raw_linker.rs`: 0 ok … 9 other). | The trusted core-module lane already exists for SIR; the raw tvm actor is the same shape with `add_raw_imports` instead of an imported shared memory. Don't invent a parallel mechanism. |

## Status of the fork

**S6-B (raw imports) — BUILT & gated** (T1 phase 5, commit `a1a37b4`): a
trusted core-module flavor parallel to SIR; no engine-config change was
needed (raw imports are plain `func_wrap`). See IMPLEMENTATION.md.

**S6-C (imported-memory true zero-copy) — engine-config question RESOLVED
by experiment.** This was the one open question:
`imported_region_engine_config()` sets `wasm_multi_memory(true)`,
`memory_init_cow(true)`, `wasm_custom_page_sizes(true)`, and crucially
**`memory_may_move(false)`** (the JIT base-pointer-LICM enabler). Girder's
`GirderEngine` already runs `threads` + `SharedMemory` (SIR §13.3), the
pooling allocator (A4), and epoch interruption (§7.4). Whether these
*compose in one engine* — or force a separate engine for S6-C actors — was
explicitly a **build-experiment question, not answerable on paper.**

The experiment was run (`girder-wasmtime` test module
`s6c_engine_config_experiment`, 4 probes, committed as a regression test):

| Probe | Result |
|---|---|
| **P1** merged Config (Girder + tvm imported-region) → `Engine::new` | ✅ builds, **on-demand and pooled** |
| **P2** SIR growable `SharedMemory` (`shared(1,65536)`) + bounded imported `Memory` coexist under `memory_may_move(false)` | ✅ **no SIR breakage** |
| **P3** imported-memory true zero-copy (guest writes; host reads the *same* `Memory` bytes, no copy call) | ✅ works |
| **P4** §7.4 epoch preemption survives `memory_may_move(false)` (infinite loop still traps `Interrupt`) | ✅ **preemption intact** |

**Conclusion: a single unified engine config is viable.** No separate
engine, no SIR regression, preemption preserved. S6-C's blocker is gone —
and the **S6-C actor flavor is now built & gated** (T1 phase 6):
`ImportedTvmActorInstance` + `imported_tvm.rs` + `Runtime::spawn_tvm_imported`,
a core-module actor whose only memory is a host-filled tvm `ImportedRegion`
the guest reduces in place (true zero-copy, parallel to SIR). It runs on
the plain `GirderEngine` — zero-copy *correctness* needs no config change.

## Deliberate omissions (forward-compatible, not gaps)

The `memory_may_move(false)` *perf* tuning **is now applied** to
`GirderEngine::build_with` (with `wasm_multi_memory` + custom-page-sizes,
mirroring `imported_region_engine_config`): the full suite stays green
across every flavor (the experiment's P1/P2/P4 predicted this), and
`examples/tvm_zerocopy` is the observed artifact (structural gate
deterministic; wall-clock observed, not a rigorous A/B — §17 harness
deferred). The cross-actor-shared *raw* substrate is **done**: upstream
`add_raw_shared` (tvm-wasm `b75e5dd`, minimal correct subset — uncached +
lock-per-call, avoiding the per-store `cached_memory` hazard) + Girder's
`SharedRawTvmActorInstance`/`shared_raw_tvm.rs`, gated by
`s6b_raw_shared_cross_actor` (actor A raw-writes, actor B raw-reads, same
shared region). `add_raw_shared` was then completed to a **full drop-in
peer** of `add_raw_imports` (tvm-wasm `119f593`: all 26 funcs incl. the
reducer suite/`read_gather`/`copy_region`/`last_error`; additive-only,
uncached for memory ops, `last_raw_error` shared-racy caveat documented).
No per-op Girder gate — the integration path is already gated and the
new ops ride the identical linker path (duplicating it in the heavier
layer adds nothing).

**>4 GB composed regions — done (opt-in gated).** Earlier text here
called this "heavy" — a framing error: that's true only of the
Vec-backed path. Reading tvm-wasm's own `cross_region_above_4gib`
corrected it: with `memory_may_move(false)` + bounded `MemoryType`
(GirderEngine has both since the perf tuning) three 2 GiB *imported*
regions are ~6 GiB **virtual** but <1 MiB physical RSS (sparse touch) —
~10 ms, not heavy. `s6c_engine_config_experiment::
p5_compose_above_4gib_under_girder_config` proves it on the actual
`GirderEngine` config; `#[ignore]`d (opt-in) only to bound the PR-gate
process's address-space reservation and avoid duplicating tvm-wasm's
direct coverage. **Nothing remains** on the tvm-wasm program.
