# To the wasm-cm team

The ADR-0029 wasmos runtime-abstraction arc landed
(2026-08-30). Full recon of wasm-cm's migration is at
`phase-6-8-wasm-cm-recon.md`.

## Recommended disposition: D1 — bridge

wasm-cm has its own `wasmcm-runtime-api::ComponentRuntime`
trait (ADR-014 provider taxonomy) with its own
provider-per-runtime pattern. The recon recommends **D1
(bridge)** — add a new wasmos-backed provider alongside
your existing wasmtime + wamr providers.

**Estimated 7-9 sessions on your side. Zero wasmos-side
work required.**

## Why D1 not D2 (merge)

Two reasons:

1. Your provider-per-runtime pattern is architecturally
   sound; the wasmos-backed provider slots in naturally.
2. The wasmos abstraction's `ExportHandle` +
   `HostImports::register` surface (post Phase 6.7.e) maps
   cleanly to your `ComponentRuntime::FuncHandle` +
   host-imports registration.

## The primitive fit

The Phase 6.7.e `Instance::get_export` +
`call_export_handle` + `ExportHandle` primitive was
specifically motivated by your `ComponentRuntime` provider
pattern's `FuncHandle` associated type. Lookup-once /
call-many, with an adapter-opaque handle — same shape you
have today, just routed through the wasmos abstraction.

## Coordination note

Same divergent-rev discipline as every other consumer — run
`cargo check --workspace` on wasm-cm after any migration
touches the `[patch]` block target between wasm-cm and
wasmos.

Long-term fix: crates.io publish (in the operator's queue).
Once published, wasm-cm switches from `git = "...", rev =
"..."` to `version = "0.1"` on wasmos-runtime-api + the
divergent-rev risk goes away.

## Timing

Runs entirely on your schedule. The wasmos side is stable —
we don't anticipate breaking API changes to wasmos-runtime-api
before your migration lands. Recon docs won't drift; they're
executable-spec-adjacent (the conformance suite validates
what's actually in the API).
