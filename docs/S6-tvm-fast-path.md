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

## The deferred fork's open question (why S6-B/C needs its own spike)

`imported_region_engine_config()` sets `wasm_multi_memory(true)`,
`memory_init_cow(true)`, `wasm_custom_page_sizes(true)`, and crucially
**`memory_may_move(false)`** (lets the JIT hoist the memory base pointer —
the zero-copy enabler). Girder's `GirderEngine` already runs
`wasm_multi_memory` + `threads` + `SharedMemory` (for SIR §13.3), the
**pooling allocator** (A4), and **epoch interruption** (§7.4). Whether
`memory_may_move(false)` + custom page sizes compose with Girder's pooling
allocator and epoch model — or force a *separate engine* for tvm-raw actors
(as SIR-vs-component already nearly does) — is a **build-experiment
question**, not answerable on paper. That is exactly why S6-B/C is a
resolved-later spike, not a phase-4 task: building it hastily against an
unverified engine-config interaction would risk the green core (the
session's rule: *spike before big work, never commit shaky*).

## Deliberate omissions (forward-compatible, not gaps)

No benchmark in CI, no core-module fixture, no `add_raw_imports` wiring,
no engine-config change. Phase 4 (D1) is the next gated increment; S6-B/C
is promoted only on a measured need, and gets its own resolution of the
engine-config question first.
