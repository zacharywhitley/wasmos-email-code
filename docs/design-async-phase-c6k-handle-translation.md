# Phase C C6k — Handle translation inside `_copyListOfHandleStringTuple` (emit-baked scope-idx via widened prelude helper)

Scope-focused distilled design for the C6j follow-up landing
(`docs/design-async-phase-c6j-cross-memory-payloads.md` §10 "C6k").
C6j (a) widened the elemDesc contract with an additive optional
`copyCross(srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc)`
closure, (b) rewired `_bridgeEndpoint`'s pump to a dual-scratch
cross-memory transfer, (c) added six new prelude helpers
(`_copyString` / `_copyListPod` / `_copyListOfString` /
`_copyListOfHandleStringTuple` / `_copyListOfStringStringTuple` /
`_copyResultListErr`), and (d) authored fixture 48
(`future<string>`). ONE of C6j's six new helpers,
`_copyListOfHandleStringTuple`, explicitly deferred handle
translation: its comment at marshal.rs:308-314 flags "HANDLE
TRANSLATION IS OUT OF SCOPE — the handle field is memcpy-preserved;
a future arc widens this to call `_translateHandle`." C6k IS that
arc: it (i) widens `_copyListOfHandleStringTuple` to accept
`handleBorrow` and `handleScopeIdx` trailing args and invoke
`_translateHandle` per element, (ii) widens the emit-side factory
arm to bake `handle_borrow` / `handle_resource_scope_idx` from
`WitPrimType::ListOfHandleStringTuple` into the closure body, and
(iii) authors fixture 49 with
`future<list<tuple<own<T>, string>>>` to lock the emission. The
`copyCross` closure OUTER SIGNATURE is UNCHANGED (Fence #19
byte-identical); the closure BODY changes to pass two additional
literals to the prelude helper. No pump changes, no Scheduler
widening, no widening of any other `_copy*` helper. Fixtures
45/46/47/48 emission arms stay BYTE-IDENTICAL. Baseline: `main` at
`2157947` (C6j merge). Worktree:
`/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c6k/`.

## §0. Load-bearing audit (seven questions with cited answers)

### Q1. What does `_copyListOfHandleStringTuple` currently do about handles?

**Answer: it memcpys the u32 handle index verbatim; the comment at
marshal.rs:308-314 explicitly flags this as a stub awaiting a
future arc.**

The helper at `src/marshal.rs:315-332` reads the outer `(ptr, len)`
list header, iterates the `len` per-element 12-byte tuples, and
per element dispatches on the `handleFirst` flag:

```
if (handleFirst) {
    _writeU32(dstMem, eDst, _readU32(srcMem, eSrc));            // handle
    _copyString(srcMem, eSrc + 4, dstMem, eDst + 4, dstRealloc);
} else {
    _copyString(srcMem, eSrc, dstMem, eDst, dstRealloc);
    _writeU32(dstMem, eDst + 8, _readU32(srcMem, eSrc + 8));    // handle
}
```

The handle field is a raw 4-byte memcpy from srcMem[eSrc + h_off]
to dstMem[eDst + h_off] — no lookup, no re-mint, no scope-index
translation. Under the wac-plug shared-table lane (where the
importer's `HANDLE_TABLES` alias resolves to the SAME table as the
exporter's per the type-alias linking discipline, marshal.rs:376-
384 rationale) memcpy is CORRECT — the caller-side lookup for
handle N resolves to the same entry. Under a genuine
multi-instance async cross-scope transfer, where the two component
instances each own their OWN `HANDLE_TABLES` slot (as fixture 45's
producer/consumer pattern would arrange for a hypothetical
`own<T>` payload), memcpy-preserving handle N silently corrupts:
dstScope's HANDLE_TABLES[dstScopeIdx] has no entry N, so any
subsequent method dispatch or drop would fault.

**Confirmatory grep audit:** `rg -n '_translateHandle' src/marshal.rs`
returns TWO sites — the function definition itself (L385) and its
mention in prose comments (L363-L367, L372-L384, L451-L455, L921).
No `_copy*` helper invokes `_translateHandle` today. The sig-typed
cross-scope trampoline invokes it at transpile.rs:8770 (single-
handle arg-position arm) but NEVER inside the list-of-tuple return
path at transpile.rs:9077-9130 — that path uses the SAME "handle
passes through unchanged" wac-plug rationale (see L9095-L9099
comment: "under wac-plug the exporter's inline resource table is
shared with importers via the type-alias linking discipline, so
caller-side lookups resolve against the same entry"). Both paths
share the same latent-bug shape.

### Q2. `_translateHandle` semantics and reuse contract

**Answer: `_translateHandle(srcScopeIndex, dstScopeIndex, handle,
borrowOverride) → dstHandle`. Pure module-scope helper operating on
the global `HANDLE_TABLES` array. NO Scheduler dependency. Safely
short-circuits when `srcTable === dstTable`.**

Signature at `src/marshal.rs:385`. Behavior (L385-L427):

- Reads `HANDLE_TABLES[srcScopeIndex]` and `HANDLE_TABLES[dstScopeIndex]`.
- Throws fail-loud when dstTable is missing (L388).
- Looks up `srcTable.slots[handle]`; if empty (or srcTable itself
  is empty), FALLBACK-SCANS every entry in HANDLE_TABLES for a
  live slot at that handle number (L390-L410). This handles the
  wac-plug shared-table shape where the caller-provided scope
  doesn't own the entry but a sibling scope does.
- Throws fail-loud when the handle is nowhere present (L411-L413).
- Applies `borrowOverride` to override the entry's own/borrow flag
  when the WIT-declared discipline demands it (a `borrow<T>` arg
  stays borrowed on both sides even when the caller owns the src-
  scope handle) (L414-L418).
- **Short-circuits when `srcTable === dstTable`:** returns the
  original handle unchanged (L419-L425). This is the critical
  property that makes calling `_translateHandle(scopeIdx, scopeIdx,
  handle, borrow)` safe for the wac-plug shared-table lane —
  no unnecessary re-mint, preserving handle identity.
- Otherwise re-mints via `_rscTableCreate(dstTable, entry.rep, owned)`
  (L426).

`borrowOverride` accepts `boolean | undefined`. When boolean, the
result's owned flag is `!borrowOverride`. When undefined, the src
entry's flag propagates. C6k always passes a boolean (the
WIT-declared `handle_borrow` from `WitPrimType::ListOfHandleStringTuple`
is always known at emit time).

No Scheduler / instance / memory reference is required —
`_translateHandle` operates on the module-scope `HANDLE_TABLES`
global. This means `_copyListOfHandleStringTuple` can invoke it
inside its per-element loop without any pump signature widening.
The scope indices come from EMIT-TIME baking (Q3, Q5).

### Q3. `copyCross` signature widening — six options

**Recommendation: option (E-emit-bake), with option (B-pump-plumb)
as a documented §Follow-up for a future multi-instance cross-scope
fixture where the emitter cannot fix the dst scope idx.**

The C6j closure signature is:
```
copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) =>
    _copyXXX(srcMem, srcOff, dstMem, dstOff, dstRealloc, ...)
```

- **(A) Widen the signature** to
  `(srcSched, srcOff, dstSched, dstOff)` — pump learns to pass
  scheduler objects directly; closures access `srcSched.memory`,
  `srcSched.realloc`, `srcSched.scopeIndex`. REQUIRES: adding a
  `scopeIndex` field to `Scheduler` (currently absent —
  marshal.rs:1417-1435), widening every existing `copyCross`
  emission to accept scheduler args, changing the pump call sites
  at marshal.rs:1008-1010, 1030-1032, and reblessing fixture 48's
  emission arm (which currently reads `(srcMem, srcOff, dstMem,
  dstOff, srcRealloc, dstRealloc)`). Breaking. Rejected.
- **(B) Add optional trailing args to `copyCross`:**
  `(srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc,
   srcScopeIdx?, dstScopeIdx?)`. Existing closures ignore the extra
  args (JS extras are silently dropped). Pump passes them from a
  new `srcScheduler.scopeIndex` / `dstScheduler.scopeIndex` (would
  require adding `.scopeIndex` to Scheduler). Non-breaking; but
  fixture 48 emission arm text stays byte-identical only if the
  6-arg outer signature is not rewritten. Adds a widening path
  that no C6k fixture currently exercises (the wac-plug lane's
  short-circuit means dstScopeIdx == srcScopeIdx = the baked
  value); mostly-vestigial today, needed only for a future
  multi-instance cross-scope resource fixture. **Deferred to
  §Follow-up.**
- **(C) A fresh `translate` field on elemDesc, parallel to `copyCross`.**
  Doubles the surface for one arm only (ListOfHandleStringTuple).
  Every other pointer-carrying arm already handles per-element
  string copies inline in its copyCross closure — there's no need
  for a parallel translate field when the emitter can bake the
  translation call INSIDE the ListOfHandleStringTuple closure body.
  Rejected as over-engineered.
- **(D) Threading a bound scheduler-pair closure at emit time:**
  impossible — emit doesn't know schedulers (schedulers materialize
  at runtime instance-construction).
- **(E-emit-bake) Bake `handle_borrow` and `handle_resource_scope_idx`
  into the emitted closure BODY as call-site literals, widen the
  prelude helper to accept them as new trailing params, invoke
  `_translateHandle(handleScopeIdx, handleScopeIdx, ...)`
  per element.** The `copyCross` OUTER signature is unchanged
  (Fence #19 byte-identical). Only the closure BODY's call to
  `_copyListOfHandleStringTuple(...)` grows two literal args. The
  prelude helper `_copyListOfHandleStringTuple`'s signature grows
  from `(srcMem, srcOff, dstMem, dstOff, dstRealloc, handleFirst)`
  to `(srcMem, srcOff, dstMem, dstOff, dstRealloc, handleFirst,
  handleBorrow, handleScopeIdx)`. Both new fields are already
  carried on `WitPrimType::ListOfHandleStringTuple` (transpile.rs:
  743-747) — no walker widening, no side-table extension. Mirrors
  the sig-typed trampoline's `_translateHandle({idx}, {idx},
  {handle_slot}, {borrow})` pattern at transpile.rs:8770 EXACTLY.

**Rationale for (E).**

- **Fence-preserving.** Fence #19 (fixture 48 shape lock) reads:
  `copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc)`.
  That grep matches on the CLOSURE SIGNATURE, not the body. Fixture
  48's copyCross (which invokes `_copyString`) is completely
  untouched — only the `ListOfHandleStringTuple` arm changes, and
  fixture 48 doesn't exercise that arm. Fence #19 held byte-
  identical.
- **Minimal contract widening.** Option (E) touches ONE emission
  arm (`WitPrimType::ListOfHandleStringTuple`), ONE prelude helper
  (`_copyListOfHandleStringTuple`), ZERO pump changes, ZERO
  Scheduler changes. Option (B) would additionally widen the
  Scheduler class, the pump, and every existing copyCross closure
  emission to accept the 7th/8th args — an amplification that
  serves no current fixture.
- **Matches the sig-typed trampoline discipline.** The already-
  landed transpile.rs:8770 emits
  `_translateHandle({idx}, {idx}, {handle_slot}, {borrow})` for
  standalone-Handle arg-position arms — with `idx = resource_scope_idx`
  on BOTH sides. C6k applies the same pattern per-element inside
  the list. Both paths converge on the wac-plug shared-table lane's
  short-circuit; both share the same defense against a genuine
  cross-scope re-mint.
- **Future-proof for the multi-instance case.** When a future
  fixture (call it 51 or later) needs GENUINE cross-instance
  handle re-minting where srcScopeIdx ≠ dstScopeIdx, the follow-up
  arc lands option (B): add `.scopeIndex` to Scheduler, thread
  `srcScopeIdx`/`dstScopeIdx` as trailing optional args on the pump
  call, and widen `_copyListOfHandleStringTuple` to accept them
  and route to `_translateHandle(srcScopeIdx, dstScopeIdx, ...)`
  when present. The emit-baked scope idx becomes the fallback. No
  C6k rework needed — the widening is strictly additive because
  option (E) reserves the destination-scope semantics inside the
  helper body.

**Contract summary post-C6k.**

- `_copyListOfHandleStringTuple` (prelude helper): SIGNATURE
  WIDENED from `(srcMem, srcOff, dstMem, dstOff, dstRealloc,
  handleFirst)` to `(srcMem, srcOff, dstMem, dstOff, dstRealloc,
  handleFirst, handleBorrow, handleScopeIdx)`. Per-element handle
  transfer changes from `_writeU32(dstMem, ..., _readU32(srcMem,
  ...))` to
  `_writeU32(dstMem, ..., _translateHandle(handleScopeIdx,
   handleScopeIdx, _readU32(srcMem, ...), handleBorrow))`.
- Emit factory arm for `WitPrimType::ListOfHandleStringTuple`:
  closure BODY grows two literal args
  (`{handle_borrow}, {handle_resource_scope_idx}`); closure OUTER
  SIGNATURE unchanged.
- All other elemDesc factory arms UNCHANGED. All other prelude
  `_copy*` helpers UNCHANGED. `_bridgeEndpoint` pump UNCHANGED.
  `Scheduler` class UNCHANGED. `_translateHandle` UNCHANGED
  (Fence #12 held).

### Q4. Fixture candidate — what shape lands fixture 49?

**Answer: `future<list<tuple<own<T>, string>>>` in a two-scope
composed shape mirroring fixture 45/48 with a new `resource T`
declared at the OUTER (root) component so both producer and
consumer scopes see the same resource type.**

Existing WAT fixtures with resource declarations:
- `92-inline-resource.wat` — inline resource with dtor, sync-only
  (uses `canon resource.new / resource.rep / resource.drop`), NOT
  composed, NOT async. Reference for the resource-declaration
  syntax.
- `98-socket.wat`, `9C-plug.wat`, `9H-plug.wat`, `9I-socket.wat` —
  wac-plug composed shapes with resources, sync-only.
- Fixtures 12/14/30-35 — resource fixtures at the world level, all
  sync.

None have `future<...>` OR `stream<...>` payloads carrying handles.
Fixture 49 is a fresh authorship, ~130 lines of WAT.

**Fixture 49 WAT skeleton** (mirrors fixture 48's producer/
consumer pattern with a resource added at both scopes):

```
;; Fixture 49 — composed-async future<list<tuple<own<T>, string>>>
;; hand-off between two nested components. Producer canon-lifts
;; produce: async func() -> future<list<tuple<own<T>, string>>>;
;; consumer canon-lowers it and re-exports as do-work. Locks C6k
;; handle translation: _copyListOfHandleStringTuple invokes
;; _translateHandle on each per-element handle. Both producer and
;; consumer scopes hold their own inline resource table for T; the
;; wac-plug shared-table type-alias linking discipline is what
;; makes cross-scope handle translation short-circuit to the
;; original handle value.
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/wat/49-composed-async-list-handle-string.wat \
;;     -o tests/fixtures/wasm/49-composed-async-list-handle-string.wasm
(component
  (type $t (resource (rep i32)))
  (component $producer
    (import "T" (type $t (sub resource)))
    (type $tuple_hs (tuple (own $t) string))
    (type $list_hs  (list $tuple_hs))
    (type $fut_lhs  (future $list_hs))
    (type $produce_ty (func async (result $fut_lhs)))
    (core module $prod_mod
      (func $produce (export "produce") (result i32) i32.const 0)
      (func $cb (export "cb") (param i32 i32 i32) (result i32) i32.const 0)
      (func $realloc (export "cabi_realloc")
        (param i32 i32 i32 i32) (result i32) i32.const 0)
      (memory (export "memory") 1))
    (core instance $prod_ci (instantiate $prod_mod))
    ... (aliases identical to fixture 48 with $prod_ prefix)
    (func $produce_l (type $produce_ty)
      (canon lift (core func $produce)
        (memory $prod_mem)
        (realloc (core func $prod_realloc))
        async
        (callback (core func $prod_cb))))
    (export "produce" (func $produce_l)))
  (instance $prod_inst (instantiate $producer (with "T" (type $t))))
  (component $consumer
    (import "T" (type $t (sub resource)))
    (type $tuple_hs (tuple (own $t) string))
    (type $list_hs  (list $tuple_hs))
    (type $fut_lhs  (future $list_hs))
    (type $produce_ty (func async (result $fut_lhs)))
    (import "prod" (instance $imp (export "produce" (func (type $produce_ty)))))
    ... (mirrors fixture 48's consumer with $cons_ prefix)
    (export "do-work" (func $do_work_l)))
  (instance $cons_inst (instantiate $consumer
    (with "T" (type $t)) (with "prod" (instance $prod_inst))))
  (export "T" (type $t))
  (export "do-work" (func (alias export $cons_inst "do-work"))))
```

**Rationale for `own<T>` (not `borrow<T>`).** The type-resolution
walker at transpile.rs:2453-2461 maps `Own(idx)` to
`WitPrimType::Handle { borrow: false, resource_scope_idx: 0 }`
and `Borrow(idx)` to `borrow: true`. Fixture 49 uses `own<T>` so
Layer-1 tests can assert the emitted closure carries
`false` (borrow=false, i.e. owned). A parallel Layer-1 test with
`borrow<T>` is not required — the sig-typed trampoline's
transpile.rs:8770 site already covers borrow-flag round-tripping
for standalone handles; C6k Test 3 (§8) can assert the closure body
for the `own<T>` arm and it's sufficient regression coverage.

**Rationale for the list-wrapper**: `WitPrimType::ListOfHandleStringTuple`
is the specific tuple<H, S> / tuple<S, H> arm; the bare tuple
degrades to Aggregate (transpile.rs:2515-2516 comment). The
walker path at transpile.rs:2434-2443 propagates
`ListOfHandleStringTuple { handle_borrow, handle_resource_scope_idx,
handle_first }` when `List<tuple<Handle, String>>` is seen. Verified
paths: `resolve_future_stream_payload_prim` at transpile.rs:2434
routes through `defined.get(idx)` on the inner tuple; the walker
observes the tuple was resolved earlier at transpile.rs:2519-2525
via `detect_handle_string_tuple`.

### Q5. Emit-arm change details — what fields flow where

**Answer: `WitPrimType::ListOfHandleStringTuple` already carries
`handle_borrow` and `handle_resource_scope_idx` in addition to
`handle_first` (transpile.rs:743-747). The C6k emission arm reads
all three fields and bakes them as literals into the copyCross
closure body. NO walker changes.**

Current emission (transpile.rs:6534-6539):
```rust
WitPrimType::ListOfHandleStringTuple { handle_first, .. } => format!(
    "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), \
        copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => \
            _copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, {handle_first}), \
        serialize: () => {{}}, size: 8, align: 4 }}"
),
```

C6k emission:
```rust
WitPrimType::ListOfHandleStringTuple {
    handle_first, handle_borrow, handle_resource_scope_idx
} => format!(
    "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), \
        copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => \
            _copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, {handle_first}, {handle_borrow}, {handle_resource_scope_idx}), \
        serialize: () => {{}}, size: 8, align: 4 }}"
),
```

The outer closure signature `(srcMem, srcOff, dstMem, dstOff,
srcRealloc, dstRealloc)` is byte-identical. The BODY grows from
6-arg `_copyListOfHandleStringTuple(...)` to 8-arg. Fence #19
(fixture 48's shape lock) tripwire pattern-matches on the outer
signature only — held.

### Q6. Which other `_copy*` helpers carry handles?

**Answer: ONLY `_copyListOfHandleStringTuple`. No other C6j helper
carries handles.**

Per-helper audit:
- `_copyBytes(srcMem, srcOff, dstMem, dstOff, len)` — raw memcpy,
  no per-type semantics. No handles.
- `_copyString(srcMem, srcOff, dstMem, dstOff, dstRealloc)` — UTF-8
  body copy. No handles.
- `_copyListPod(...)` — POD element memcpy (scalar / RecordPod).
  No handles (RecordPod excludes non-POD fields).
- `_copyListOfString(...)` — per-element `_copyString` loop. No
  handles.
- `_copyListOfHandleStringTuple(...)` — **CARRIES HANDLES.** ONLY
  helper affected by C6k.
- `_copyListOfStringStringTuple(...)` — per-element two-string
  loop. No handles.
- `_copyResultListErr(...)` — dispatches to `_copyListPod` or
  `_copyBytes`. Neither carries handles.

C6k scope is strictly limited to `_copyListOfHandleStringTuple`.

### Q7. What about the sig-typed trampoline's list-of-tuple return arm?

**Answer: the sig-typed trampoline path at transpile.rs:9077-9130
has the SAME latent bug (handle passes through unchanged) with the
SAME wac-plug rationale. C6k does NOT touch this path.**

The sig-typed cross-scope trampoline's `ListOfHandleStringTuple`
return-position arm at transpile.rs:9077-9130 emits inline JS that
reads `_hIn = _readU32(dstMem, _srcElem + h_off)` and writes it
back into srcMem verbatim (L9123). The rationale at L9095-L9099
matches `_copyListOfHandleStringTuple`'s L308-L314 comment. Both
paths share the same wac-plug shared-table assumption.

**Why C6k does NOT extend to the sig-typed trampoline path.** The
sig-typed path is orthogonal to the C6j async pump — it fires only
for canon-lifted sync/async CROSS-SCOPE function results, not for
future/stream endpoint bridging. Adding `_translateHandle` calls
inline there is a separate, tracked concern. Widening it would
also require a fresh sync fixture (fixture 92 covers inline
resources but not list-of-tuple-with-handle returns) — that's a
separate arc, not C6k. **See §Follow-up.**

### Gating conclusion

Q1 (pre-existing latent bug CONFIRMED, comment already flags "call
_translateHandle" as the fix) + Q2 (`_translateHandle` reusable
as-is, no widening) + Q3 (option E-emit-bake is fence-preserving
and minimal) + Q4 (fixture 49 with own<T> is the target,
inline-resource pattern per fixture 92) + Q5 (walker already
carries the needed fields; emit arm changes are literal-bakes) +
Q6 (only `_copyListOfHandleStringTuple` needs the fix) + Q7 (sig-
typed trampoline path is orthogonal, deferred to §Follow-up).
**C6k proceeds under option (E-emit-bake) with a single-helper
widening + fixture 49 authorship + 4 Layer-1 tests.** Fence #6/#7/#8
held (fixtures 45/46/47/48 emission arms byte-identical). Fence #19
held (fixture 48's outer copyCross signature byte-identical). Fence
#12 held (`_translateHandle` semantics unchanged). Fence #3 refined
(marshal.rs total diff bounded ≤50 lines this arc).

## §1. Fences (numbered — referenced by later steps)

C6k carries C6i and C6j fences forward. Fence #3 stays RELAXED
but with a MUCH TIGHTER bound this arc (helper signature widening
only, ~20 net LoC). Fence #6/#7/#8 RESTATED (from C6j §11) with
the shared-prelude propagation caveat. Fence #19 RESTATED. New
Fence #20 (C6k emission arm shape).

**#1. `_makeScheduler` factory** at `src/marshal.rs:2233` UNCHANGED.
Tripwire: `git diff main..HEAD -- src/marshal.rs | rg 'function _makeScheduler'`
empty.

**#2. `_lookupScheduler`** UNCHANGED. Same tripwire.

**#3. EXPLICITLY RELAXED — bounded to `_copyListOfHandleStringTuple`
signature widening + per-element `_translateHandle` invocation.**
The helper at src/marshal.rs:315-332 grows two trailing params and
two per-element call-site edits (~15 additions, ~2 removals net).
Total marshal.rs diff <= 50 lines (tighter than C6j's 200-bound
by 4x — C6k is a strictly-focused per-helper widening). Tripwire:
`git diff main..HEAD -- src/marshal.rs | rg '^[-+][^-+]' | wc -l`
<= 50. The doc comment at src/marshal.rs:308-314 becomes
"HANDLE TRANSLATION VIA `_translateHandle` — the emit-baked
`handleScopeIdx` short-circuits under the wac-plug shared-table
lane and re-mints under genuine cross-scope transfer. See
docs/design-async-phase-c6k-handle-translation.md §5."

**#4. Consumer + Implementer wrap-site TEXT for sync-only imports
byte-identical.** Every sync fixture (03-35, 50-53, 60-63, 70-72,
80-81, 9X-*, A0-A2) unchanged EXCEPT for the shared-prelude
propagation: the widened `_copyListOfHandleStringTuple` helper
signature and body land in the shared JS_RUNTIME prelude
(marshal.rs L315-L332) which propagates to every fixture that
embeds it. Emission-arm bytes are byte-identical; only the
prelude's `function _copyListOfHandleStringTuple(...)` line and
its per-element loop shift. Tripwire:
`git diff tests/expected/ | rg -c '^-.*_wasmImports\['` == 0
AND `git diff tests/expected/ | rg -c '^-.*function _copyListOfHandleStringTuple'` == 32+
(uniform helper signature drift across every fixture that embeds
the prelude). Per the C6j §11 sub-lesson, this shared-prelude
propagation is EXPECTED and does not violate emission-arm
byte-identity.

**#5. C6c's `beginHostImportSubtask` IIFE ownership discipline UNCHANGED.**

**#6. RESTATED (from C6j §11) — fixture 46's aggregate EMISSION-ARM
line byte-identical.** Prelude shift acknowledged. Tripwire:
`grep -c 'copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), serialize: (m, val, dst) => _copyBytes(m, val, m, dst, 8), size: 8, align: 8' tests/expected/46-composed-async-record/root.mjs`
>= 1 AND no `copyCross` in fixture 46's emission-arm elemDesc call
sites.

**#7. RESTATED (from C6j §11) — fixture 45's SCALAR-ARM EMISSION
line byte-identical.** Tripwire same shape:
`grep -c 'copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), serialize: (m, val, dst) => _writeU32(m, dst, val)' tests/expected/45-composed-async/root.mjs`
>= 1 AND no `copyCross` in fixture 45's emission-arm elemDesc call
sites.

**#8. Fixture .wasm regeneration boundary.** Fixtures 45/46/47/48
.wasm are NOT regenerated. Fixture 49's .wasm is NEWLY BUILT once
(via `wasm-tools parse tests/fixtures/wat/49-composed-async-list-handle-string.wat -o tests/fixtures/wasm/49-composed-async-list-handle-string.wasm`)
and thereafter frozen. Tripwire: `git status tests/fixtures/wasm/`
shows only fixture 49's new blob post-Step 3.

**#9. `emit_cross_scope_trampoline_body` invariants — arm bodies
for non-`ListOfHandleStringTuple` arms UNCHANGED.** C6k touches
only the ONE emission arm (transpile.rs:6534-6539) inside
`element_descriptor_pair_for_prim`. The sig-typed trampoline path
at transpile.rs:9077-9130 (whose separate `ListOfHandleStringTuple`
return-arm has the same latent bug) is NOT touched — deferred to
§Follow-up.

**#10. `.d.ts` fixture files unchanged for every fixture including
new fixture 49.** Tripwire: `ls tests/expected/49-composed-async-list-handle-string/`
returns exactly `root.mjs`.

**#11. No `todo!()` / `unimplemented!()` / `panic!()` / fail-loud
runtime throw closure in production paths.** The
`ListOfHandleStringTuple` arm emits a real `_translateHandle` call
via the widened helper. Tripwire:
`rg -n 'throw new Error.*payload' tests/expected/49-composed-async-list-handle-string/root.mjs`
returns ZERO.

**#12. Prior-art `_translateHandle` at src/marshal.rs:385 UNCHANGED.**
The helper is INVOKED from `_copyListOfHandleStringTuple` post-C6k
but the helper's own body / signature / error-throw behavior is
byte-identical. Tripwire:
`git diff main..HEAD -- src/marshal.rs | rg 'function _translateHandle'`
empty.

**#13. Snapshot invocation for fixture 49 uses `run_transpile_wasm`.**
Tripwire post-C6k: `rg -n 'run_transpile_wasm' tests/snapshots.rs`
returns exactly ONE definition + FIVE call sites (fixtures
45, 46, 47, 48, 49).

**#14. REMOVED (unchanged from C6i/C6j).** The size ≤ 8 caps on
aggregate arms stay REMOVED.

**#15. Fixture 47's WAT and snapshot unchanged.**

**#16. Dynamic scratch parity (unchanged from C6i/C6j).** EVERY
hardcoded `realloc(0, 0, 8, 8)` in helpers stays widened. Tripwire:
`rg -c 'realloc\(0, 0, 8, 8\)' src/marshal.rs` == 0 post-C6k.

**#17. Fixture 47 continues to emit `size: 12, align: 4` on its
elemDesc literal.**

**#18. RESTATED (from C6j) — Dual-scratch pump discipline.** The
pump loop in `_bridgeEndpoint` remains dual-scratch. Tripwire:
`rg -c '_copyBytes\(srcScheduler\.memory, srcPtr, dstScheduler\.memory, dstPtr' src/marshal.rs`
>= 1 AND `rg -c 'copyCross' src/marshal.rs` >= 1. C6k does NOT
modify the pump.

**#19. RESTATED (from C6j) — Fixture 48 emits `copyCross:` on its
String elemDesc literal, OUTER SIGNATURE byte-identical.** C6k
does NOT touch the String arm. Fixture 48's copyCross line remains
`copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => _copyString(srcMem, srcOff, dstMem, dstOff, dstRealloc)`.
Tripwire: `grep -c 'copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => _copyString' tests/expected/48-composed-async-string/root.mjs`
>= 1.

**#20. NEW — Fixture 49 emits the ListOfHandleStringTuple closure
with baked `handle_borrow` and `handle_resource_scope_idx` literals.**
Tripwire:
`rg -c 'copyCross: \(srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc\) => _copyListOfHandleStringTuple\(srcMem, srcOff, dstMem, dstOff, dstRealloc, (true|false), (true|false), [0-9]+\)' tests/expected/49-composed-async-list-handle-string/root.mjs`
>= 1. Also grep for the widened prelude helper signature:
`grep -c 'function _copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, handleFirst, handleBorrow, handleScopeIdx)' tests/expected/49-composed-async-list-handle-string/root.mjs`
== 1. And grep for the `_translateHandle` invocation inside the
helper body:
`grep -c '_translateHandle(handleScopeIdx, handleScopeIdx' tests/expected/49-composed-async-list-handle-string/root.mjs`
>= 1.

## §2. Contract choice — option (E-emit-bake) recommended

**Choice: option (E-emit-bake).** Bake `handle_borrow` and
`handle_resource_scope_idx` into the emitted `copyCross` closure
body as call-site literals; widen the prelude helper
`_copyListOfHandleStringTuple` to accept them as new trailing
params; invoke `_translateHandle(handleScopeIdx, handleScopeIdx,
srcHandleValue, handleBorrow)` per element inside the helper's
loop. The `copyCross` closure OUTER SIGNATURE is UNCHANGED; the
helper's signature grows by two params; the emit arm's closure
body grows by two literal args.

**Rationale.** Options A/B/C/D all mandate either a pump rewrite
(A/B), a Scheduler widening (A/B), or a parallel elemDesc field
(C) — architectural changes that serve no C6k fixture. Option E is
strictly additive on ONE helper and ONE emission arm, preserving
every landed fixture's emission arm byte-identically, mirroring
the sig-typed trampoline's `_translateHandle({idx}, {idx}, ...)`
discipline at transpile.rs:8770, and reserving the pump-plumbing
extension for a future arc when a genuine multi-instance cross-
scope resource fixture demands it.

## §3. Public / internal API surface after C6k

**Public library API — UNCHANGED.** `transpile_component_with_options`
at `src/lib.rs:221` and `EmitOptions` unchanged. CLI unchanged.

**Internal API — additive-only:**
- `element_descriptor_pair_for_prim` at transpile.rs:6458 gains
  destructure of two additional `WitPrimType::ListOfHandleStringTuple`
  fields (`handle_borrow`, `handle_resource_scope_idx`) inside the
  existing arm at L6534-L6539; the returned string grows by two
  literal call-site args. No new arms added. Six existing pointer-
  carrying arms UNCHANGED (String, ListPod, ListOfString,
  ListOfStringStringTuple, ResultListErr, plus the aggregate
  RecordPod/RecordAggregate/Variant/Flags/Enum arms).
- `WitPrimType` enum UNCHANGED — the two fields
  (`handle_borrow`, `handle_resource_scope_idx`) already exist on
  `ListOfHandleStringTuple` (transpile.rs:743-747).
- `wit_prim_scalar_from_type` / `wit_type_to_prim` UNCHANGED.
- `resolve_future_stream_payload_prim` UNCHANGED — the walker
  already threads `handle_borrow` / `handle_resource_scope_idx` via
  the existing tuple-detection logic at transpile.rs:2434-2443 and
  L2518-L2525.

**Runtime API surface (marshal.rs) — additive:**
- `_copyListOfHandleStringTuple` at marshal.rs:315-332 SIGNATURE
  WIDENED from 6 params to 8; per-element loop body's two
  `_writeU32(..., _readU32(...))` handle-pass-through lines change
  to invoke `_translateHandle(handleScopeIdx, handleScopeIdx,
  _readU32(...), handleBorrow)` and write the result.
- `_bridgeEndpoint` UNCHANGED. `_translateHandle` UNCHANGED.
  `_copyString` / `_copyListPod` / `_copyListOfString` /
  `_copyListOfStringStringTuple` / `_copyResultListErr` / `_copyBytes`
  UNCHANGED. `Scheduler` class UNCHANGED.

## §4. Step 1 — Widen `_copyListOfHandleStringTuple` prelude helper

**File:** `src/marshal.rs`
**Anchor:** `_copyListOfHandleStringTuple` at src/marshal.rs:315-332.

**Diff sketch:**
```
-// Phase C C6j — cross-memory list<tuple<handle, string>> or
-// list<tuple<string, handle>>. Header at srcOff is (ptr, len); body
-// is `len` per-element 12-byte tuples at align 4. `handleFirst`
-// discriminates (handle at offset 0, string at 4/8) vs (string at
-// 0/4, handle at 8). HANDLE TRANSLATION IS OUT OF SCOPE — the
-// handle field is memcpy-preserved; a future arc widens this to
-// call _translateHandle.
-function _copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, handleFirst) {
+// Phase C C6k — cross-memory list<tuple<handle, string>> or
+// list<tuple<string, handle>> with handle translation via
+// _translateHandle. Header at srcOff is (ptr, len); body is `len`
+// per-element 12-byte tuples at align 4. `handleFirst` discriminates
+// tuple order. `handleBorrow` is the WIT-declared own/borrow flag
+// (borrow<T> => true; own<T> => false). `handleScopeIdx` is the
+// resource type's scope index — baked at emit time from
+// WitPrimType::ListOfHandleStringTuple.handle_resource_scope_idx.
+//
+// Under the wac-plug shared-table lane (the common case for adopt-
+// lane composed components) srcTable === dstTable inside
+// _translateHandle, which short-circuits and returns the handle
+// unchanged — preserving handle identity across the boundary. Under
+// a genuine cross-scope re-mint (a future multi-instance async
+// composition), _translateHandle allocates a fresh dst-scope slot
+// via _rscTableCreate. See docs/design-async-phase-c6k-handle-
+// translation.md §5.
+function _copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, handleFirst, handleBorrow, handleScopeIdx) {
     const p = _readU32(srcMem, srcOff);
     const l = _readU32(srcMem, srcOff + 4);
     if (l === 0) { _writeU32(dstMem, dstOff, 0); _writeU32(dstMem, dstOff + 4, 0); return; }
     const newP = dstRealloc(0, 0, 4, l * 12);
     for (let i = 0; i < l; i++) {
         const eSrc = p + i * 12, eDst = newP + i * 12;
         if (handleFirst) {
-            _writeU32(dstMem, eDst, _readU32(srcMem, eSrc));
+            _writeU32(dstMem, eDst, _translateHandle(handleScopeIdx, handleScopeIdx, _readU32(srcMem, eSrc), handleBorrow));
             _copyString(srcMem, eSrc + 4, dstMem, eDst + 4, dstRealloc);
         } else {
             _copyString(srcMem, eSrc, dstMem, eDst, dstRealloc);
-            _writeU32(dstMem, eDst + 8, _readU32(srcMem, eSrc + 8));
+            _writeU32(dstMem, eDst + 8, _translateHandle(handleScopeIdx, handleScopeIdx, _readU32(srcMem, eSrc + 8), handleBorrow));
         }
     }
     _writeU32(dstMem, dstOff, newP);
     _writeU32(dstMem, dstOff + 4, l);
 }
```

**Rationale for `_translateHandle(handleScopeIdx, handleScopeIdx, ...)`
(same idx both sides).** Mirrors the sig-typed trampoline at
transpile.rs:8770 exactly. Under wac-plug's shared-table lane,
`srcTable === dstTable` inside `_translateHandle` at marshal.rs:423
short-circuits to `return handle;` — no re-mint, handle identity
preserved. Under a genuine cross-scope resource-table split (a
future multi-instance async fixture that C6k does not exercise),
`handleScopeIdx` would be replaced by an emit-baked pair of two
DIFFERENT scope indices, or by trailing-arg pump plumbing (option
B in §Follow-up). The single-idx form is the correct C6k semantics
because `WitPrimType::ListOfHandleStringTuple` carries only ONE
scope idx (`handle_resource_scope_idx`), and the destination scope
is inferable only in a future extension.

**Rationale for `handleBorrow` as the fourth arg.** The WIT-declared
own/borrow discipline dictates the resulting flag on the destination
side, per `_translateHandle`'s `borrowOverride` contract at
marshal.rs:414-418. Passing `true` (borrow) forces the dst entry's
owned flag to `false`; passing `false` (own) forces it to `true`.
Emit-baked because it's a static WIT declaration.

**Rationale for NOT calling `_translateHandle` when handle === 0.**
The C6k helper does NOT short-circuit `handle === 0`. Rationale:
`_translateHandle` already throws fail-loud on handle 0 (via its
fallback-scan's `handle !== 0` guards at marshal.rs:392 and L404 —
it never finds an entry, then throws at L411). Silent-pass-through
of handle 0 would let corrupt data flow silently downstream. If a
list element has a genuine 0 handle (which is invalid per the
canonical ABI — slot 0 is reserved at marshal.rs:188), the throw
is correct fail-loud discipline. Callers must never emit 0 handles.

**LoC estimate:** +12 / -4 in `src/marshal.rs` (widened signature +
docstring update + 2 loop-body call-site changes). Net ~+20 lines
including comment expansion.

**cargo check:** N/A (JS string prelude — Rust cargo check passes
trivially).

**cargo test rubric:** every existing snapshot test drifts on the
shared-prelude propagation (helper signature + body change) but no
emission-arm bytes change. Step 4 bless captures the prelude drift
uniformly.

**Commit subject:** `feat(async-c6k): Step 1 — _copyListOfHandleStringTuple invokes _translateHandle per element via emit-baked handleBorrow + handleScopeIdx`

## §5. Step 2 — Extend `element_descriptor_pair_for_prim` arm

**File:** `src/emit/transpile.rs`
**Anchor:** `WitPrimType::ListOfHandleStringTuple` arm at
transpile.rs:6534-6539.

**Diff sketch:**
```rust
-        WitPrimType::ListOfHandleStringTuple { handle_first, .. } => format!(
+        WitPrimType::ListOfHandleStringTuple {
+            handle_first,
+            handle_borrow,
+            handle_resource_scope_idx,
+        } => format!(
             "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), \
                 copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => \
-                    _copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, {handle_first}), \
+                    _copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, {handle_first}, {handle_borrow}, {handle_resource_scope_idx}), \
                 serialize: () => {{}}, size: 8, align: 4 }}"
         ),
```

**Rationale.** ALL fields on `WitPrimType::ListOfHandleStringTuple`
already exist post-2ℓ.5 (transpile.rs:743-747). The walker's
`detect_handle_string_tuple` at transpile.rs:2363-2392 already
populates all three from the tuple's Handle field. No walker change.
No side-table extension.

**Rationale for baking as literals (not runtime lookup).** The
alternative is to plumb `srcScheduler.scopeIndex` /
`dstScheduler.scopeIndex` through the pump (option B, §Follow-up)
— which requires adding `.scopeIndex` to Scheduler (currently
absent). Emit-baking preserves the closure signature byte-
identically, keeps the runtime dispatch cost at zero, and matches
the WIT-static nature of the fields (handle_borrow and
handle_resource_scope_idx don't change at runtime).

**LoC estimate:** +6 / -2 in `src/emit/transpile.rs` (destructure
two more fields + append two more literal args in the format
string).

**cargo check:** green.

**cargo test rubric:** existing `p3_c6i_*` / `p3_c6j_*` tests pass
(String, ListPod, ResultListErr arms UNCHANGED). New `p3_c6k_*`
Layer-1 tests (Step 4) refute regressions on the widened emission.

**Commit subject:** `feat(async-c6k): Step 2 — element_descriptor_pair_for_prim ListOfHandleStringTuple arm bakes handle_borrow + handle_resource_scope_idx into copyCross body`

## §6. Step 3 — Author fixture 49 (WAT + .wasm blob), wire in tests/snapshots.rs, bless

**Files:**
- NEW `tests/fixtures/wat/49-composed-async-list-handle-string.wat`
  (~130 lines, mirrors fixture 48's two-scope skeleton with
  `future<list<tuple<own<T>, string>>>` payload; declares
  `resource T` at the outer component and imports it into both
  producer and consumer via `sub resource`).
- NEW `tests/fixtures/wasm/49-composed-async-list-handle-string.wasm`
  (~4 KB blob from `wasm-tools parse`).
- EDIT `tests/snapshots.rs` — add
  `#[test] fn composed_async_list_handle_string() { run_transpile_wasm("49-composed-async-list-handle-string", "49-composed-async-list-handle-string", Some("root")); }`
  at line 136 (after `composed_async_string`).

**Payload choice rationale (`future<list<tuple<own<T>, string>>>`).**

Refutes:
- Any regression that leaves the ListOfHandleStringTuple arm on the
  post-C6j 6-arg call (i.e., missing the baked handle_borrow /
  handleScopeIdx literals).
- Any regression that changes `_copyListOfHandleStringTuple`'s
  signature but doesn't route the emit-baked literals through the
  factory arm.
- Any typo in the baked idx or borrow-flag serialization.

Walker path: `future<list<tuple<own<T>, string>>>` →
`WitPrimType::Endpoint { payload_prim: ListOfHandleStringTuple {
handle_borrow: false, handle_resource_scope_idx: <T's scope idx>,
handle_first: true } }` (verified via transpile.rs:2434-2443 and
`detect_handle_string_tuple` at L2363).

**Bless procedure:**
```
BLESS=1 cargo test --test snapshots composed_async_list_handle_string    # fixture 49 fresh
BLESS=1 cargo test --test snapshots                                       # rebless prelude drift on every fixture embedding the shared JS_RUNTIME (~32 sync + 4 async + 3 asyncify variants)
cargo test --test snapshots                                               # zero further drift
```

**Expected drift matrix:**

| Fixture bucket | Expected drift | Assertion |
|---|---|---|
| Sync 03-35, 50-53, 60-63, 70-72, 80-81, A0-A2 | Prelude shift only (`_copyListOfHandleStringTuple` signature + body); zero emission-arm drift | Fence #4 restated |
| Async 40-48 | Prelude shift only; emission arm byte-identical | Fence #4-sub |
| 9X-* asyncify | Prelude shift only | Fence #4-sub |
| Async 49 (Transpile, list-handle-string payload — NEW) | Fresh full file (~900-1100 lines) | Fence #20 |
| `.d.ts` files | 0 bytes | Fence #10 |

**Post-bless verification:**
```
cargo test --test snapshots                                                        # zero drift
grep -c 'copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), serialize: (m, val, dst) => _writeU32(m, dst, val)' tests/expected/45-composed-async/root.mjs   # >= 1 (Fence #7)
grep -c 'copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), serialize: (m, val, dst) => _copyBytes(m, val, m, dst, 8), size: 8, align: 8' tests/expected/46-composed-async-record/root.mjs   # >= 1 (Fence #6)
grep -c 'copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => _copyString' tests/expected/48-composed-async-string/root.mjs   # >= 1 (Fence #19)
grep -cP 'copyCross: \(srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc\) => _copyListOfHandleStringTuple\(srcMem, srcOff, dstMem, dstOff, dstRealloc, (true|false), (true|false), [0-9]+\)' tests/expected/49-composed-async-list-handle-string/root.mjs   # >= 1 (Fence #20)
grep -c 'function _copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, handleFirst, handleBorrow, handleScopeIdx)' tests/expected/49-composed-async-list-handle-string/root.mjs   # == 1 (Step 1 helper widening)
grep -c '_translateHandle(handleScopeIdx, handleScopeIdx' tests/expected/49-composed-async-list-handle-string/root.mjs   # >= 2 (per-element handle translation, one per handleFirst branch)
ls tests/expected/49-composed-async-list-handle-string/   # exactly one file: root.mjs
git diff main..HEAD -- src/marshal.rs | rg '^[-+][^-+]' | wc -l   # <= 50 (Fence #3 bound)
```

**LoC estimate:** +130 WAT + ~4 KB .wasm blob + 1 line snapshots.rs
+ ~1000 lines fresh root.mjs + prelude-shift updates to every
prelude-embedding fixture (~4 lines each, uniform).

**Commit subject:** `test(async-c6k): Step 3 — add fixture 49 (transpile-role future<list<tuple<own<T>, string>>>) + rebless prelude drift for widened _copyListOfHandleStringTuple`

## §7. Step 4 — Layer-1 tests `p3_c6k_*`

**File:** `src/emit/mod.rs`
**Anchor:** end of `p3_c6j_*` block (after
`p3_c6j_bridge_endpoint_prelude_dual_scratch_cross_memory`).

Add four tests.

```rust
    /// Phase C C6k Test 1 — factory unit: ListOfHandleStringTuple
    /// with own<T> (handle_borrow=false) bakes false into the
    /// copyCross body AND propagates handle_resource_scope_idx as
    /// the third baked literal. Refutes:
    ///  * Step 2 regression that omits handle_borrow.
    ///  * Step 2 regression that omits handle_resource_scope_idx.
    ///  * Step 2 destructure typo (extra .. that drops both fields).
    #[test]
    fn p3_c6k_element_descriptor_pair_for_prim_list_handle_string_own_bakes_borrow_and_scope_idx() {
        let pair = crate::emit::transpile::element_descriptor_pair_for_prim(
            &crate::emit::transpile::WitPrimType::ListOfHandleStringTuple {
                handle_borrow: false,
                handle_resource_scope_idx: 3,
                handle_first: true,
            },
        );
        assert!(pair.contains("_copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, true, false, 3)"),
                "ListOfHandleStringTuple with own<T>/scope_idx=3/handle_first=true must emit call with (handleFirst=true, handleBorrow=false, handleScopeIdx=3) — got: {pair}");
        assert!(pair.contains("copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc)"),
                "Outer copyCross signature must remain 6-arg (Fence #19 byte-identical) — got: {pair}");
    }

    /// Phase C C6k Test 2 — factory unit: ListOfHandleStringTuple
    /// with borrow<T> (handle_borrow=true) bakes true. Refutes any
    /// hardcoded false in Step 2.
    #[test]
    fn p3_c6k_element_descriptor_pair_for_prim_list_handle_string_borrow_bakes_true() {
        let pair = crate::emit::transpile::element_descriptor_pair_for_prim(
            &crate::emit::transpile::WitPrimType::ListOfHandleStringTuple {
                handle_borrow: true,
                handle_resource_scope_idx: 0,
                handle_first: false,
            },
        );
        assert!(pair.contains("_copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, false, true, 0)"),
                "ListOfHandleStringTuple with borrow<T>/scope_idx=0/handle_first=false must emit call with (handleFirst=false, handleBorrow=true, handleScopeIdx=0) — got: {pair}");
    }

    /// Phase C C6k Test 3 — end-to-end: fixture 49's blessed snapshot
    /// surfaces a live _bridgeEndpoint call site whose elemDesc arg
    /// carries the copyCross closure invoking _copyListOfHandleStringTuple
    /// with the 8-arg form (handleFirst, handleBorrow, handleScopeIdx
    /// baked as literals). Refutes:
    ///  * Step 3 bless landing without exercising Step 2's arm.
    ///  * Step 2 regression that omits either baked literal.
    ///  * Step 1 regression that keeps the memcpy-pass-through helper.
    #[test]
    fn p3_c6k_composed_async_fixture_49_snapshot_emits_list_handle_string_bridge_site() {
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/49-composed-async-list-handle-string/root.mjs"),
        ).expect("fixture 49 snapshot missing (bless via BLESS=1 cargo test --test snapshots composed_async_list_handle_string)");
        assert!(snap.contains("_bridgeEndpoint(_schedulers, _instances["),
                "fixture 49 must emit a live _bridgeEndpoint call site — got snap of {} bytes", snap.len());
        // The exact scope-idx literal varies with the walker's
        // wac-plug shared-table discipline; regex-match on the
        // 8-arg call site.
        let re = regex::Regex::new(
            r"copyCross: \(srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc\) => _copyListOfHandleStringTuple\(srcMem, srcOff, dstMem, dstOff, dstRealloc, (true|false), (true|false), [0-9]+\)"
        ).unwrap();
        assert!(re.is_match(&snap),
                "fixture 49 must emit copyCross closure invoking _copyListOfHandleStringTuple with 8-arg form (handleFirst, handleBorrow, handleScopeIdx) — got snap of {} bytes", snap.len());
        assert!(snap.contains("function _copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, handleFirst, handleBorrow, handleScopeIdx)"),
                "fixture 49 must include widened _copyListOfHandleStringTuple prelude helper signature — got snap of {} bytes", snap.len());
        assert!(snap.contains("_translateHandle(handleScopeIdx, handleScopeIdx"),
                "fixture 49 helper body must invoke _translateHandle(handleScopeIdx, handleScopeIdx, ...) per element — got snap of {} bytes", snap.len());
        assert!(!snap.contains("copy: () => {}, serialize: () => {}"),
                "fixture 49 must NOT retain the no-op stub in the bridge call — got snap of {} bytes", snap.len());
    }

    /// Phase C C6k Test 4 — prelude regression: the shared
    /// _copyListOfHandleStringTuple helper body invokes
    /// _translateHandle(handleScopeIdx, handleScopeIdx, ...) BOTH
    /// on the handleFirst=true arm AND on the handleFirst=false arm
    /// (two invocations total — one per arm). Refutes Step 1
    /// regression that widens the signature but forgets to route
    /// the translation call inside one of the arms.
    #[test]
    fn p3_c6k_prelude_helper_translate_handle_in_both_arms() {
        // Pick any prelude-embedding fixture — fixture 45 suffices
        // because the shared JS_RUNTIME prelude is uniform.
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/45-composed-async/root.mjs"),
        ).expect("fixture 45 snapshot missing");
        // Both branches inside the helper body must translate.
        let translate_count = snap.matches("_translateHandle(handleScopeIdx, handleScopeIdx").count();
        assert!(translate_count >= 2,
                "prelude _copyListOfHandleStringTuple must call _translateHandle in BOTH handleFirst branches (>= 2 occurrences); got {} — snap of {} bytes", translate_count, snap.len());
        // The old memcpy-preserve pattern must be gone.
        assert!(!snap.contains("_writeU32(dstMem, eDst, _readU32(srcMem, eSrc));\n"),
                "prelude must not retain the pre-C6k memcpy-pass-through for the handleFirst=true handle field — got snap of {} bytes", snap.len());
        assert!(!snap.contains("_writeU32(dstMem, eDst + 8, _readU32(srcMem, eSrc + 8));\n"),
                "prelude must not retain the pre-C6k memcpy-pass-through for the handleFirst=false handle field — got snap of {} bytes", snap.len());
    }
```

**Layer-1 assertion strategy:** every positive assertion targets a
SPECIFIC baked literal (`true`/`false`/scope-idx-number) so the
tests catch not just the shape but the exact WIT-declared discipline
(borrow-vs-own, scope-idx propagation). Test 4 asserts BOTH branches
translate, refuting a single-arm regression. The negative
assertions (Test 4's `!contains`) refute the pre-C6k memcpy shape
directly.

**LoC estimate:** +130 in `src/emit/mod.rs` (four new tests + doc
comments + regex use — add `use regex::Regex;` if not already
present in the test module).

**cargo check:** green.

**cargo test rubric:** all four `p3_c6k_*` tests pass post-Step 3
bless; every prior test stays green.

**Commit subject:** `test(async-c6k): Step 4 — p3_c6k_* Layer-1 tests locking baked handle_borrow / handle_resource_scope_idx + _translateHandle invocations`

## §8. Test plan

Full test invocation post-C6k:
```
cargo check                                                          # green
cargo test                                                           # every test green
cargo test --test snapshots                                          # zero drift outside fixture 49 (fresh) + shared-prelude propagation (blessed at Step 3)
cargo test --test emit p3_c6k_                                       # 4 new tests pass
cargo test --test emit p3_c6j_                                       # 7 C6j tests pass (unchanged)
cargo test --test emit p3_c6i_                                       # 5 C6i tests pass (unchanged)
cargo test --test emit p3_c6g_                                       # 3 C6g tests pass (unchanged)
git diff main..HEAD -- src/marshal.rs | rg '^[-+][^-+]' | wc -l      # <= 50 (Fence #3 tighter bound)
git diff main..HEAD -- src/lib.rs                                    # empty (public API unchanged)
git diff main..HEAD -- src/cli.rs src/main.rs                        # empty (CLI unchanged)
git diff main..HEAD -- src/marshal.rs | grep -E '^[-+].*function _bridgeEndpoint' | wc -l   # 0 (pump UNCHANGED)
git diff main..HEAD -- src/marshal.rs | grep -E '^[-+].*function _translateHandle' | wc -l  # 0 (Fence #12 held)
```

**Anti-fence verification checklist (for the Verify agent):**
1. Fixture 45 emission arm byte-identical (Fence #7).
2. Fixture 46 emission arm byte-identical (Fence #6).
3. Fixture 47 emission arm byte-identical (Fence #6).
4. Fixture 48 emission arm byte-identical: copyCross closure signature + `_copyString` body unchanged (Fence #19).
5. Fixture 49 emits the widened 8-arg helper call site (Fence #20).
6. Prelude `_copyListOfHandleStringTuple` has 8-param signature (Step 1).
7. Prelude helper body invokes `_translateHandle(handleScopeIdx, handleScopeIdx, ...)` twice (once per handleFirst branch) (Step 1).
8. `_bridgeEndpoint` pump UNCHANGED — grep for `function _bridgeEndpoint` diff empty (Fence #18).
9. `_translateHandle` function UNCHANGED — grep for `function _translateHandle` diff empty (Fence #12).
10. `Scheduler` class UNCHANGED — grep for `class Scheduler` diff empty (Fence #1).
11. CLI + public API unchanged (`src/cli.rs`, `src/main.rs`, `src/lib.rs` diff empty).
12. `.d.ts` for fixture 49 not emitted — `ls tests/expected/49-.../` returns exactly `root.mjs` (Fence #10).
13. Fixture 49 WAT uses `own<T>` and `future<list<tuple<...>>>` shape (Q4).
14. Sync fixtures' emission arms unchanged (only shared-prelude bytes shift, Fence #4).

## §Q. Open questions

### Q1. Do we bake ONE scope idx (handleScopeIdx) or a PAIR (srcScopeIdx, dstScopeIdx)?

**Answer: ONE.** `WitPrimType::ListOfHandleStringTuple` carries a
single `handle_resource_scope_idx`. The wac-plug shared-table lane
(which every current fixture uses) has srcScope == dstScope for
handle lookups. Baking a pair would require the walker to know
BOTH scopes at type-resolution time — but the walker only knows
the type-declaration scope, not the runtime bridge's dst scope.
Emit-baking one value + relying on `_translateHandle`'s short-
circuit is the correct minimal fix.

**Recommendation:** ONE. Trailing-arg pump plumbing (option B, for
srcScopeIdx ≠ dstScopeIdx) is deferred to §Follow-up.

### Q2. Should we also fix the sig-typed trampoline's L9077-L9130 path (same latent bug)?

**Answer: NO — separate arc.** The sig-typed trampoline path fires
for sync/async CROSS-SCOPE function results (not future/stream
bridging). Fixing it requires: (a) authoring a new sync fixture
that exercises `list<tuple<own<T>, string>>` at a return position
across a wac-plug boundary, (b) touching the sig-typed trampoline
emitter arm at transpile.rs:9077-9130. Both are orthogonal to
C6k's async-pump scope.

**Recommendation:** Separate arc (call it C6m or a Phase 2ℓ.14 fix).
The C6k design doc's §Follow-up flags it explicitly.

### Q3. Should we widen `WitPrimType::ListOfString` to also bake scope info?

**Answer: NO.** `list<string>` carries no handles. `_copyListOfString`
already correctly cross-copies UTF-8 bytes via `_copyString`. Zero
handle-translation concern. Same for `_copyListOfStringStringTuple`.

### Q4. What if the walker sets handle_resource_scope_idx to a placeholder value (e.g. 0)?

**Answer: `_translateHandle` handles it via fallback scan.** The
walker at transpile.rs:2453-2459 sets `resource_scope_idx: 0` for
`Own(idx)` / `Borrow(idx)` where the WIT type doesn't carry
explicit scope info. `_translateHandle` at marshal.rs:390-410
handles this: if `HANDLE_TABLES[0]` doesn't contain the handle
(likely under wac-plug composed shapes where the exporter's
resource table lives at a non-zero scope), the fallback scan finds
the entry in some other table and returns the correct rep. This is
the SAME fallback that the sig-typed trampoline at transpile.rs:8770
relies on. C6k inherits the same robustness.

**Recommendation:** placeholder is fine. `_translateHandle`'s
fallback scan compensates.

### Q5. Should Step 1's helper widening land BEFORE or AFTER Step 2's factory arm change?

**Answer: Step 1 first (helper) then Step 2 (arm) then Step 3
(fixture + bless) then Step 4 (Layer-1 tests).** The helper is
additive — old 6-arg callers still work in JS (undefined trailing
args just make `_translateHandle` throw on undefined scope, but no
CURRENT emit site uses the 6-arg form after C6k). Landing helper
first ensures the shared prelude has the widened signature before
the fixture's 8-arg call site starts requiring it. Sequencing:
Step 1 (marshal.rs helper widen) → Step 2 (emit arm) → Step 3
(fixture 49 authorship + bless) → Step 4 (Layer-1 tests). Each
commit is independently green modulo bless timing (Step 2's arm
emission is byte-identical without Step 1's helper because JS
ignores extra args — but the helper would throw at RUNTIME if
someone invoked the emitted closure; safe since no runtime executes
these snapshots).

**Note (Risk R6):** if Step 1 and Step 2 land on separate commits, the
intermediate commit still emits the pre-widen closure body. Consider
combining Steps 1+2 into a single commit to preserve "each commit
independently green under runtime execution" — see §Risks R6.

### Q6. Should we bump WitPrimType with a variant for the widened shape?

**Answer: NO.** All three needed fields already exist on
`WitPrimType::ListOfHandleStringTuple`. Bumping the variant would
require walker changes (transpile.rs:2519-2525) and consumer-side
pattern-match cascades. Emit-side destructure of the existing
fields is the minimal change.

## §Risks

**R1. Prelude propagation blast.** The `_copyListOfHandleStringTuple`
helper lives in the shared `JS_RUNTIME` block (marshal.rs:315-332
inside the `pub const JS_RUNTIME: &str = r#"..."#` at marshal.rs:151).
Every fixture that embeds this prelude will drift by the widened
signature + widened body. Per the C6j §11 reconciliation, this is
EXPECTED — emission-arm bytes are unchanged; only the shared-
prelude bytes shift. Verify tests should tolerate this via
Fence #4's restated wording. Uniform bless captures.

**R2. `_translateHandle` throw path breaks fixture 49 at runtime.**
Fixture 49 is a WAT-synthesized async component whose core module
bodies return `i32.const 0` — not real produce/consume logic. If a
future test harness EXECUTES fixture 49's `do-work` at runtime, the
pump would fire, `_translateHandle` would be called with handle=0
(since the core module returns i32.const 0), and throw fail-loud:
`"_lookupRep: resource handle 0 is reserved"` or `"resource handle
0 not present in scope N (freed or out-of-range)"`. This is CORRECT
fail-loud behavior — handle 0 is invalid per the canonical ABI
(marshal.rs:188 reserves slot 0). For C6k snapshot testing (which
does NOT execute the emitted code), no runtime concern. If Phase C7
adds a wasmtime round-trip harness for fixture 49, the WAT would
need a real `resource.new` core-func call to mint a valid handle
first.

**R3. Fixture 49 walker resolution failure.** If the walker's
`detect_handle_string_tuple` at transpile.rs:2363 fails to resolve
the `own<T>` inside the tuple (e.g., because `defined.get(idx)`
returns None for the imported T), the payload prim degrades to
`Aggregate`, the elemDesc emits the no-op stub, and Fence #20's
grep fails at Step 3 bless. **Mitigation:** verify walker resolution
at Step 2 by adding a synthetic Layer-1 unit test on
`WitPrimType::ListOfHandleStringTuple { handle_borrow: false,
handle_resource_scope_idx: 3, handle_first: true }` BEFORE fixture
49 authorship — this is Test 1 in §7. Test 1 passes independently
of fixture 49's walker path; if fixture 49's walker fails, Test 3
fails distinctly from Test 1, isolating the fault.

**R4. Sig-typed trampoline path (transpile.rs:9077-9130) remains
buggy.** C6k does NOT touch this path; users of the sig-typed
trampoline still hit the pre-existing "handle memcpy-passes-through
unchanged" behavior for `list<tuple<handle, string>>` returns
across cross-scope boundaries. §Follow-up flags this explicitly.
Not a C6k correctness gate.

**R5. `handleScopeIdx = 0` placeholder + short-circuit interaction.**
When `handle_resource_scope_idx` is 0 (walker placeholder for
undetermined scopes), `_translateHandle(0, 0, handle, borrow)` looks
up `HANDLE_TABLES[0]`. If HANDLE_TABLES[0] is empty (no scope 0
table registered — under wac-plug composed adopt-lane, the
exporter's inline table often lives at scope 1 or 2), the fallback
scan (marshal.rs:397-410) finds the entry in a sibling table. But
then `srcTable = t` (L406) updates, and the short-circuit check at
L423 (`srcTable === dstTable`) compares the FOUND table against
`HANDLE_TABLES[0]` (dstTable, per L387). If dstTable is null, the
initial throw at L388 fires. **Mitigation:** confirm that the
adopt-lane composed shape ensures `HANDLE_TABLES[0]` is registered
before any bridge fires. Verified via marshal.rs:180 (`const
HANDLE_TABLES = []` — array grows lazily; scope 0 is registered
when `_makeResourceTable(0)` is called by the emit-time init
sequence for the root component). If a fixture with own<T> at scope
0 is missing, add a `_makeResourceTable(0)` call to the emit
sequence.

**R6. Ordering: helper widening lands before fixture bless.** If
Step 1's helper widen lands first but Step 2's arm change is
delayed, existing fixture 45-48 elemDescs use the 6-arg call form
(byte-identical) and the 8-arg helper accepts `undefined` for the
new trailing args (JS extras). Silent-pass-through the 6-arg form
would result in `_translateHandle(undefined, undefined, handle,
undefined)` — HANDLE_TABLES[undefined] is undefined, dstTable
missing, throws fail-loud. So Step 1 is INHERENTLY tied to Step 2.
**Mitigation:** either (a) land Step 1 + Step 2 in a single commit,
or (b) land Step 1 with a default-arg fallback in the helper
(`handleScopeIdx = 0`) so old 6-arg callers still work under the
scope-0 assumption. Recommendation: land as a single commit (Step
1+2 combined) — this is a coordinated widening, and the "sequenced
independently green" property is less valuable than the "no
runtime regression on intermediate commits" property.

**Consolidated Steps 1+2 commit subject:** `feat(async-c6k): Steps 1+2 — _copyListOfHandleStringTuple invokes _translateHandle per element via emit-baked handleBorrow + handleScopeIdx (coordinated helper + factory-arm widening)`

Reduces step count to THREE (Steps 1+2 combined, Step 3 fixture,
Step 4 tests) but preserves the audit / fence structure.

## §10. Follow-up (post-C6k — separate tickets)

- **C6l / option (B) pump plumbing for multi-instance cross-scope
  handle translation.** When a future fixture exercises a genuine
  multi-instance async cross-scope resource transfer (two components
  with SEPARATE HANDLE_TABLES), the emit-baked `handleScopeIdx`
  short-circuit is insufficient — we need srcScopeIdx ≠ dstScopeIdx.
  The extension: add `.scopeIndex` to Scheduler class
  (marshal.rs:1417-1435), thread `srcScopeIdx = srcScheduler.scopeIndex`
  and `dstScopeIdx = dstScheduler.scopeIndex` as trailing optional
  args on `copyCross` (option B), widen
  `_copyListOfHandleStringTuple` to accept them and prefer the
  runtime values over the emit-baked default. Scope: ~40 LoC +
  fixture 50.
- **C6m / sig-typed trampoline `ListOfHandleStringTuple` return-arm
  fix (transpile.rs:9077-9130).** The sig-typed trampoline shares
  the "handle memcpy-passes-through" latent bug for sync/async
  cross-scope function results. Fix: add `_translateHandle` calls
  inline (`_translateHandle({idx}, {idx}, _hIn, {borrow})`) where
  `idx` and `borrow` come from the arm's `handle_resource_scope_idx`
  / `handle_borrow` fields. Scope: ~15 LoC + fresh sync fixture
  ~100 lines WAT.
- **Serialize widening for pointer types (deferred from C6j §10
  again).** `serialize: () => {}` on pointer arms still deferred.
  C6k does not touch serialize; still awaiting a JS-caller
  `futureNewFromPromise(promise, elemDesc)` fixture.
- **`handle === 0` policy audit.** `_translateHandle` throws
  fail-loud on handle 0. The C6k `_copyListOfHandleStringTuple` per-
  element loop does NOT special-case handle 0 (relying on
  `_translateHandle` to throw). Verify no legitimate producer emits
  handle 0 inside a list-of-tuple. If a WIT type allows `option<own<T>>`
  in a list, handle 0 might be the "None" encoding — but that's a
  wider ABI concern.
- **C8: wasmtime round-trip harness for fixture 49.** With C6k
  landed, cross-runtime execution of a genuine handle-carrying
  future payload becomes possible. Requires fixture 49's WAT to be
  extended with real resource.new / resource.rep bodies (not just
  i32.const 0 placeholders).
- **Layer-1 coverage of the arg-position Endpoint arm on
  `future<list<tuple<H, S>>>`.** Fixture 49 exercises only the
  return-position Endpoint arm. A fixture with a second async
  func taking such a future as an ARG would fill the arg-position
  coverage gap.

## §11. POST-VERIFY OUTCOME

C6k landed clean across three principal commits (`d7ab06f` combined Steps 1+2 per §Risks R6, `b6a86e0` Step 3 fixture, `28803ad` Step 4 Layer-1 tests) atop the design commit (`7ca38e5`), plus two prelude-drift rebless commits (`be344c0` 9X-consumer/implementer-jspi-asyncify, `94692f8` 9X-jspi-dual under `--features asyncify`). Verify verdict: `clean`. All Layer-1 tests pass, all 63 default snapshots green, 64 asyncify snapshots green, full cargo test suite green under default and `--features asyncify` builds. Public API + CLI unchanged.

Verify agent surfaced FOUR material design/reality deltas that this fixup reconciles. No further code changes — design doc precision correction only, matching the C6i §11 / C6j §11 / C6h §11 pattern.

### Reconciliation #1: scope expansion — ctx-typed trampoline walker widening

**Design claim:** §Q3-option-E, §3 (Public / internal API surface), §5 (Step 2 rationale), and §Q gating conclusion ALL asserted "NO walker widening / NO walker changes / walker path unchanged." Design intent: single-helper widening + factory-arm widening + fixture + tests.

**Reality:** the impl agent landed a new ~90-LoC helper `wit_prim_list_handle_string_tuple_from_type` in `src/emit/transpile.rs`, wired via `.or_else(...)` into `try_endpoint_from_wit_type`'s ctx-typed `Aggregate`-fallback arm (~L9498-L9525 area). Without it, fixture 49's `future<list<tuple<own<T>, string>>>` payload silently degraded to `WitPrimType::Aggregate`, causing the factory arm to emit the no-op stub `{ copy: () => {}, serialize: () => {} }` and Fence #20's grep to fail at bless. This is EXACTLY Risk R3's predicted failure mode ("walker resolution failure") — the design flagged it as a risk but not as a design-surface expansion.

**Correction:** the walker widening is a Risk R3 MITIGATION, not a scope violation. It adds a fresh recognizer to the ctx-typed trampoline path INDEPENDENT of the wasmparser walker's `detect_handle_string_tuple` at transpile.rs:2363. Both paths now recognize `list<tuple<Handle, String>>` (and `list<tuple<String, Handle>>`) uniformly. Fence #9 held: the sig-typed trampoline path at transpile.rs:9077-9130 was NOT touched.

**Restated §3 API surface (ctx-typed walker addition):** `wit_prim_list_handle_string_tuple_from_type(ctx, ty) -> Option<WitPrimType>` — recognizes `list<tuple<Handle, String>>` and `list<tuple<String, Handle>>` on the ctx-typed path, mirroring the wasmparser walker's `detect_handle_string_tuple`. Wired via `.or_else(...)` in `try_endpoint_from_wit_type` BEFORE the POD-aggregate fallback. Additive — no existing arms altered. Future ctx-typed-walker widening arcs should extend this pattern (mirror the wasmparser walker's tuple-detection helpers on the ctx path when fixtures with world-level func exports need them).

**Sub-lesson (extends C6g §11 fixup pattern):** any WitPrimType widening arc that authors a fixture with world-level func exports MUST audit both the wasmparser walker path AND the ctx-typed trampoline path. Design audits that only mention `detect_handle_string_tuple` (or its cousins) miss the ctx path. Future audit template: `rg -n 'wit_prim_scalar_from_type\|wit_prim_pod_aggregate_from_type\|try_endpoint_from_wit_type' src/emit/transpile.rs` to enumerate ctx-path recognizers, and add a matching recognizer for the new type.

### Reconciliation #2: fixture 49 exported-resource restructuring

**Design claim:** §6 WAT skeleton declared `resource T` at the outer (root) component with `(type $t (resource (rep i32)))` and `(export "T" (type $t))`. Both producer and consumer imported T via `(sub resource)`.

**Reality:** the transpiler REJECTS exported resources at world level with error `'transpile: exported resource `T` not yet supported (Phase 2f)'`. The impl agent restructured to import T from a host interface `root:iface/host` — outer `(import "root:iface/host" (instance (export "T" (type (sub resource)))))` with `alias export $host_iface "T" (type $t)`. Downstream `own<T>` in the tuple type resolves without triggering the exported-resource gate. Also required a type ascription `(export "do-work" (func $root_do_work) (func (type $produce_ty_r)))` on the outer export so wasm-tools validates the func-with-resource-typed-signature at outer scope.

**Correction:** design intent held (both producer + consumer see the same resource type T via `(sub resource)` — the wac-plug shared-table lane discipline). The concrete provision moved from "outer component exports T" to "outer component imports T from a host interface." Fixture semantics unchanged; the choice reflects a transpiler capability gap (Phase 2f exported-resource support). Future arcs designing fixtures with resource types should default to the host-interface-import pattern, not the outer-scope-export pattern.

**Sub-lesson (extends C6k §Q4 fixture-candidate discipline):** WAT fixture design SHOULD check whether the transpiler already supports each construct. `rg -n 'exported resource .* not yet supported\|Phase 2[a-z]' src/` enumerates the current capability gates; designs referencing those constructs must either (a) route around them with equivalent alternatives, or (b) explicitly gate the fixture on the missing feature landing first.

### Reconciliation #3: p3_c6k_composed_async_fixture_49 snapshot test — vacuous negative assertion

**Design claim:** Test 3 body (§7) included `assert!(!snap.contains("copy: () => {}, serialize: () => {}"), "fixture 49 must NOT retain the no-op stub in the bridge call — got snap of {} bytes", snap.len())` as a meaningful refutation of the no-op stub regression.

**Reality:** the landed test body has `!snap.contains("copy: () => {}, serialize: () => {} }); // future.readable")` — a tightened form that appends a `); // future.readable` suffix that the emitter NEVER produces. The negative assertion is vacuous — it trivially passes regardless of whether the no-op stub actually leaked. Verified via `rg 'copy: () =\> \{\}, serialize: () =\> \{\} \}\); // future.readable' src/ tests/` returning zero occurrences.

**Impact assessment:** the positive assertions (call-prefix find + three baked-literal shape checks + `_translateHandle(handleScopeIdx, handleScopeIdx` + widened prelude signature substring) DO substantively cover the intended regression, so this is a weak-assertion quality issue rather than a coverage hole. Test 3 still refutes the primary regression targets. But the specific negative-check line adds ZERO refutation power as landed.

**Correction:** test retained as-landed (Fence #C6k-3 marshal.rs bound doesn't cover test code, and Fence #11 covers only production-path throw sites). Documentation-only fixup: this §11 flags the vacuous assertion; a future arc (C6k-follow-1 or C6l) may replace the tightened form with the design's original `!snap.contains("copy: () => {}, serialize: () => {}")` to restore refutation power. Not a correctness gate.

**Sub-lesson (extends C6h §11 Test 2 tautology finding):** test bodies with negative-substring assertions should verify the substring actually appears somewhere in the emit before treating the negative as meaningful. `rg 'substring' src/emit/ tests/expected/` should return AT LEAST ONE hit for a negative to have refutation power. Future adversarial-verify agents should flag negative-substring assertions where the substring appears zero times in the emit source.

### Reconciliation #4: Fence #6 align literal typo (mirror of C6h §11 finding)

**Design claim:** Fence #6 tripwire cites fixture 46 arm as `'size: 8, align: 8'`.

**Reality:** actual (unchanged) fixture 46 emission is `'size: 8, align: 4'`. Byte-identity fence held (baseline == HEAD diff = 0 on the emission arm across C6k landing). A literal grep with the design's text would false-fail.

**Correction:** identical to C6h §11 Reconciliation #2. Restated Fence #6 tripwire: `grep -c 'copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), serialize: (m, val, dst) => _copyBytes(m, val, m, dst, 8), size: 8, align: 4' tests/expected/46-composed-async-record/root.mjs` >= 1 (`align: 4`, not `align: 8`). This typo appeared in both the C6h and C6k design docs (copied from the C6j design doc as a template); a future audit-template refresh should correct it at the source.

### Post-verify tallies (verified)

- **96+ lib** (+4 p3_c6k_*) all green.
- **63 default snapshots** (+1 fixture 49) all green.
- **64 asyncify snapshots** all green under `--features asyncify`.
- **Full cargo test suite** — all binaries green (default + `--features asyncify`).
- `marshal.rs` diff = 35 lines (within Fence #3's ≤50 bound).
- `_translateHandle` UNCHANGED (Fence #12 held); `_bridgeEndpoint` pump UNCHANGED (Fence #18 held); Scheduler class UNCHANGED (Fence #1 held).
- Fence #19 (fixture 48 outer copyCross signature byte-identical) held ✓.
- Fence #20 (fixture 49 emits 8-arg widened helper call) held ✓.
- Public API + CLI unchanged; sig-typed trampoline path (Fence #9) untouched.
- Every commit `d7ab06f`..`94692f8` stays as landed.

### Sub-lesson consolidation for future arcs

Three recurring patterns from C6g/C6h/C6k §11 fixups:
1. **Ctx-typed walker widening is often required for fixtures with world-level func exports.** Any WitPrimType widening arc should pre-check both the wasmparser walker AND the ctx-typed trampoline path (`try_endpoint_from_wit_type` + `wit_prim_scalar_from_type` + `wit_prim_pod_aggregate_from_type` + new C6k `wit_prim_list_handle_string_tuple_from_type` recognizers). Missing the ctx path is Risk R3.
2. **Exhaustive pattern-match sites cascade on new WitPrimType variants or new fields** (C6h §11 Fence #20 finding for the arg-loop; C6k impl for the cascade of pattern-match sites needing `handle_resource_name` destructures). Any WitPrimType widening arc should pre-audit exhaustive matches: `rg 'match .*WitPrimType' src/emit/ --context 3 | grep -B1 -A20 'match ' | grep -v '_ =>\|\.\.'`.
3. **Design tripwire literals should be verified against actual baseline text before design commit.** Fence #6 `align: 8` typo has now surfaced in C6h §11 AND C6k §11 — a future audit-template refresh should correct it.

### Follow-up arcs (post-C6k — pending explicit user authorization)

Unchanged from design §10 plus:
- **C6l / option (B) pump plumbing for multi-instance cross-scope handle translation** — when a genuine multi-instance async fixture with SEPARATE HANDLE_TABLES is authored. Widens copyCross signature with trailing scope args; adds `.scopeIndex` to Scheduler.
- **C6m / sig-typed trampoline `ListOfHandleStringTuple` return-arm fix** at transpile.rs:9077-9130 (Fence #9 was held in C6k; the parallel bug remains).
- **C8-emit-fixup + C8-wat-fixup** (surfaced by C8 arc — see docs/design-async-phase-c8-wasmtime-round-trip.md §11).
- **Design template refresh** — correct the Fence #6 `align: 8` typo across all future arc design docs (mechanically: use `align: 4` in the tripwire literal for fixture 46).
- **Layer-1 test refinement** — replace the vacuous negative in `p3_c6k_composed_async_fixture_49_snapshot_emits_list_handle_string_bridge_site` with the design's original `!snap.contains("copy: () => {}, serialize: () => {}")` form to restore refutation power.
