# S5 — tvm-wasm as the §19.2 data-plane substrate (resolved: evaluation)

Resolves design spike **S5** from `IMPLEMENTATION.md`. This is an
*evaluation* spike: the resolution is a decision and a scoped plan, **not
code**. SIR (§13.3) is unchanged by this document. Section refs (§) point
into `DESIGN.md`. Sibling project: `~/git/tvm-wasm`
(`tegmentum/tvm-wasm`), "Tiered Virtual Memory for WebAssembly".

## What tvm-wasm actually is

Not Apache TVM (ML). A composable memory substrate: a directory of typed
32-bit regions (`hot-heap` / `object-arena` / `blob-arena` / `page-store`
/ `device-state` / `code-cache` / `scratch`), policy-driven
(pin/demote/spill/load/compact), reached through a **generation-checked
`handle{region-id, generation, offset}`** — never a raw cross-region
pointer. Surface is a *component-model* WIT (`tvm:memory@0.1.0`,
`manager`/`bytes`/`diagnostics`), host-implemented in `tvm-wasmtime` via
`bindgen` on **Wasmtime 44.0.1** — the same toolchain, async-host style,
and dep-free `*-core` discipline as Girder. It is **not wasi**.

## The finding: complementary, not a replacement

SIR and tvm-wasm are *different points in the design space*, and the
honest result is that they compose rather than compete.

| Axis | SIR (§13.3) | tvm-wasm regions |
|---|---|---|
| Mechanism | Shares the **wasm linear memory itself** (`SharedMemory` as a read-only 2nd memory) | Data lives **host-side**; guest touches it via `bytes` WIT |
| Zero-copy | **True**: whole dataset directly addressable in *every* guest's address space, zero per-actor copy | **No** into guest memory — `bytes.read` copies into linear memory; zero-cost only region→region (`copy-region`/`read-into`, skips canonical ABI) |
| Actor flavor | **Core-module only** (component model can't type a shared linear memory) | **Component-clean** — a Girder *component* actor just `import`s `tvm:memory` |
| Size ceiling | ~4 GB (one 32-bit linear memory) | **>4 GB** (compose regions) |
| Lifecycle | None (lives till runtime drop) | pin / demote / spill / load / compact / tiering |
| Identity discipline | — | `handle` generation check + `compact` remap == Girder's incarnation/cap discipline (composes, doesn't fight) |

So tvm-wasm **cannot** match SIR's unique property — an entire immutable
dataset mapped into each guest at literally zero copy (mmap-style random
access). And SIR cannot match tvm-wasm's >4 GB, lifecycle/tiering, or
component-model cleanliness. They serve different halves of §19.

## Decisions

| # | Decision | Rationale |
|---|---|---|
| D1 | **Keep SIR as-is** for the whole-dataset, zero-copy-into-guest, random-access case. tvm-wasm does not subsume it. | SIR's headline property is unique; replacing it would *lose* capability, not gain. |
| D2 | **Adopt tvm-wasm as the §19.2 data-plane substrate**: large (>4 GB), lifecycle-managed, tiered shared data where access is bounded slices / region-to-region transforms and component-model + capability-handle discipline matter more than whole-dataset mapping. | This is exactly the gap SIR's caveats leave open; tvm-wasm fills it without a core-module compromise. |
| D3 | **§11 amended.** The absolute "no `wasi:*` / no host import surface" softens to: *no ambient OS authority; a typed host WIT surface (`tvm:memory`, and `wasi:*` as typed capabilities) is admissible — minimal by default, justified per surface.* | User direction: both are deep infrastructure, cadence coupling accepted, wasi/typed-host-WIT is a legitimate core-Wasm interface to depend on. Recorded in `DESIGN.md` §0 + §11, not buried. |
| D4 | **Integration shape (when promoted):** a Girder actor's world becomes `girder:actor` + `tvm:memory` imports; `tvm-wasmtime`'s host impl wires through the same `Linker`/`bindgen` Girder already uses. Same Wasmtime pin (44.0.1), upgraded in lockstep. | Toolchain friction is genuinely low — sibling architecture, same author/discipline. |
| D5 | **Not built now.** This is an evaluation; the committed path (C1 phase 2 onward) does not sprawl into a cross-project integration. Promotion to a milestone is a separate, gated decision. | The session rule holds: spike before big work, never commit shaky. |

## First real design questions if/when promoted (honest, not gaps)

- **Cooperative immutability still applies.** tvm regions are a *mutable*
  substrate; using them for immutable fan-out needs the same write-once-
  then-treat-read-only discipline SIR documents, plus Girder-side
  enforcement that fan-out actors receive read-only handles only.
- **Cross-incarnation ownership.** Sharing one region across Girder
  actors/restarts needs an ownership rule mirroring A2 (incarnation-
  scoped) — who creates, who may write, what happens to handles on
  restart (tvm's `stale-handle` + `compact` remap is the right
  primitive; the *policy* is Girder's to define).
- **Failure mapping.** `tvm-error::backing-store`/`not-resident` (spill
  I/O) must map into Girder's `FailureClass` (§8.4) — a spill fault is
  not an actor trap.

## Deliberate omissions (forward-compatible, not gaps)

No benchmark, no prototype, no `Cargo.toml` edit — promotion to an
implementation milestone (with its own integration-test gate) is the
explicit next decision point, deliberately left to a focused pass.
