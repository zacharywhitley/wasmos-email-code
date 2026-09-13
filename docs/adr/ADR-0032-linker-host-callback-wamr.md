# ADR 0032 — Linker host-callback primitive for `host:wamr`

- **Status:** Draft (ADR-0031 accepted 2026-09-13 — unblocked; awaiting
  author to fill open questions)
- **Date:** 2026-09-12
- **Related:** `ADR-0031-linker-host-callback.md` (the wasmtime-side
  precedent this ADR mirrors)

## Context

ADR-0031 accepted the linker host-callback primitive for
`host:wasmtime`. The same shape applies to `host:wamr` (WAMR
adapter) — language runtimes running under `adapter-wamr` need the
same round-trip host-cooperation seam.

WAMR's native API surface is different from wasmtime's: WAMR has
`wasm_runtime_register_natives`. That accepts a static array of
`{name, signature, function_pointer}` entries which are registered
when a module is instantiated.

## Decision (draft)

Mirror ADR-0031's design against WAMR:

- Add `wamr:linker/host.define-func-with-callback(...)` to
  `wit/deps/host-wamr/`
- Add `wamr:callback-recipient/handle-linker-callback(...)` export
  contract
- Semantics: same as ADR-0031 (two-component model, numeric-only
  ABI, sync/async question TBD per WAMR's execution model)

## Open questions

1. WAMR's registration is per-module, wasmtime's is per-linker.
   Does the WIT shape unify these, or do we mirror per-runtime?
2. WAMR runs sync by default. Do we need the async-yield story at
   all, or is sync dispatch enough?
3. Does WAMR have a per-Instance reentrance analogue?
4. Endive (which consumes `adapter-wasm-cm`, not a native adapter)
   — does it hit this at all, or does it use ADR-0031's wasmtime
   primitive through the wasm-cm boundary?

## Status

Draft. Not accepted; not implemented. Blocked on ADR-0031 outcome
(if 0031 is rejected, this ADR is moot).
