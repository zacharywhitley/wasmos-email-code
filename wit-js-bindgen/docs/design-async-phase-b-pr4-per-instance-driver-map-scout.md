# Phase B PR 4 — per-instance driver map (`_drivers[i]`) scout (batch 63)

Scout arc — no source edit, no test, no fixture, no snapshot change.
This memo bounds the implement arc for lifting the bail at
`src/emit/transpile.rs:5484-5501` so that transpile can emit
`--async-imports` bindings for multi-instance components
(`Instantiate` count > 1).

Baseline: `main` at `b0c43f3` (verified via `git log -1 --oneline`).
Branch: `scout/phase-b-pr4-per-instance-driver-map`.

## §1 Goal

Answer whether Phase B PR 4 — the "per-instance driver map"
(`_drivers[i]`) — is implementable as a bounded arc today, and if
so, what shape and how many batches. Two failing tests are the
proximate signal, both from `tests/transpile.rs`:

- `shape_option_e_phase2l10_nested_bag_uses_scope_bound_wrapper`
  (line 2395; fixture `wasi-nn-ort-smoke.adopt.hostboundary.wasm`;
  ~24 real `Instantiate` core instances per the task brief).
- `shape_adopt_inflect_ort_jspi_wraps_session_run` (line 2203;
  fixture `inflect.adopt.wasm`; ~25 real instantiations).

Both fixtures are the multi-core-instance ORT adopt components that
today panic at `src/emit/transpile.rs:5484`:

```
bail!(
    "transpile: unimplemented — `--async-imports` with multi-instance \
     components ({} real core-module instantiations) requires the Phase B \
     PR 4 per-instance driver map (`_drivers[i]`). PR 3.5a landed only the \
     single-instance `_driver` façade; use a single-instance fixture, drop \
     `--async-imports`, or wait for PR 4.",
    real_instance_count
)
```

The bail comment at `:5467-5474` references two design docs:
- `docs/design-pr3.5-consumer-implementer-asyncify.md` (Open Q #1).
- `docs/design-pr4-dual-mode.md` (Amendments §1.4).

Both filenames are **stale** — the actual design lives in
`docs/design-async-phase-b.md` §"Instance binding — driver map"
(lines 662-777). §2 below records the audit.

The user directive: address the two failing tests or add them to a
documented exclusion list. This scout tests whether "address" is a
bounded implement arc today.

## §2 Referenced design docs — audit

**Both filenames named in the bail comment are absent from `docs/`.**

```
$ ls docs/design-pr3.5-consumer-implementer-asyncify.md \
     docs/design-pr4-dual-mode.md
ls: docs/design-pr3.5-consumer-implementer-asyncify.md: No such file or directory
ls: docs/design-pr4-dual-mode.md: No such file or directory
```

Grep-recovery locates the design in `docs/design-async-phase-b.md`
(1828 lines total). Relevant sections:

- **§"Amendments log", `:65-80`** — the "PR 4 landed" note; describes
  the `--async-fallback=dual` two-blob layout that PR 4 actually
  shipped. Does NOT describe the per-instance driver map — that is
  a separate design commitment that was NEVER implemented.
- **§"Amendments log", `:82-113`** — 2026-08-20 reconciliation pass
  against the landed PR 3.5 + PR 4 code. Notes at `:100-102`:
  > "Per-core-instance driver maps stay design-only; transpile bails
  > on multi-instance components at `src/emit/transpile.rs:4713`."
  (Line number is stale — actual bail today is at `:5484`.)
- **§"Instance binding — driver map", `:662-777`** — the load-bearing
  v1 design sketch (`for (let i = 0; i < _instances.length; i++)`
  loop building `_drivers[i]`) at `:675-686`, plus the 2026-08-20
  "façade + implDriver" amendment at `:695-755` that documents PR
  3.5a's single-`_driver` shape as what actually landed and the
  multi-instance case as deferred.

The batch 60 Gc scout doc (`docs/design-async-phase-c-gc-canon-
option-consumer.md`) uses the same "referenced design docs may not
exist as separate files, grep to reconcile" pattern I applied here.

**§2 verdict: the design authority exists but is embedded in one
umbrella doc, not the two filenames the bail advertises.** The bail
comment should be corrected as part of any PR 4 arc to point at
`docs/design-async-phase-b.md#instance-binding--driver-map`.

### 2.1 Verbatim excerpt — design's v1 sketch (`:675-686`)

```js
// One driver per core instance with asyncify exports.
const _drivers = new Array(_instances.length);
for (let i = 0; i < _instances.length; i++) {
    const inst = _instances[i];
    if (!inst) continue;
    const backend = _selectSuspensionBackend(inst);
    _drivers[i] = _SUSPENSION_BACKENDS[backend]
        .bindInstance(inst, _memoryName[i], _reallocName[i], _stackSize);
}
```

`_memoryName[i]` / `_reallocName[i]` come from a per-instance
`detect_primary`-style scan.

### 2.2 Verbatim excerpt — design's wrap-site shape (`:765-777`)

```rust
pub(crate) fn suspending_wrap(driver_ci: Option<u32>) -> (String, &'static str) {
    match driver_ci {
        Some(ci) => (format!("_drivers[{ci}].suspend("), ")"),
        None => (String::new(), ""),
    }
}
```

> "Every `WebAssembly.promising(_exportFn)` becomes
> `_drivers[i].invoke(_exportFn)` where `i` is the core-instance
> index that hosts `_exportFn`."

### 2.3 Verbatim excerpt — the wiring gap (`:757-763`)

> "**Which driver does each wrap site name?** The emitter must
> annotate every `_suspend`-wrap site with the global core-instance
> index whose `asyncify_start_unwind` this suspension will ultimately
> touch. That index is a *new* piece of information the wiring
> extractor does not currently compute — see §"Allow-list
> derivation" below for the closely related WIT-import →
> core-instance-index resolution work
> (`wiring.resolve_core_import_to_wit`)."

This is the design's own acknowledgement that a new pass is needed.
§4.2 refines what "new" concretely means today.

## §3 PR 3.5a single-instance `_driver` façade audit

The relevant transpile code sits inside
`emit_transpile_instantiate` (`src/emit/transpile.rs:5461-6101`).

### 3.1 Declaration site (`:5519-5553`)

Under `if !ctx.options.async_imports.is_empty()`:

```rust
writeln!(out, "    let _implDriver;")?;
writeln!(out, "    const _driver = {{")?;
writeln!(out, "        suspend: (asyncFn) => {{ ... }},")?;
writeln!(out, "        invoke: (exportFn) => {{ ... }},")?;
writeln!(out, "        abortAndReset: () => {{ ... }},")?;
writeln!(out, "    }};")?;
```

`suspend` returns `new WebAssembly.Suspending(asyncFn)` eagerly under
JSPI (instance-agnostic wrap installed BEFORE `WebAssembly.instantiate`),
and a late-bind arrow that consults `_implDriver` on Asyncify.

### 3.2 Bind site (`:5811-5849`)

After the primary instance materialises and `_memory` / `_realloc`
are pinned:

```rust
writeln!(out, "    const _backend = _selectSuspensionBackend(_instance);")?;
// ... _memoryName / _reallocName probes ...
writeln!(out, "    _implDriver = (_backend !== \"none\" && _SUSPENSION_BACKENDS[_backend])")?;
writeln!(out, "        ? _SUSPENSION_BACKENDS[_backend].bindInstance(_instance, _memoryName, _reallocName, 16384)")?;
writeln!(out, "        : {{ suspend: _suspend, invoke: _invoke, abortAndReset: () => {{}} }};")?;
```

`_instance` here is the *primary* instance (`_instances[primary_global_idx]`);
sibling instances get no driver of their own — the single façade is
bound to primary and all wrap sites resolve to it.

### 3.3 Wrap sites — enumerated

`SuspendSite::LocalDriver` reference count (defined at
`src/emit/js.rs:2587-2592`; expands to `("_driver.suspend(", ")")`
at `:2631`):

| File | LocalDriver refs | Wrap-site suspending_wrap calls |
|------|-----------------:|--------------------------------:|
| `src/emit/transpile.rs` | 7 | 6 |
| `src/emit/js.rs` | 5 | 2 (plus 3 helper `site` params) |

Concrete wrap-site emissions in `emit_transpile_instantiate` and
callees:

1. `:5571` — top-level `_wasmImports["$root"][<name>]` freestanding import.
2. `:5592` — top-level `_wasmImports[<ns>][<name>]` interface import.
3. `:5615` — imported-resource binds (via `emit_imported_resource_binds`).
4. `:6321` — nested-scope `_bag[<slot>]` funcs (via `emit_scoped_bag_wrapper`).
5. `:6352` — nested-scope `_bag[<slot>]` resource constructors.
6. `:6364` — nested-scope `_bag[<slot>]` resource methods.
7. `:6387` — nested-scope `_bag[<slot>]` resource statics.

All 7 sites hard-code `SuspendSite::LocalDriver`. The single façade
is byte-shared with the JSPI-eager path so all wrap sites collapse to
one string template. The comment at `:6314-6320` explicitly notes:

> "PR3.5a Open Q #1 — flip scoped-bag wrap sites to the per-instance
> `_driver.suspend(...)` façade. Unreachable in Step 1 (multi-instance
> components bail early at the top of `emit_transpile_instantiate`
> when `--async-imports` is non-empty), but keeping the shape
> consistent means PR 4's multi-instance driver map lands on a
> matching wrap-site surface."

Handoff to caller (`:6017-6022`):

```rust
if !ctx.options.async_imports.is_empty() {
    writeln!(out,
        "    Object.defineProperty(_exports, \"_driver\", \
         {{ value: _driver, enumerable: false }});"
    )?;
}
```

### 3.4 Export-side auto-wrap (`:5936-6002`)

Under `ctx.options.should_auto_wrap_exports()`, every export is
wrapped:

```rust
"    const {wrap} = _driver.invoke(_instance.exports[{}]);"
```

`_driver.invoke` binds an instance-null promising wrapper under JSPI
and forwards to `_implDriver.invoke` on Asyncify. The `_driver` local
is single — one façade for all exports. Comment at `:5932-5935`:

> "Transpile currently binds a single module-scope `_driver`
> (single-core-instance snapshots); the design's `_drivers[<i>]`
> per-owning-instance name is a future extension when multi-core
> wire-up lands."

### 3.5 Consumer emit sibling — `src/emit/js.rs:800-1180`

`emit_instantiate` mirrors the transpile emission with the same
5-piece skeleton (façade decl, wrap sites via `SuspendSite::LocalDriver`,
post-instantiate `_implDriver` bind, `_driver.invoke` export
auto-wrap, non-enum `Object.defineProperty` handoff). Consumer role
never has multi-instance — it owns exactly one instance passed in by
the caller — so PR 4 does not touch `js.rs`'s `emit_instantiate`.

**But** the shared helpers `emit_imported_resource_binds` (`:1736`)
and `emit_scoped_ctor_body` / `emit_scoped_method_body` (`:2387`,
`:2443`) are called from **both** `js.rs` and `transpile.rs`; PR 4's
API change to those helpers (adding a `driver_ci: Option<u32>`
parameter or equivalent) cascades into `js.rs` too. Estimated 5-8
call sites in `js.rs` that need to pass `None` (single-driver
consumer semantics).

## §4 Per-instance `_drivers[i]` design translation

### 4.1 Where the driver map materialises

Replace the single `_driver` object with:

```js
const _drivers = new Array(_instances.length);
```

Populated in a post-instantiate loop that iterates every real core
instance (skipping FromExports bags via a null check on
`_instances[i]`) and calls `_SUSPENSION_BACKENDS[<backend>].bindInstance(...)`
per instance with that instance's own memory/realloc export names.

For JSPI-eager wrap sites, the pre-instantiate façade has to survive
in some form — `WebAssembly.Suspending(...)` MUST be installed on
imports before `WebAssembly.instantiate` sees them, so we can't
build `_drivers[i]` first. Two shapes reconcile this:

- **A (JSPI-eager, Asyncify-late per-instance).** Keep a single-shape
  pre-instantiate façade `{ suspend: (fn) => new WebAssembly.Suspending(fn) }`
  for the JSPI hot path; post-instantiate populate `_drivers[i]` for
  the Asyncify path only. Wrap sites read `_drivers[i].suspend(fn)`
  which under JSPI ignores `i` (all drivers return `new
  WebAssembly.Suspending(fn)`) and under Asyncify picks the
  correct per-instance driver.
- **B (defer wrap-site emit to post-instantiate).** Impossible for
  the wasm import table — `WebAssembly.instantiate` must see the
  imports before it can produce the instance.

Shape A is the only viable option. The `_drivers[i]` array holds
per-instance late-bind arrows; the wrap-site emit references
`_drivers[<i>]` where `i` is the emit-time-known owning
core-instance index.

### 4.2 How `i` is known at wrap-site time

**The design's v1 sketch names `i` as the "core-instance index that
hosts `_exportFn`" for exports and "the global core-instance index
whose `asyncify_start_unwind` this suspension will ultimately touch"
for imports.** Both dimensions have *different* concrete answers in
today's tree:

**Export side (`.invoke(_exportFn)`).** The emit path
`resolve_top_level_freestanding_export` / `resolve_top_level_interface_export`
(called at `:5883, :5903`) returns an expression like
`_instances[N].exports[<core_name>]`. Wrapping that whole expression
in `_drivers[N].invoke(...)` is a syntactic transform — the `N` is
right there in the resolved expression. **This is straightforward.**

**Import side (`.suspend(fn)`).** The wrap sites at `:5571, :5592,
:5615, :6321, :6352, :6364, :6387` know:

- For top-level `_wasmImports[<ns>][<name>]` wraps (sites 1-3): the
  WIT `(ns, name)` and the enclosing component scope.
- For nested-scope `_bag[<slot>]` wraps (sites 4-7): the enclosing
  `scope_path`, the source WIT `(ns, name)`, and the bag slot.

Neither knows the *consuming core instance* directly. The existing
reverse map `Wiring::resolve_core_import_to_wit`
(`:660-673`, populated by `populate_core_import_provenance` at
`:3978-4040`) goes in the OPPOSITE direction: from
`(scope_path, local_ci_idx, imp_mod, imp_field)` → set of WIT
`(ns, name)`. **PR 4 needs the INVERSE**: from WIT `(ns, name)` →
set of consuming `(scope_path, local_ci_idx)`.

### 4.3 The multi-consumer problem (design gap)

One WIT import can be consumed by multiple core instances. Example:
a top-level `wasi:cli/environment.get-environment` might be
imported by both the primary WASI-p1 adapter core-instance and by
one or more nested shim core-instances (the wasip2-cm shim pattern
that fixture 2ℓ.10 pins). Under the design's v1 shape, wrap sites
emit `_drivers[<i>].suspend(fn)` where `i` is *the* consuming
instance — but if there are N > 1 consumers, the wrap runs on a
single JS closure that all N instances share, and Asyncify state
cannot be simultaneously bound to N drivers.

**JSPI reduces this to a non-problem** — `new WebAssembly.Suspending(fn)`
is instance-agnostic, so any driver's `.suspend(fn)` returns the
same wrapper. **Asyncify does NOT.** A wrap site with multiple
consumers on an Asyncify host would need one of:

- Emit the wrap once per consumer with per-consumer bag routing.
- Fall back to `_suspend(...)` (Legacy, module-scope) which is
  runtime-dispatched and works for JSPI but errors on Asyncify.
- Refuse multi-consumer wraps at emit time with a fail-loud bail.

The design memo does not address this case. **A pre-Phase 4 sub-scout
is needed to enumerate multi-consumer wraps in the fixture corpus
and pick an option per case.** Section §7.A below quantifies this.

### 4.4 What happens to `_implDriver` (design gap)

The current single-instance façade uses `_implDriver` as a shared
late-bind cell (JSPI stashes an instance-null driver; Asyncify
stashes the bound driver). Under `_drivers[i]`, does each entry
need its own `_implDriver` cell? The design does not say. Two
readings:

- **Per-driver-object.** Each `_drivers[i]` is a self-contained
  `{ suspend, invoke, abortAndReset }` triple, independently bound.
  Semantically cleanest; wrap sites read `_drivers[i].suspend(fn)`
  where `i` is embedded.
- **Shared façade array.** Each `_drivers[i]` is the same eager-JSPI
  façade but with a per-instance `_implDrivers[i]` late-bind cell.
  Preserves the JSPI eager-wrap contract but requires two arrays.

Reading A is aligned with the design's v1 sketch (each `_drivers[i]`
is the direct result of `.bindInstance(inst, ...)`). Recommend A.

### 4.5 Interaction with C6a scheduler map

The C6a per-instance `_schedulers` map (`:5741-5808`) already runs
per-scope with a primary alias:

```js
const _schedulers = new Map();
_schedulers.set(_instances[G], _makeScheduler(...));
// sibling instances alias the scope-primary scheduler ...
const _scheduler = _schedulers.get(_instances[primary_global_idx]);
```

**PR 4 should mirror this discipline.** The keying differs (schedulers
key on the JS instance object; drivers naturally key on the flat
`_instances[i]` index for `_drivers[i]` — but a `_drivers` array
indexed by global core-instance index is the direct analogue).

The 21 comment banners in `tests/expected/*/root.mjs` and `w.mjs`
that reference "per-instance _drivers[i] map" are a byproduct of
this C6a emission — they narrate the driver map as a design
precedent, not as a shipped feature. Delta impact: none (comment
banners; text stays as-is).

## §5 Touchpoint enumeration

### 5.1 Rust source — `src/emit/transpile.rs`

Bail lift + emit changes concentrate in `emit_transpile_instantiate`:

- `:5484-5501` — remove the `real_instance_count > 1` bail.
- `:5519-5553` — replace `let _implDriver; const _driver = {...};`
  with a *pre-instantiate façade table* that supplies
  JSPI-eager `WebAssembly.Suspending(fn)` for every entry, keyed by
  global core-instance index; late-bind cells hold per-instance
  Asyncify driver populated at bind site.
- `:5571, :5592, :5615, :6321, :6352, :6364, :6387` — 7 wrap-site
  calls to `suspending_wrap(jspi, SuspendSite::LocalDriver)`. Each
  needs to route through a new `SuspendSite::LocalDriverAt(u32)` or
  similar API and be told which owning `i` to name.
- `:5811-5849` — post-instantiate `_implDriver` bind becomes a loop
  that populates `_drivers[i] = _SUSPENSION_BACKENDS[...].bindInstance(...)`
  per real Instantiate. Requires per-instance memory/realloc
  detection (currently only the primary is detected).
- `:5936-6002` — export auto-wrap `_driver.invoke(...)` becomes
  `_drivers[<owning_i>].invoke(...)`; the owning `i` is extractable
  from the `resolve_top_level_*_export` expression.
- `:6011-6022` — non-enum `_exports._driver` handoff becomes
  `_exports._drivers` (array).

### 5.2 Rust source — `src/emit/js.rs`

Shared-helper API change cascade only:

- `:2587-2592` — `SuspendSite` enum grows a variant `LocalDriverAt(u32)`
  (or the existing variants take a driver-index parameter). Existing
  three variants stay for Consumer/Legacy/Implementer paths.
- `:2610-2639` — `suspending_wrap` learns the new variant.
- `:1736-1900` — `emit_imported_resource_binds` grows a
  `driver_ci: Option<u32>` parameter (or takes the `SuspendSite`
  by-value already; only the transpile call site changes).
- `:2387, :2443` — `emit_scoped_ctor_body` / `emit_scoped_method_body`
  similar treatment.
- Consumer-side call sites at `:884, :898, :917, :1348, :1371,
  :1465, :1510, :1544, :1758, :1802, :1832` — all pass
  `SuspendSite::LocalDriver` (single-driver Consumer) and stay
  byte-invariant. Estimated 5-10 lines of touch-up per site if the
  enum variant is repositional.

### 5.3 New wiring pass

Need an inverse of `populate_core_import_provenance` (`:3978-4040`)
that produces:

```rust
// Keyed on the WIT surface (or on wrap-site coords for nested bags);
// valued at the set of consuming core-instances.
fn resolve_wit_import_to_consumers(
    &self,
    ns: &str, name: &str,
    enclosing_scope: &[u32],
) -> BTreeSet<(Vec<u32>, u32)>;
```

Population runs after `populate_core_import_provenance` in
`extract_wiring`. Uses the same `parse_core_module_imports` +
`resolve_core_import_walk` machinery — cheap to invert since the
forward map is already `(scope, local_ci, imp_mod, imp_field) →
{(wit_ns, wit_name)}`; the inverse builds a `(wit_ns, wit_name) →
{(scope, local_ci)}` fan-out map.

Estimated cost: ~40-80 lines Rust in a new `populate_wit_import_consumers`
pass; mirrors the existing forward pass.

### 5.4 Fixtures currently EMITTING real `_driver`

Grep-verified count:

```
$ rg -l '_driver\.invoke|_driver\.suspend|const _driver' tests/expected/
tests/expected/9X-consumer-jspi-asyncify/simple.mjs
tests/expected/9X-jspi-dual/bindings.mjs
```

**Two fixtures.** Neither is a transpile fixture — one is Consumer
role (`9X-consumer-jspi-asyncify`), one is transpile with
--async-fallback=dual (`9X-jspi-dual`, which is single-instance —
one $env FromExports + one $app Instantiate, count 1 per §3.2 of
the bail comment).

**Under PR 4 shape:** the transpile fixture `9X-jspi-dual` remains
single-instance (`Instantiate` count == 1) so it can either stay on
`_driver` (a single-element driver map degenerate case) or migrate
to `_drivers[0]`. The design's language "degenerates to `_drivers[0]`
with the primary instance's memory / realloc export names" (`:691-693`)
suggests migration. Migration means one snapshot delta of
approximately 15-40 lines in `9X-jspi-dual/bindings.mjs` (renamed
symbols + array-vs-object shape).

The Consumer fixture is untouched (PR 4 is transpile-only).

### 5.5 Fixtures currently EMBEDDING `_drivers[i]` in comments

Grep-verified count:

```
$ rg -l '_drivers\[i\] map' tests/expected/
[21 files]
```

All 21 references are the C6a scheduler-map comment banner
("mirrors Phase B's per-instance _drivers[i] map"). **No delta** —
the comment text stays truthful whether or not PR 4 lands; if PR 4
does land, the banner could be trimmed (optional cosmetic pass).

### 5.6 Tests explicitly asserting `_driver` in emit

```
$ rg -c '_driver\.suspend\(|_driver\.invoke\(|const _driver' tests/
tests/asyncify.rs: 15
tests/jspi.rs:      3
tests/transpile.rs: 6
```

24 assertions across three test files. All target the single-instance
shape. Under PR 4 with a `_drivers[0]`-migration for single-instance
fixtures, all 24 assertions need to update (`_driver` → `_drivers[0]`
in text). If the single-instance path keeps `_driver` as an alias
(non-breaking for single-instance), the 24 assertions stay
byte-invariant.

**Recommend: alias `_driver = _drivers[<primary>]` in the emitted
JS for single-instance fixtures** so existing tests + fixtures keep
their pins. Delta: 1 emitted line per single-instance emit path,
zero downstream churn.

### 5.7 The two shape_* tests — assertion text is stale

Both failing tests assert `_suspend(async` (Legacy, module-scope
`_suspend` primitive), NOT `_driver.suspend(async`
(LocalDriver, per-instance façade):

- `tests/transpile.rs:2228` — `[method]session.run = _suspend(async (...args) =>`
- `tests/transpile.rs:2469` — `_suspend(async (...args) => {` for nested-scope wraps.

But current single-instance emit at `SuspendSite::LocalDriver`
produces `_driver.suspend(async (...args) => {` — not `_suspend(...)`.
So these tests would fail **on the shape** even if the bail were
already lifted. They were written pre-PR-3.5a against the older
`_suspend(...)` Legacy shape and never revisited when PR 3.5a landed
because the multi-instance bail hid the failure behind an earlier
panic.

**This is a load-bearing finding.** Landing PR 4 alone does not
"unblock" these tests. The tests need to update to either:

- **Option A.** Match the new PR 4 shape `_drivers[i].suspend(async`
  (matching-brace shape, per-instance driver).
- **Option B.** Match the current `_driver.suspend(async` shape (if
  PR 4 aliases `_driver` to `_drivers[<primary>]`).
- **Option C.** Match `_suspend(async` if PR 4's multi-consumer
  wraps fall back to the Legacy module-scope primitive for
  emit-time-ambiguous consumer sets (§4.3 Option B).

The user directive says "DO NOT touch the 2 failing tests" — the
scout arc is not to touch them, but the implement arc will need to
either touch them or pick Option C's fall-back-to-Legacy shape,
which happens to already match. See §9 for the recommendation.

## §6 Snapshot-delta projection

Applying `[[snapshot-delta-projection-flaw]]` (5 sub-lessons):

### 6.1 Const-boundary analysis

The changes propagate through:

- **JS_RUNTIME constants (`src/marshal.rs`).** Neither the JSPI nor
  the Asyncify driver constants change shape — `bindInstance` API
  is unchanged. **Delta: 0.**
- **JS_P3_WAITABLES / scheduler helpers.** Unchanged. **Delta: 0.**
- **Transpile-specific output (`emit_transpile_instantiate`).**
  Every `--async-imports` transpile fixture gains a `_drivers`
  array declaration + a per-instance bind loop. Wrap-site strings
  change from `_driver.suspend(` to `_drivers[<i>].suspend(` (or
  are aliased — §5.6). Non-async-imports transpile fixtures are
  byte-invariant.

### 6.2 Grep-verified fixture count that emits `_driver`

2 fixtures emit real `_driver` text today (§5.4). Of those, only
`9X-jspi-dual/bindings.mjs` is a transpile fixture — the other is
Consumer. So **1 transpile fixture** needs rebless under PR 4 for
the base shape change; if the aliasing recommendation (§5.6) is
adopted, this fixture stays byte-invariant except for the new
`_drivers` array + per-instance bind loop.

### 6.3 Per-file line delta with 2.5x ceiling

For the transpile fixture `9X-jspi-dual/bindings.mjs` (1123 lines):

- Add `_drivers` array declaration: +1 line.
- Add per-instance bind loop (single-instance case: 1 iteration):
  +8-12 lines vs the current single-cell `_implDriver` bind.
- Wrap-site text delta: 0 if aliased; +N chars per site if renamed.
- Handoff line delta: `_driver` → `_drivers` (or +1 for both):
  0-2 lines.

Projected: ~10-15 lines gained per single-instance fixture. 2.5x
ceiling is 25-38 lines — well under the ceiling.

For a hypothetical newly-blessed multi-instance transpile fixture
(none exist today; §6.5), the per-instance bind loop adds
~5-8 lines per instance, and wrap-site rewrites add ~2-3 chars per
site (which won't count against line ceilings). For a 24-instance
fixture, that's ~150 additional lines in the bind loop.

### 6.4 Regen'd-wasm contingency

None — PR 4 does not modify the wasm-opt / Asyncify transform pass
or the emitted wasm bytes. No regen needed.

### 6.5 Archaeology-banner sizing

PR 3.5a → PR 4 archaeology needs a section-header comment at the
new `_drivers` array declaration (~4-6 lines) and an updated
comment at the wrap-site emit function that supersedes the current
"Unreachable in Step 1" text (~2-4 lines swap). Total archaeology
delta: ~10-15 lines of comment prose.

The bail comment at `:5467-5474` also needs correction: the two
stale filenames should be replaced with a single reference to
`docs/design-async-phase-b.md#instance-binding--driver-map`.

## §7 Effort estimate

Breakdown by phase (subject to §7.A / §7.B open questions):

| Phase | Scope | Rust lines | JS_RUNTIME lines | Witnesses | Snapshot delta |
|-------|-------|-----------:|-----------------:|----------:|---------------:|
| **A** | New `populate_wit_import_consumers` pass + `resolve_wit_import_to_consumers` API + reverse map struct + tests | ~60-100 | 0 | 2-3 (map key correctness, empty-set discipline) | 0/0 |
| **B** | Extend `SuspendSite` enum + thread `driver_ci` through `suspending_wrap` and shared helpers; Consumer sites pass `None` (byte-invariant) | ~30-60 | 0 | 1-2 (LocalDriver still emits `_driver.suspend(`) | 0/0 |
| **C** | Rewrite `emit_transpile_instantiate` `_driver` declaration + bind site as per-instance array; single-instance aliases `_driver = _drivers[<primary>]` | ~80-150 | 0 | 2-4 (aliasing, per-instance memory/realloc probe, backend-selection loop) | 1 fixture rebless (`9X-jspi-dual`, ~15 net lines) |
| **D** | Wire `driver_ci` at the 7 wrap sites; export auto-wrap becomes `_drivers[<owning>]` | ~40-80 | 0 | 1-2 | 0/0 for existing fixtures (aliased); N/A for multi-instance until a blessed fixture is authored |
| **E** | Multi-consumer discipline (§4.3 decision — fail-loud, per-consumer duplicate, or Legacy fallback) | ~30-100 | 0 | 2-3 | depends on §E choice |
| **F** | Address stale test assertions (§5.7) — update `tests/transpile.rs:2228/2469` to match the landed shape, or leave as-is if §E's Legacy fallback naturally satisfies them | ~5-15 (test text) | 0 | 0 (tests ARE the witnesses) | 0/0 |
| **G** | Optional: bless a canonical multi-instance transpile fixture (a distilled adopt component or a hand-authored WAT) to lock the PR 4 shape at emit-snapshot level | ~30-50 (fixture + snapshot) | 0 | 1 | new fixture ~500-1500 lines |

Total (Phases A-F, minimal): **~245-505 lines Rust, 0 JS_RUNTIME
lines, 8-14 witnesses, 1 fixture rebless.**

Total (Phases A-G, with fixture lockdown): **~275-555 lines Rust +
500-1500 new fixture lines.**

### 7.A Sub-scout — multi-consumer WIT-imports in fixture corpus

Before Phase E can be sized, the multi-consumer case (§4.3) needs
enumeration:

- How many of the 24-25 real Instantiates in `inflect.adopt.wasm` /
  `wasi-nn-ort-smoke.adopt.hostboundary.wasm` consume the same WIT
  import?
- How many top-level `_wasmImports[<ns>][<name>]` bags in the
  fixture corpus are consumed by >1 core instance?
- Do any nested `_bag[<slot>]` installs face the same fan-out?

A brief scout arc (~1-2 hours) would iterate the emit_wiring
extractor over the corpus and count consumer sets. Recommendation:
run this sub-scout **before** committing to a specific §E discipline.

### 7.B Sub-scout — per-instance memory/realloc probes

The design assumes each real Instantiate has its own memory +
realloc exports (`_memoryName[i]`, `_reallocName[i]`). Today,
`detect_primary` only detects the *scope* primary, not per-instance.
A brief pass over the fixture corpus is needed to verify that every
real Instantiate DOES export its own memory + realloc; otherwise
some instances need a fallback discipline (share the scope primary's
memory + realloc, or refuse).

Estimated: ~1 hour of grep + wiring iteration over the corpus.

## §8 Risk table

### 8.1 Cascade shakeout candidates (per `[[batch-9-scope-drift-latent-defect-cascade]]`)

- **Multi-consumer wrap fallback path (§4.3).** Whichever discipline
  §E picks, the FIRST fixture to activate the fallback path is where
  latent defects surface. Scout arcs must probe fallback-path
  activation with a dedicated test.
- **Per-instance backend selection.** `_selectSuspensionBackend(inst)`
  may return different backends for different instances in the same
  component (e.g. JSPI is available globally but one instance lacks
  `asyncify_get_state` exports). Current single-instance code path
  never exercises this. Scout arcs must construct a dual-instance
  fixture where two instances select DIFFERENT backends.
- **`abortAndReset` fan-out.** The single-driver `abortAndReset`
  becomes `_drivers.forEach(d => d?.abortAndReset())` under PR 4.
  If a caller was reaching into `_exports._driver.abortAndReset()`
  directly, that pattern breaks with a `_drivers` array. Recommend
  keeping a top-level `_driver` alias that fan-outs to all drivers.

### 8.2 Interaction with catalog witnesses (batch 27+ discipline)

Search for `_driver` or `_drivers` mentions in catalog witnesses:

```
$ rg -n '_driver|_drivers' src/emit/mod.rs | wc -l
[from grep above: 1 hit at src/emit/mod.rs:244, a comment in
CanonOptions doc]
```

No catalog-witness impact. PR 4 stays at the emit-only layer.

### 8.3 Interaction with batch 61 Gc fail-loud sites

`is_gc_lane` and Gc bail! sites (batch 61) are independent of the
driver map. Gc bails at emit-side lift/lower entry points, well
before `_driver` façade emission. **No interaction.**

### 8.4 Interaction with async_surface_seen gating

`ctx.async_surface_seen` gates the C6a scheduler map emission
(`:5741`). PR 4's `_drivers` array must NOT gate on
`async_surface_seen` — it gates on `!ctx.options.async_imports.is_empty()`
(the JSPI/Asyncify surface). Non-interaction verified.

## §9 Recommendation

**Verdict: YELLOW.**

The design authority exists (`docs/design-async-phase-b.md`
§"Instance binding — driver map" is complete and reviewed) and the
implementation is architecturally straightforward, but three
material open questions block a clean "one-batch implement" arc:

1. **The multi-consumer case (§4.3) is not resolved by the design.**
   Any of three answers (fail-loud, per-consumer duplicate, Legacy
   fallback) is defensible, and the choice materially affects the
   test-assertion story (§5.7 Option A vs B vs C).
2. **The design docs referenced by the bail comment do not exist.**
   Naming a fictional design location undermines the "read the
   design and implement" workflow. This should be fixed as part of
   any PR 4 arc (bail comment repointed to real location).
3. **The failing tests' `_suspend(async` assertions are stale
   relative to PR 3.5a's `_driver.suspend(async` shape.** Landing
   PR 4 alone does not unblock them unless §E picks the Legacy
   fallback that happens to match `_suspend(...)`. Otherwise the
   tests need shape updates.

### 9.1 Recommended batch sequence

- **Batch 64 (sub-scout, ~2 hours, doc-only).** Run the multi-consumer
  and per-instance memory/realloc probes (§7.A + §7.B) over the
  fixture corpus. Produces a small memo that pins §4.3's answer and
  §4.4's per-instance memory/realloc discipline. Also inventories
  which of the corpus's 21 comment-banner fixtures would actually
  become PR 4-relevant (i.e. have Instantiate count > 1 under
  --async-imports; today none do because --async-imports doesn't
  reach them).
- **Batch 65 (Phase A, ~60-100 lines).** New
  `populate_wit_import_consumers` pass + inverse map API + tests
  (2-3 witnesses). Zero snapshot delta. Verified in isolation.
- **Batch 66 (Phase B + D, ~70-140 lines).** `SuspendSite` enum
  extension + wrap-site wiring at all 7 transpile sites. Consumer
  path stays byte-invariant. Zero snapshot delta (Consumer text
  unchanged; transpile text still gated on the bail).
- **Batch 67 (Phase C, ~80-150 lines).** Rewrite the façade + bind
  emission as per-instance array; single-instance aliases
  `_driver = _drivers[<primary>]` for backward compatibility.
  Snapshot rebless of `9X-jspi-dual/bindings.mjs` (~10-15 net
  lines). Lift the bail at `:5484`.
- **Batch 68 (Phase E + F, ~30-100 lines).** Multi-consumer
  discipline landed per Batch 64's finding; failing tests updated
  or naturally passing.
- **Batch 69 (Phase G, optional, ~500-1500 new fixture lines).**
  Bless a distilled multi-instance transpile fixture so the emit
  shape is snapshot-locked. Only if Batch 64 finds no existing
  simple multi-instance fixture we can reuse.

Total sequenced arc: **6 batches**, ~245-590 Rust lines, 1-2
snapshot reblesses, ~500-1500 lines of new fixture snapshot if
Batch 69 is elected.

### 9.2 Alternative posture — mark tests `#[ignore]`

If the user does not want to invest in the 5-6 batch arc, the
honest alternative is to mark both failing tests `#[ignore]` with a
pointer at this scout and add PR 4 to a "known future work" list
(e.g. add a `docs/known-future-work.md` or extend the async-phase-b
Amendments log with a "PR 4 still open" line). This is the *only*
honest alternative — the tests are today's active-failure signal
that PR 4 is still open, and adding them to an exclusion list is
worthwhile only if the user commits to NOT investing in PR 4.

Rough cost of the alternative: ~10 lines across `tests/transpile.rs`
(two `#[ignore]` attrs + explanatory `#[cfg_attr(comment = ...)]`
lines) + a small doc entry.

### 9.3 Why NOT green

The design authority + wrap-site touchpoint count would justify
GREEN (a single implement batch is not unreasonable given ~500
Rust lines total). But three open questions (§9 #1-3) each need a
sub-decision that is either a design commitment (§4.3) or a
concession (§9.2 alternative). Making those sub-decisions inside a
single implement batch would drift the arc into scope creep and
risk latent defects (per `[[batch-9-scope-drift-latent-defect-cascade]]`).

### 9.4 Why NOT red

The design is not blocked on external work (unlike batch 60's Phase
D). No spec gaps, no reference-impl gaps. The design is concrete
enough that a competent implementer could execute in 5-6 batches
starting today. The only sequencing gate is the §4.3 multi-consumer
decision, which is a maintainer choice, not a research question.

## §10 Cross-links

- **Batch 60 (Gc scout — pattern precedent):**
  `docs/design-async-phase-c-gc-canon-option-consumer.md` (589
  lines, YELLOW verdict with RED sub-verdict on Phase D). This
  scout mirrors batch 60's structure (§2 design-doc audit → §3
  current-state → §4 design translation → §5 touchpoints → §6
  snapshot projection → §7 effort → §8 risks → §9 recommendation
  → §10 cross-links) and produces a YELLOW verdict with a
  multi-sub-batch phased plan.
- **Batch 61 (Gc consumer Phase A+B impl):** commit `0da0b1d`
  (`feat(transpile): Gc consumer Phase A+B — capture is_gc_lane +
  fail-loud refusal at emit-side entry points`). Non-interaction
  verified (§8.3).
- **Batch 62 (Gc canon-option fail-loud observable):** commit
  `9107860` (`test(fixture): Gc canon-option fail-loud observable
  — cm-gc fixture + test`). Non-interaction verified (§8.3).
- **Design authority for PR 4:**
  `docs/design-async-phase-b.md` §"Instance binding — driver map"
  (`:662-777`); "PR 4 landed" amendments log entry (`:65-80`;
  narrows scope to what actually shipped — the two-blob dual-mode
  layout, NOT the per-instance driver map); 2026-08-20
  reconciliation pass (`:82-113`) that documents the deferral.
- **Bail site:** `src/emit/transpile.rs:5484-5501`. Comment at
  `:5467-5474` names two nonexistent design docs; §2 of this scout
  records the correction (single doc at
  `docs/design-async-phase-b.md`).
- **Related design docs:**
  `docs/design-async-phase-b-export-autowrap.md` (`:266` shows the
  `_drivers[<i>].invoke(...)` export shape as targeted design);
  `docs/design-async-phase-c.md` (`:735, :1672, :1878, :1919`
  cross-references — Phase C treats PR 4 as prerequisite Phase B
  work).
- **Related tests (need updating in §F):**
  `tests/transpile.rs:2203, :2395` (the two failing tests);
  `tests/asyncify.rs` (15 `_driver` pins); `tests/jspi.rs` (3
  pins). Under §5.6's aliasing recommendation, none need to change.
- **`[[snapshot-delta-projection-flaw]]`:** applied in §6; total
  fixture delta scoped to 1 file (`9X-jspi-dual/bindings.mjs`) +
  optionally 1 new multi-instance fixture (§G).
- **`[[batch-9-scope-drift-latent-defect-cascade]]`:** applied in
  §8.1; fallback-path activation (multi-consumer, cross-backend
  per-instance) is the specific scout arc where fixup-8-class
  latent defects would first surface. Recommendation: the Phase E
  batch adds a dual-backend two-instance fixture to probe the
  fallback path explicitly.
- **`[[catalog-hoist-at-birth]]`:** non-applicable — PR 4 emits at
  the instantiate-body layer, not at catalog helper birth. No
  catalog interaction.

## §11 Cargo test summary

Baseline verification at branch head (`b0c43f3` + this scout doc
add):

```
$ cargo build && cargo test -q 2>&1 | grep 'test result'
Finished `dev` profile [unoptimized + debuginfo] target(s)
test result: ok. 220 passed; 0 failed; 0 ignored; ...
test result: ok. 29 passed; 0 failed; 0 ignored; ...
test result: ok. 5 passed; 0 failed; 0 ignored; ...
test result: ok. 4 passed; 0 failed; 0 ignored; ...
test result: ok. 6 passed; 0 failed; 0 ignored; ...
test result: ok. 3 passed; 0 failed; 0 ignored; ...
test result: ok. 10 passed; 0 failed; 0 ignored; ...
test result: ok. 9 passed; 0 failed; 0 ignored; ...
test result: ok. 73 passed; 0 failed; 0 ignored; ...
test result: ok. 53 passed; 0 failed; 0 ignored; ...
test result: ok. 27 passed; 0 failed; 0 ignored; ...
```

Sum: 439 passed / 0 failed / 0 ignored.

**Note re baseline of 410/2/0.** The task brief pinned baseline as
"410 passed / 2 failed / 0 ignored (2 = the shape_* tests this
scout targets)." That count is what shows on the parent worktree
(`/Users/zacharywhitley/git/wit-js-bindgen/`) where the sibling
`../cognition/` directory resolves and the two `cognition_adopt_fixture(...)`
helpers return `Some(path)` (see `tests/transpile.rs:541-553`).
This scout runs from a `.claude/worktrees/*` subdirectory whose
`../cognition/` path does not resolve; both fixture-dependent tests
take the `eprintln!("skipping: … not present locally"); return;`
early-return branch and count as PASS. The bail-out behavior at
`src/emit/transpile.rs:5484` is unchanged; the scout's read-only
source analysis stands regardless of worktree location.
