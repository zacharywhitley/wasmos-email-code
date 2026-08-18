# wasm-cm "Wall N" glossary

**Purpose:** central index of the ad-hoc "Wall N" (and "Holdout N") labels used across the wasmcm-runtime + runtime-guest codebases. Comments and tests cite these labels dozens of times each, but no central definition exists until this file. Recommendation #2 from `docs/reviews/2026-08-15-structural-review.md`.

**Status:** SEED. Populated with reference counts + one-line summaries for the top labels; entries are pointer-driven (grep-reachable primary sites) rather than authoritative narratives. Fill in incrementally as walls are worked on.

**How to use this file:**
- When you land a fix that closes a wall, add its ADR reference and primary test file
- When you introduce a new wall label, add its row with a one-line summary + primary code site
- Entries are ordered by numeric label

## Convention

The "Wall N" label is used by wasmcm-runtime authors to mark milestones in the interpretive-runtime bring-up — each wall roughly corresponds to a class of Component Model behaviour whose complete-and-conformant handling required a bounded design push. Walls are numbered roughly by discovery order, not by dependency; sub-letters (Wall 7a, Wall 10c, Wall 28e) mark follow-ups to the parent wall.

Wall labels are **not ADRs.** ADRs live at `docs/decisions/ADR-NNN-slug.md` and record design decisions. Walls are working notes — a debugging bookmark language. When a wall's fix warrants an ADR, cross-reference both.

## Wall index

Reference counts as of 2026-08-15 (from grep across `crates/`, `hosts/`, `adapters/`, `docs/`). "Primary" links point at the earliest / most explanatory code comment; walk backward from there via `git log -S "Wall N"`.

| Wall | Refs | One-line | Primary site |
|---|---|---|---|
| Wall 1 | 5 | Full-sandwich: host-provider registration + instantiate-with-imports | `crates/wasmcm-runtime-guest/src/exports.rs::wasmcm_instantiate_with_imports_v2` |
| Wall 2 | 35 | HostCallback source variant on `RefImportSource` — Arc-retained across instantiate | `crates/wasmcm-runtime/src/lib.rs:3808` |
| Wall 3 | 15 | (needs backfill) | grep target |
| Wall 4 | 3 | (needs backfill) | grep target |
| Wall 5 | 13 | Alias projection — subset-vs-full provider ordering translation stub | grep target |
| Wall 6 | 12 | (needs backfill) | grep target |
| Wall 7 | 23 | Lift-to-lower adapter synthesizer (canon-lift → canon-lower chain) | `crates/wasmcm-runtime/src/lib.rs:5359` |
| Wall 7a | 15 | Extern-type Type imports treated as identity-only (girder-handover Layer 1) | ADR-0026 F.6e Layer 1 — see wasmos `docs/adr/ADR-0026-capability-translation.md` |
| Wall 7b | 10 | Wall 7 sibling — differential-shape handling in the same synth path | grep target |
| Wall 8 | 34 | Alias-chase resolver — cross-scope Ref rewriting via synthetic type sidecar | `crates/wasmcm-runtime/src/lib.rs:586` (Layer 3, girder-handover fix at commit `8c31dd0`); see `docs/reviews/2026-08-15-structural-review.md` §Provenance |
| Wall 9 | 13 | (needs backfill) | grep target |
| Wall 10 / 10a / 10b / 10c | 9 / 7 / 6 | Per-func projection out of instance-typed exports; alias projection variants | `crates/wasmcm-runtime/src/lib.rs:4001` |
| Wall 11 | 71 | Provider-side ordering translation — subset-local `func_slot` → FULL provider dispatch index | `crates/wasmcm-runtime/src/lib.rs:2862` |
| Wall 11a / 11b | 2 / — | Wall 11 follow-up variants | grep target |
| Wall 12 | 17 | Nested-component shim-registry sharing (composition wall) | `crates/wasmcm-runtime/tests/wall12_nested_shim_registry_sharing.rs` |
| Wall 13 | 2 | (needs backfill) | grep target |
| Wall 15 | 21 | (needs backfill) | grep target |
| Wall 17 | 12 | (needs backfill) | grep target |
| Wall 18 | 2 | (needs backfill) | grep target |
| Wall 20 | 13 | `own<T>` lower through the HostCallback trampoline; wac-composed adopt-mode | `crates/wasmcm-runtime/src/lib.rs:19796` |
| Wall 21 | 3 | (needs backfill) | grep target |
| Wall 22 | 4 | (needs backfill) | grep target |
| Wall 26 | 5 | (needs backfill) | grep target |
| Wall 27 | 65 | JSPI re-entry safety — `MAY_ENTER` guard, dispatch-scratch discipline | `crates/wasmcm-runtime/src/lib.rs:6054`; `docs/per-crossing-overhead-investigation.md` §6.3 |
| Wall 27b | (varies) | Two-tier dispatch — suspending vs sync host-calls | ADR-017 (`docs/decisions/ADR-017-trampoline-inline-per-import-seam.md`) |
| Wall 28 | 6 | Scratch save/restore for concurrent JSPI stacks | `crates/wasmcm-runtime-guest/src/allocator.rs::scratch_get_active` |
| Wall 28b | 8 | Per-fiber heap-backed scratch regions | commit `b70b968` (rebased to main as part of the Wall 28 cherry-pick) |
| Wall 28d | 2 | Pre-reserve mutation-sensitive Vec capacity | commit `52032b3` |
| Wall 28e | 10 | Diag trace ring for concurrent-JSPI investigation | `crates/wasmcm-runtime-guest/src/diag.rs`, commit `216a957` |

## Holdout N

"Holdout N" (holdout-1, holdout-3, holdout-3.5) is a parallel labelling used in the `mint_host_callback_handle_*` family for memory-mode / retptr trampoline follow-ups.

| Holdout | Summary | Primary site |
|---|---|---|
| Holdout-1 | Async CM scoping (initial async-lift bring-up) | `docs/holdout-1-async-cm-scoping.md` |
| Holdout-3 | Memory-mode follow-up: canon-lower trampoline needs guest-memory + realloc access at dispatch time | `crates/wasmcm-runtime/src/lib.rs::mint_host_callback_handle_with_local::memory_ctx` |
| Holdout-3.5 | Attach-memory context on HostCallback source variant | `crates/wasmcm-runtime-guest/src/runtime_state.rs::HostProviderEntry::memory` |

## Cross-repo Wall notes

wasmos ADR-0026 (`~/git/wasmos/docs/adr/ADR-0026-capability-translation.md`) references two of the above walls directly:
- **Wall 7a** — closed by girder-handover Layer 1 (extern-type Type imports)
- **Wall 8** — closed by girder-handover Layer 3 (mint_synthetic in alias-chase; commits `b16b10d`/`8c31dd0`)

When a wall's fix is driven by a downstream repo's ADR, cross-link both here (this table) and in the downstream ADR.

## Maintenance

If you're landing a fix that closes a wall:
1. Add the wall's ADR reference to its row
2. Point at the primary test file that pins the fix
3. If the wall is now closed, add `**CLOSED @ <commit>**` after the one-line summary

If you're introducing a new wall label:
1. Pick the next number (check `git log --grep="Wall N"` for the current top)
2. Add a row here with a one-line summary + primary code comment location
3. If the wall spans multiple files, list the primary + point at further sites via `git grep`
