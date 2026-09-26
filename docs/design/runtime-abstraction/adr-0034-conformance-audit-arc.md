# ADR-0034 conformance-suite audit arc — roadmap §D1 (2026-09-26)

**Scope:** `roadmap-post-second-adapter.md` §D1. Half-day sweep
across `runtime/conformance/src/checks/*.rs` — audit which checks
should accept both `MissingImport` and `CapabilityUnavailable` per
ADR-0034 (adapter capability-taxonomy), and extend where needed.

**Rationale:** ADR-0034 ratified a taxonomy convention on
2026-09-26: adapters that do not wire a capability at all SHOULD
prefer `CapabilityUnavailable` at construction time over
`MissingImport` at call time. The immediate landing extended one
conformance check (`invocation.call_wasi_command_on_empty_guest_missing_import`,
`1ac676714`) to dual-accept both variants. The ADR "Consequences"
section explicitly flagged the rest of the conformance suite as
needing an audit for the same drift shape.

Without this audit, a future adapter that legitimately answers
"adapter doesn't wire call_export" with `CapabilityUnavailable`
would spuriously fail a MissingImport-strict conformance check —
even though the answer is architecturally correct per ADR-0034.

## Audit findings

Two checks in `runtime/conformance/src/checks/invocation.rs`
pattern-match strictly on `MissingImport` where an adapter could
legitimately answer with `CapabilityUnavailable`:

1. **`call_export_missing_name_yields_missing_import`** (line 131):
   dynamic call on an already-instantiated component with a
   nonexistent export name. The outer `instantiate_add` succeeded,
   so the adapter DID wire instantiation — but a future stub-
   adapter could ship instantiate + refuse call_export separately.

2. **`call_function_missing_name_yields_missing_import`** (line 453):
   same shape at the core-module path. Outer `instantiate_module`
   already skips on CapabilityUnavailable; the call_function branch
   did not.

Both are now dual-accept: `MissingImport | CapabilityUnavailable
=> Outcome::Passed`, with an updated diagnostic naming both
variants.

## Checks confirmed already ADR-conformant (no change needed)

- `invocation.call_wasi_command_on_empty_guest_missing_import` —
  dual-accepts (the ADR reference case, closed `1ac676714`).
- `compilation.malformed_bytes_yield_compilation_error` — CU →
  Skipped, correct because malformed-bytes validation inherently
  needs CM support.
- `compilation.precompiled_cross_runtime_rejected` — CU → Skipped.
- `limits.execution_deadline_traps_infinite_spin` — guarded by a
  capability-declaration prerequisite check on
  `WASMOS_EPOCH_INTERRUPTION`, so adapters without deadline
  enforcement are Skipped upstream.
- `preemption.*` — every check guards on the
  `wasmos:cooperative-preemption` capability declaration first.
- `shared_memory.*` — every check guards on the
  `wasmos:shared-memory` capability declaration first, plus
  additional CU → Skipped branches on `instantiate_module` /
  `compile_module`.

## Not in scope

- **Positive-path checks that expect `Ok`** after successful
  compile+instantiate — any `Err` there is a genuine bug in an
  adapter that DID declare support, so the strict-Failed pattern
  is correct.
- **Trap taxonomy** (Trap vs Internal in `limits.rs:246-247`) —
  the ADR is about capability-declaration variants, not trap
  disposition. Trap surfacing is its own convention (documented in
  the deadline check itself).
- **Changing check names** — the existing check names include
  "yields_missing_import" which now reads slightly less
  literally, but renaming would touch every ledger/report row
  that references them. Left in place; the doc-comments now
  explain the dual-accept.

## Slices

- **Slice 0 (this doc)** — audit findings + rationale.
- **Slice 1 (this arc's only code slice)** — the two dual-accept
  edits + doc-comment updates + updated diagnostic strings.

## Verification

- `cargo check -p wasmos-runtime-conformance` → clean.
- No new tests: the edits relax an existing acceptance criterion
  in a way that no current adapter exercises (all three shipping
  adapters return MissingImport for these cases). Verification is
  by future observation: when a stub-shape adapter surfaces, these
  checks will accept its CapabilityUnavailable answer instead of
  spuriously failing.

## Cross-references

- Post-second-adapter roadmap: `roadmap-post-second-adapter.md` §D1
- ADR-0034: `docs/adr/ADR-0034-adapter-capability-taxonomy.md`
- Precedent: `1ac676714` (the wasi-command check dual-accept).
