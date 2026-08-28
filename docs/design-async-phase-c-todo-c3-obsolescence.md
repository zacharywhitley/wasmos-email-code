# Phase C — TODO(C3+) obsolescence audit (batch 39)

Small bounded scout+implement arc.

## §1 Goal + cross-reference

Batch 35 (`docs/design-async-phase-c-status-review-batch-35.md`) §8 follow-up 4
flagged:

> "Two `TODO(C3+)` comments at `src/emit/transpile.rs:1575,3260` (predating
> Phase C; possibly obsolete)."

and §11 restated:

> "The two `TODO(C3+)` comments at `src/emit/transpile.rs:1575,3260` predate
> the current session and mark AsyncIntrinsic emission wiring that Phase C
> actively bypassed via `_bridgeEndpoint` + `_scheduler.*` dispatch. They
> may be dead notes rather than open work — recommend a scout arc before
> deletion."

This memo is that scout+implement arc. It audits every `TODO(C3+)` tag in
`src/emit/transpile.rs`, classifies each as OBSOLETE / STILL-OPEN /
REWORD, and applies the corresponding surgical edit.

Scope: `TODO(C3+)` tags in `src/emit/transpile.rs` only. Runtime
(`src/marshal.rs`), catalog artifacts (batches 27-34), witness memos
(batch 26), and prior close-out memos (batches 35-38) are OUT OF SCOPE.

## §2 Site 1 audit — line 1575 (canonical-section recording arm)

**Location.** `src/emit/transpile.rs:1575`, inside the block-comment
banner above the P3-intrinsic `entry @ (…)` match arm at ~line 1577.

**Original ask.** "wire AsyncIntrinsic emission." Predates Phase C; landed
at the C2 Step 2 commit (`fb06eaf`) that first introduced
`CanonFunctionWiring::AsyncIntrinsic`. At that point the recording site
knew the kind + options but no downstream consumer existed — the wire
funcs were dead-lettered.

**What Phase C landed.** C6b
(`docs/design-async-phase-c6b-intrinsics-wiring.md`) explicitly wired
this in two edits:

1. Widened `CoreFuncProv` with a new `AsyncIntrinsic { kind, options }`
   variant, and switched the recording site to push it (rather than the
   opaque `CoreFuncProv::Other`).
2. Added a `CoreFuncProv::AsyncIntrinsic { kind, options: _ }` arm in
   `resolve_core_func_ref` (`src/emit/transpile.rs:6611`) that calls
   `emit_async_intrinsic_dispatch(kind, prim_g, wiring, scope_path)` —
   the actual per-intrinsic dispatch emitter, further refined across
   C6d/C6e/C6g/C6h/C6i/C6j/C6k/C6l for payloads, error-context, cross-
   memory, handle translation, and multi-instance handle translation.

The TODO's ask — "wire AsyncIntrinsic emission" — is fully satisfied by
the C6b/C6d/… chain. The comment banner around the match arm still
correctly describes the RECORDING semantics ("Each variant mints one
new core func into this scope's core-func space. We record the freshly-
allocated core-func index alongside the intrinsic kind so future C3+
consumers can dispatch."), but the concluding "TODO(C3+): wire
AsyncIntrinsic emission." clause is stale.

**Verdict.** OBSOLETE. Delete the `TODO(C3+): wire AsyncIntrinsic
emission.` clause; refine the surrounding narrative so it reads as the
recording contract that the C6b+ dispatcher consumes.

## §3 Site 2 audit — line 3260 (`map_async_intrinsic` doc comment)

**Location.** `src/emit/transpile.rs:3260`, doc comment on
`fn map_async_intrinsic(entry: CanonicalFunction) -> (AsyncIntrinsicKind,
CanonOptions)`.

**Original ask.** "wire AsyncIntrinsic emission." Same C2-era note as
site 1, from the same commit; the doc comment asserts "The mapping is
inert at C2 — no consumer yet."

**What Phase C landed.** Same C6b wiring as site 1. `map_async_intrinsic`
is now called from the recording site at line 1611 and its output flows
directly into `CoreFuncProv::AsyncIntrinsic` + `CanonFunctionWiring::
AsyncIntrinsic`, both of which are consumed downstream (`resolve_core_
func_ref` at 6611; `emit_async_intrinsic_dispatch` at 7154+). The
"inert at C2 — no consumer yet" claim is factually wrong today.

**Verdict.** REWORD. The function is still worth documenting (the
mapping contract is real — P3-only, non-P3 hits `unreachable!()`), but
the "inert / no consumer / TODO(C3+): wire" sentence is stale. Replace
with a pointer to the actual consumer chain.

## §4 Site 3 audit — line 3384 (`read_canon_options` — CoreType/Gc)

**Location.** `src/emit/transpile.rs:3384`, comment inside
`read_canon_options` above the no-op arm for `CanonicalOption::
CoreType(_) | CanonicalOption::Gc`.

**Original ask.** "revisit when the downstream lanes need them." These
two wasmparser variants (added when tracking the P3 CoreType tag and
GC-proposal options) are currently no-ops — the emitter has no consumer
for them.

**What Phase C landed.** Nothing. Grep across `src/` and `tests/`
confirms `CanonicalOption::CoreType` and `CanonicalOption::Gc` have no
consumers other than this no-op arm; the derived `CanonOptions` struct
carries no CoreType-tag or GC field. Phase C6b's wiring was
intrinsic-shape-only, not options-widening; no downstream lane exists
to justify populating a CoreType/Gc field on `CanonOptions`.

**Verdict.** STILL OPEN. The TODO is genuinely awaiting a downstream
lane that needs the CoreType tag or GC-canon-option to reach the
emitter. Leave in place unchanged.

Note: this third site was NOT enumerated by batch 35 §8 follow-up 4
(which cited only lines 1575 and 3260). It is nonetheless in scope for
a `TODO(C3+)` obsolescence audit, so it is triaged here — see §7
Anything unexpected in the parent report.

## §5 Recommended actions

| Site | Line | Verdict     | Action                                                |
| ---- | ---- | ----------- | ----------------------------------------------------- |
| 1    | 1575 | OBSOLETE    | Delete `TODO(C3+): wire AsyncIntrinsic emission.` clause; keep the narrative context. |
| 2    | 3260 | REWORD      | Replace the "inert at C2 — no consumer yet. TODO(C3+): wire AsyncIntrinsic emission." sentence with a pointer to `emit_async_intrinsic_dispatch`. |
| 3    | 3384 | STILL OPEN  | No edit — genuinely open pending a downstream lane.    |

No code is deleted (no dead function, no dead branch); the edits are
comment-only. `read_canon_options` and `map_async_intrinsic` both remain
called from the recording site.

## §6 Zero-snapshot-delta expectation

Comment-only edits to `src/emit/transpile.rs`. No emitted-JS text
changes, no `CanonOptions` / `CoreFuncProv` struct changes, no witness
churn. Snapshot delta MUST be 0/0.

## §7 Acceptance criteria

- `rg 'TODO\(C3\+?\)' src/emit/transpile.rs` returns exactly one hit
  (site 3, line ~3384 post-edit), down from three.
- `cargo build` clean, no new warnings.
- `cargo test` 434/0/0 unchanged (zero snapshot delta).
- No churn in `docs/` other than this memo.
- No changes to `src/marshal.rs`.
- No changes to batch-26/27/28/29/30/31/32/33/34 catalog artifacts or
  batch-35/36/37/38 close-out memos.
- No commits pushed; branch `chore/todo-c3-obsolescence` remains local.
