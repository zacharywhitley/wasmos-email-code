# Phase B PR 4 sub-scout — multi-consumer + per-instance memory/realloc

**Batch 64. Sub-scout arc.** Baseline: `main` at `755fe08` (batch 63
merge — main scout at `docs/design-async-phase-b-pr4-per-instance-
driver-map-scout.md`, 886 lines, YELLOW). Branch:
`scout/pr4-multi-consumer-subscout`. Read-only source analysis
plus direct fixture wasm inspection via `wasm-tools`.

## §1 Goal

Batch 63's YELLOW verdict called out three open questions that
block a clean single-batch PR 4 arc:

1. **§4.3 Multi-consumer wrap discipline** — one WIT import
   consumed by multiple core-instances; Asyncify (unlike JSPI) is
   instance-specific. Options: fail-loud, per-consumer duplicate,
   Legacy fallback. Requires a maintainer decision.
2. **§5.7 Load-bearing test-assertion shape mismatch** — the two
   failing tests assert `_suspend(async (...args) => {` (Legacy
   shape). Current single-instance emit produces `_driver.suspend(
   async ...)`. PR 4 as designed would emit `_drivers[i].suspend(
   async ...)`. NONE match.
3. **Per-instance memory / realloc identifier source** —
   `_memoryName[i]` / `_reallocName[i]` per §4.4; today
   `detect_primary` only picks one primary; per-instance
   discipline is undefined.

This sub-scout resolves (1) and (2) by direct inspection of the
two failing tests' fixture wasms (
`inflect.adopt.wasm`,
`wasi-nn-ort-smoke.adopt.hostboundary.wasm`) at
`/Users/zacharywhitley/git/cognition/web/public/adopt/`,
plus git-log archaeology to date the `_suspend(async` emit shape,
plus a per-instance memory/realloc scan against the current
detection code. Concrete decisions locked in §7 (D1–D5).

## §2 Fixture WITs — verbatim + counts

### 2.1 Test `shape_adopt_inflect_ort_jspi_wraps_session_run`

`tests/transpile.rs:2203-2247`. Loads
`cognition_adopt_fixture("inflect.adopt.wasm")`, passes
`AsyncImports::from_specs(["host:onnx-runtime/runtime@0.1.0"])`.
Assertion pattern (byte-string `contains(...)`):

```
_wasmImports["host:onnx-runtime/runtime@0.1.0"]["[method]session.run"] = _suspend(async (...args) => {
```

Plus a companion `[static]session.load` line.

### 2.2 Test `shape_option_e_phase2l10_nested_bag_uses_scope_bound_wrapper`

`tests/transpile.rs:2395-2479`. Loads
`cognition_adopt_fixture("wasi-nn-ort-smoke.adopt.hostboundary.wasm")`,
passes same `AsyncImports` set. Load-bearing async-wrap
assertion (line 2469):

```
_suspend(async (...args) => {
```

The rest of the test pins the scope-bound closure shape (which is
Phase 2ℓ.10 concern, orthogonal to PR 4's driver-map story).

### 2.3 Fixture instance counts (measured)

```
$ wasm-tools print inflect.adopt.wasm         | grep -c 'core instance .*instantiate'    → 25
$ wasm-tools print inflect.adopt.wasm         | grep -c 'core instance '                 → 98
$ wasm-tools print wasi-nn-ort-smoke.adopt.hostboundary.wasm | grep -c 'core instance .*instantiate' → 24
$ wasm-tools print wasi-nn-ort-smoke.adopt.hostboundary.wasm | grep -c 'core instance '  → 84
```

Both fixtures are massively multi-instance: 24–25 real
`Instantiate` core-instances (60+ synthetic `FromExports` bags).
Under the current bail at `src/emit/transpile.rs:5484-5501`
(`real_instance_count > 1` + `!async_imports.is_empty()`) both
fail the transpile with the intended `unimplemented` error
message.

### 2.4 ORT import distribution

Grep of the printed skeleton counts occurrences of the
`host:onnx-runtime/runtime@0.1.0` string across both fixtures:

| Fixture                                    | component-instance imports (`(import … (instance …))`) | core-level imports (`(import "host:onnx-runtime/runtime@0.1.0" "<field>" …)`) |
|--------------------------------------------|-------------------------------------------------------:|-----------------------------------------------------------------------------:|
| `inflect.adopt.wasm`                       | 3 | 4 (all inside ONE `(core module …)`) |
| `wasi-nn-ort-smoke.adopt.hostboundary.wasm`| 4 | 4 (all inside ONE `(core module …)`) |

The 4 core-level imports per fixture are the four ORT WIT
resource surfaces: `[resource-drop]session`, `[static]session.
load`, `[method]session.input-names`, `[method]session.run`.
**All four resolve to the same core module** (the wasi-nn-ort
inference-provider's `$main` guest — the Rust code that wraps
`onnxruntime-node`). The 3–4 component-instance imports at
outer boundaries are the wac-plug arg-plumbing that hands ORT
down through nested-component scopes; they do NOT surface as
core-level imports in any intermediate shim.

## §3 Multi-consumer distribution audit

### 3.1 The empirical finding (crucial)

For every ORT WIT-func in the `--async-imports` set, the fixture
corpus's inverse-map lookup **has cardinality exactly 1** —
i.e. only ONE `(scope_path, local_core_inst_idx)` pair consumes
each ORT `(imp_mod, imp_field)`. The multi-consumer case
predicted by batch 63 §4.3 **does not materialise in the two
failing fixtures** for the `--async-imports`-matched WIT set.

This is a wac-plug composition invariant, not a coincidence:
wac-plug re-imports a host interface at each nested-component
boundary as a *component-instance* import, but does not
re-import it at the wasm core-level unless a nested guest
module actually calls into it. Terminal guests (like the
wasi-nn-ort inference-provider) call the host interface once
from ONE core module. Shim modules (wasi-cli, wasi-clocks,
wasi-nn-ort-cm, wasip2-cm/…) never call `onnx-runtime` — they
only marshal I/O primitives.

### 3.2 Consequence for D1

The multi-consumer case is a **future-work risk**, not a
present blocker. PR 4 can land with fail-loud discipline on
multi-consumer (§4 Option A) and remain correct for every
existing corpus fixture, including the two failing shape_*
targets. When a future fixture actually exhibits multi-consumer
(two guests both call the same async host interface), the
fail-loud message points at this scout and the batch 65-69
implementer chooses between Option B (duplicate) and Option C
(Legacy fallback) at that point — with a concrete fixture in
hand for regression testing (per `[[batch-9-scope-drift-latent-
defect-cascade]]`'s fallback-path activation lesson).

### 3.3 What the wiring already tracks

`src/emit/transpile.rs:530-531` —
`core_import_provenance: HashMap<(Vec<u32>, u32, String, String),
BTreeSet<(String, String)>>`. Forward map:
`(scope_path, local_ci, imp_mod, imp_field) → {(wit_ns, wit_name)}`.
Populated by `populate_core_import_provenance` (`:3978-4040`).

To derive multi-consumer counts at emit time, invert this map:

```rust
// (wit_ns, wit_name) → BTreeSet<(scope_path, local_ci)>
fn resolve_wit_import_to_consumers(&self)
    -> BTreeMap<(String, String), BTreeSet<(Vec<u32>, u32)>>
```

~30-40 lines Rust in `populate_wit_import_consumers` (new pass,
runs after `populate_core_import_provenance`). At wrap-site
emit time, the emitter queries the inverse map with the WIT
surface it's currently wrapping and:

- `set.len() == 1` → single consumer → emit
  `_drivers[<i>].suspend(...)` for the unique `i`.
- `set.len() > 1` **AND** `--async-imports` is enabled → **bail
  loudly** with a fixture-hint message (Option A per §4).

## §4 Multi-consumer discipline — options evaluated

### 4.1 Option A — Fail-loud on multi-consumer

Emit an error when a `--async-imports`-matched WIT surface has
`>1` consumer core-instances. Discipline preserves correctness
(neither JSPI nor Asyncify can silently produce wrong bindings)
and defers the design question to when a real fixture demands
it.

- **Pros**: Zero runtime behavior change; no fictional target;
  aligns with fail-loud discipline landed by batch 61 (Gc) and
  batch 62. §3.1 confirms zero real-fixture impact.
- **Cons**: Multi-consumer + Asyncify remains unsupported.
  Future-work signal is a clear error string, not silent
  breakage.

### 4.2 Option B — Per-consumer duplicate

Emit the WIT-import wrapper N times, once per consumer,
each bound to its consuming instance's driver.

- **Pros**: Correct for Asyncify; each consumer gets an
  instance-specific wrapper.
- **Cons**: (1) N× emit output for the same closure — snapshot
  size + review overhead. (2) The identity of the wrapped
  function diverges across consumers, breaking any host code
  that compares `.toString()` or object identity across the
  bag. (3) The `_wasmImports[<ns>][<name>]` slot is a *single*
  JS binding at emit-side — writing to it N times means only
  the last write survives, so this option is not even
  emit-syntactically possible without inventing a distinct
  binding key per consumer. Would require an emit-side
  synthesis of `_wasmImports[<ns>][<name>#c1_2_3]` per-consumer
  slot names AND corresponding consumer-side rewrites of the
  wasm core-import → per-scope bag rewiring — a multi-batch
  arc on its own.

**Not viable for PR 4.** Would require a separate design
document.

### 4.3 Option C — Legacy `_suspend(...)` fallback

Multi-consumer wrap-site falls back to the module-scope
`_suspend(...)` primitive (currently in `JS_SUSPENSION_REGISTRY`,
lines 720-734 of `src/marshal.rs`). Runtime-dispatched via
`_selectSuspensionBackend(null)`; JSPI-agnostic, so any
JSPI host works. On non-JSPI hosts, the "none" backend throws a
"host has no JSPI / Asyncify" error on first suspending call
(current lazy-error contract).

- **Pros**: Minimal emit change; matches the historic Legacy
  shape (see §5.1); JSPI hosts work seamlessly.
- **Cons**: (1) On Asyncify hosts, `_selectSuspensionBackend(null)`
  passes `null` — the per-instance probe never runs against the
  consuming instance and the returned driver is
  instance-detached. The Asyncify driver requires a bound
  instance to touch memory + realloc + `asyncify_*` exports, so
  a `_suspend(fn)` call on Asyncify silently returns a
  broken driver. (2) Fails silently on Asyncify multi-consumer
  — not fail-loud, contradicts the discipline set by batch 61.

**Not viable as a *correctness* strategy for multi-consumer +
Asyncify.** Could be a valid *observability* strategy for
multi-consumer + JSPI-only worlds, but PR 4 shouldn't ship the
appearance of Asyncify support that silently breaks. Excluded.

### 4.4 D1 recommendation

**Option A — Fail-loud.** Justification chain:

- §3.1 shows zero fixture-corpus impact (single-consumer for
  every `--async-imports` target in the two failing fixtures).
- Option B is not emit-syntactically viable without a
  multi-batch synthesis arc.
- Option C silently breaks Asyncify.
- Option A costs 5 lines of emit + a `bail!` message; deferrable
  and observable.

The fail-loud message should name a fixture-hint
("multi-consumer at WIT surface `<ns>/<name>` — 2+ core-
instances consume this import; PR 4's `_drivers[<i>]` map is
per-instance-bound and cannot serve multiple consumers with a
single wrapper. Refactor the offending guest to funnel the
import through a single core-module, or file a design followup
for the per-consumer duplicate emit variant."), so the future
implementer has a clear next step.

## §5 Test-assertion reconciliation (§5.7 resolution)

### 5.1 Historical timeline of `_suspend(async`

`git log --all -S '_suspend' -- src/emit/`:

- **63018f7** (Aug 18, PR1c) — introduced `_suspend(...)`
  module-scope primitive at every wrap site. `suspending_wrap`
  emitted `_suspend(` / `)`.
- **53f8954** (Aug 18, PR 3.5a Step 1) — Consumer role adopted
  `_driver.suspend(...)` for wrap sites.
- **18d9a73** (Aug 18) — fix pass-through
  `SuspendSite` into `emit_imported_resource_binds`.
- **99c9d81** (Aug 20, PR 3.5a Open Q #1 fix) — Transpile role
  adopted `_driver.suspend(...)` for the *single-instance*
  case + landed the `real_instance_count > 1` bail. Explicitly
  updated ONE shape test
  (`shape_transpile_async_imports_emits_suspending_wrap`) from
  `_suspend(async` to `_driver.suspend(async` — its commit
  message calls the update out — but did NOT update the two
  shape_* tests targeted by this scout, because those tests
  ran against multi-instance fixtures and were failing at the
  new bail before ever reaching the wrap-site assertion.

### 5.2 Assertion mechanism (verbatim from source)

Both failing tests use byte-string `.contains(...)`:

- `tests/transpile.rs:2226-2228`:
  ```rust
  assert!(js.contains(
      r#"_wasmImports["host:onnx-runtime/runtime@0.1.0"]["[method]session.run"] = _suspend(async (...args) => {"#
  ), "expected [method]session.run wrapped in _suspend(...)");
  ```
- `tests/transpile.rs:2469`:
  ```rust
  assert!(src.contains("_suspend(async (...args) => {"),
      "expected at least one nested-scope _suspend wrap");
  ```

Both are strict byte-string substring matches. No regex, no
capture. The full-line variant (line 2228) is the most brittle.

### 5.3 Sub-outcome determination

- **§5a** (Legacy `_suspend(async` shape was historic, PR 4
  re-emits it) — **FALSE**. PR 4's Option A discipline
  (§4.4) emits `_drivers[<i>].suspend(async …)`; the Legacy
  primitive is retained only for the `SuspendSite::Legacy`
  variant used by pre-PR-3.5a resource-drop / Implementer
  fall-through sites, not for `--async-imports`-matched wrap
  sites in transpile.
- **§5b** (Assertion pins a shape that never landed / no longer
  emits) — **TRUE** but partially. The `_suspend(async` shape
  WAS historic (PR1c → PR 3.5a Step 1) and did land, but is
  no longer produced by the current transpile emit under
  `--async-imports`. Tests are stale relative to the current
  `_driver.suspend(async` shape.
- **§5c** (Assertion is loose enough to match any of Legacy /
  LocalDriver / LocalDriverAt) — **FALSE**. The full-line
  match at 2228 pins `_suspend(async` verbatim; any prefix
  change (to `_driver.suspend(async` or `_drivers[<i>].
  suspend(async`) breaks it.

**Outcome: §5b — tests are stale.** The impl arc will need to
update both assertions to match whichever shape PR 4 lands.

### 5.4 D2 recommendation

Batches 65-69 update the two assertions to match Option A's
emitted shape:

- `tests/transpile.rs:2228`: replace the pinned line with a
  tolerant three-part `contains(...)` split so the exact
  consuming-instance index isn't hard-coded (avoids re-blessing
  the test every time the wiring extractor's global-ci
  numbering shifts):

  ```rust
  assert!(js.contains(r#"_wasmImports["host:onnx-runtime/runtime@0.1.0"]["[method]session.run"] = _drivers["#),
      "expected [method]session.run wrapped in _drivers[<i>].suspend(...)");
  assert!(js.contains(r#"].suspend(async (...args) => {"#));
  ```

- `tests/transpile.rs:2469`: replace `"_suspend(async"` with
  `"].suspend(async"` — matches both `_driver.suspend(async` and
  `_drivers[<i>].suspend(async` shapes, and also the pre-PR-4
  `_driver.suspend(async` (so the test can be updated in
  batch 66 *before* PR 4's `_drivers[<i>]` shape lands, and
  remains passing after).

The tolerant-substring update is the smallest defensible
patch. Total impact: ~4 lines across `tests/transpile.rs`.

## §6 Per-instance memory/realloc discipline audit

### 6.1 Current single-instance discipline

`src/emit/transpile.rs:5827-5849` — the `_implDriver` bind
site emits:

```js
const _backend = _selectSuspensionBackend(_instance);
const _memoryName = _instance.exports.memory ? "memory" : null;
const _reallocName = _instance.exports.cabi_realloc
                     ? "cabi_realloc"
                     : (_instance.exports.realloc ? "realloc" : null);
_implDriver = (_backend !== "none" && _SUSPENSION_BACKENDS[_backend])
    ? _SUSPENSION_BACKENDS[_backend].bindInstance(_instance, _memoryName, _reallocName, 16384)
    : { suspend: _suspend, invoke: _invoke, abortAndReset: () => {} };
```

Runtime naming-convention detection: `memory`, `cabi_realloc`,
`realloc`. No emit-side per-instance analysis.

### 6.2 Available emit-side data

`src/emit/transpile.rs:1118-1126` —
`CoreMemoryProv::Alias { instance_index, export_name }`
records per-scope memory-slot provenance. `ScopeWiring::
core_memory_provenance` is a `Vec<CoreMemoryProv>` per scope,
indexed by scope-local memory-slot number. To convert to a
per-global-core-instance map:

```rust
// (global_ci) → export_name (memory)
let mut mem_name_by_global: HashMap<u32, String> = HashMap::new();
for (scope_path, scope) in &wiring.scopes {
    for prov in &scope.core_memory_provenance {
        if let CoreMemoryProv::Alias { instance_index, export_name } = prov {
            let g = wiring.global_ci(scope_path, *instance_index)?;
            mem_name_by_global.entry(g).or_insert_with(|| export_name.clone());
        }
    }
}
```

Similar shape for realloc via `CoreFuncProv::Alias {
instance_index, export_name }` filtered to functions the emit
knows to be realloc-typed (via `resolve_realloc_alias` at
`:8672` in `detect_scope_primaries`). The scope-primary detector
already does the heavy lifting on realloc identification — its
output can be reused directly.

### 6.3 D3 / D4 recommendation

**D3 — per-instance memory identifier source:** Reuse
`detect_scope_primaries` output (`HashMap<Vec<u32>, ScopePrimary>`
at `:5678`), extended to also record every non-primary core-
instance's memory alias. Emit-time construction of a
`_memoryName` array:

```js
const _memoryNames = new Array(_instances.length);
_memoryNames[<primary_of_scope_a>] = "memory";      // from detect_scope_primaries
_memoryNames[<consumer_ci>]        = "memory";
// ... entries for every real Instantiate; runtime fallback for holes
```

**D4 — per-instance realloc identifier source:** Same pattern
via the realloc side of `ScopePrimary` (which already resolves
`realloc_export_name` + `realloc_global_ci` through
`resolve_realloc_alias`).

Fallback: for real Instantiates that don't appear in any scope-
primary's memory/realloc pair (e.g. auxiliary shim modules
with no canon-lift boundary), emit runtime detection at bind
time —

```js
const _memoryNames = [
    _instances[0]?.exports.memory ? "memory" : null,
    _instances[1]?.exports.memory ? "memory" : null,
    // ... one entry per _instances slot
];
```

The bind loop then reads `_memoryNames[i]`; slots that are
`null` skip `bindInstance` (or delegate to the JSPI backend
which ignores memory/realloc — see `src/marshal.rs:679`).

## §7 Decisions locked (D1–D5)

| Key | Decision |
|-----|----------|
| **D1** | Multi-consumer wrap discipline = **Option A (fail-loud)**. Emit a `bail!` with a fixture-hint message when a `--async-imports`-matched WIT surface has `>1` consuming core-instances. Empirically covers the entire current fixture corpus with zero real-world impact (§3.1). |
| **D2** | Test-assertion path = **§5b + tolerant substring update**. Batches 65-69 patch `tests/transpile.rs:2228 / :2469` to a three-part `contains()` split (`_drivers[` + `].suspend(async …`) so the exact global-ci index is not pinned. |
| **D3** | Per-instance memory identifier source = **reused `detect_scope_primaries` output** extended to per-instance level; emit-time `_memoryNames: Array<string|null>` populated from `CoreMemoryProv::Alias`; runtime naming-convention fallback for uncovered slots. |
| **D4** | Per-instance realloc identifier source = **same pattern via `ScopePrimary::realloc_export_name` + `realloc_global_ci`**; runtime fallback to `cabi_realloc` / `realloc` for uncovered slots. |
| **D5** | Backward-compat aliasing = **`const _driver = _drivers[<primary_global_idx>];` emitted immediately after the driver-bind loop**. The 24 existing test assertions across `tests/asyncify.rs` + `tests/jspi.rs` + `tests/transpile.rs` continue to match byte-invariantly for single-instance fixtures. Multi-instance wrap sites emit `_drivers[<consuming_i>].suspend(...)` explicitly (unaliased) since the consuming instance is not the primary in real adopt fixtures (the primary is the top-level guest that hosts `wasi:cli/run` or `tegmentum:ai/speech`; ORT is consumed by a nested wasi-nn-ort inference-provider module several scopes down). |

### 7.1 Additional discipline for the emit layer

`suspending_wrap` grows a new variant. The recommended enum
extension (per batch 63 §5.2):

```rust
pub(crate) enum SuspendSite {
    Legacy,
    LocalDriver,               // = _drivers[<primary>] alias (D5)
    LocalDriverAt(u32),        // = _drivers[<i>] for the resolved consuming ci
    ProviderDriver,
}
```

At each of the 7 transpile wrap sites (`:5571, :5592, :5615,
:6321, :6352, :6364, :6387` per batch 63 §5.1), the caller
resolves the consuming ci via the new
`resolve_wit_import_to_consumers` inverse pass (§3.3):

- 0 consumers → `SuspendSite::Legacy` (fall-through to module-
  scope `_suspend(...)` — should not occur under normal flows;
  a safety net).
- 1 consumer → `SuspendSite::LocalDriverAt(<i>)` — direct-index
  emit; or `SuspendSite::LocalDriver` when `<i>` == primary
  (byte-invariance for single-instance fixtures).
- 2+ consumers → **bail!** per D1.

## §8 Refined effort estimate

Batch 63's §7 estimated 6 batches, ~245-590 lines Rust,
1-2 snapshot reblesses. D1 (Option A) shrinks Phase E
significantly — the multi-consumer branch is a single `bail!`
+ error string, not a discipline-choice arc. D2 (tolerant
substring) makes Phase F a 4-line test patch, not a
reblessing exercise.

| Phase | Batch 63 estimate | This sub-scout's refinement | Delta |
|-------|-------------------|-----------------------------|-------|
| A (inverse map pass) | 60-100 lines | 30-40 lines (simpler than batch 63 assumed — the inverse map is direct and doesn't need aggregate-flattening) | −30-60 |
| B (SuspendSite enum + wrap-site wiring) | 30-60 lines | 30-60 lines (unchanged) | 0 |
| C (per-instance `_drivers` array + bind loop) | 80-150 lines | 100-160 lines (D3/D4 layered onto `detect_scope_primaries` reuse; slight bump for the per-instance memory-name table emit) | +20 |
| D (wrap-site rewiring at 7 sites + export auto-wrap) | 40-80 lines | 40-80 lines (unchanged) | 0 |
| E (multi-consumer discipline) | 30-100 lines | **5-10 lines** (Option A = single `bail!`) | −25-90 |
| F (test-assertion updates) | 5-15 lines | **4-6 lines** (tolerant substring, no rebless) | −1-9 |
| G (optional multi-instance blessed fixture) | 500-1500 fixture lines | Deferred — the two failing shape_* tests + a `9X-transpile-multi-instance` runtime round-trip probe under a synthesized 2-instance WAT would cover the shape at 100-200 lines. |

**Refined total (A-F):** ~210-360 lines Rust, ~4-6 lines test
patch, 1 snapshot rebless (`9X-jspi-dual/bindings.mjs`).
Batch 63's `~245-505` upper bound trims to **~360** with the
Option A + §5b decisions locked. Below-estimate outcome is
achievable if the wiring inverse-map pass reuses
`emission_order` iteration exactly (no fresh walker).

### 8.1 New witness needs

- **Multi-consumer bail witness.** A hand-authored 2-instance
  WAT where two core modules import the same `(imp_mod,
  imp_field)` pair, transpiled under `--async-imports
  <matching>`, must produce the D1 bail with the fixture-hint
  message. ~30-50 lines fixture + 15-20 lines test.
- **Aliasing witness.** A single-instance fixture under
  `--async-imports` emits `const _driver = _drivers[<primary>];`
  after the bind loop; 5-10 lines test.
- **`_memoryNames` / `_reallocNames` witnesses.** Emit-side
  assertion that the arrays populate correctly for a 2-instance
  fixture where the two instances use DIFFERENT memory export
  names (e.g. one uses `memory`, one uses `linear_memory` — a
  hand-authored WAT probing the naming-convention fallback);
  10-15 lines test.

Total new witness cost: ~60-100 test lines + 30-50 fixture
lines. Fits under batches 65-69.

## §9 Cross-links + recommendations for batch 65+

- Batch 63 main scout —
  `docs/design-async-phase-b-pr4-per-instance-driver-map-scout.md`
  §4.3 (multi-consumer gap), §5.7 (stale assertions), §7.A
  (this sub-scout), §7.B (per-instance memory/realloc). All
  three open questions resolved above.
- Batch 63 §10 cross-links — the fictional docs
  `design-pr3.5-consumer-implementer-asyncify.md` and
  `design-pr4-dual-mode.md` referenced by
  `src/emit/transpile.rs:5473-5474` should be repointed to
  `docs/design-async-phase-b.md` §"Instance binding — driver
  map" `:662-777` (the 2026-08-20 amendment at :695-755 is the
  live design authority). Include the repoint in whichever
  batch first modifies that comment block (batch 65 A or
  batch 66 D, per batch 63 §9.1).
- `docs/design-async-phase-b.md` — the design's §"Instance
  binding — driver map" v1 sketch at :675-686 emits `_drivers`
  unconditionally (no aliasing). D5 (this scout) recommends
  emitting the `_driver` alias alongside `_drivers` for
  backward-compat. Batch 67 (Phase C) should extend the amend-
  ment log at :695-755 with a "D5 aliasing" paragraph.
- `[[snapshot-delta-projection-flaw]]` — the single-instance
  aliasing decision (D5) collapses the projected 24-assertion
  churn (batch 63 §5.6) to zero. Snapshot delta is confined to
  `9X-jspi-dual/bindings.mjs` (single-instance fixture
  migrates to `_drivers[0]` shape + alias line) and possibly
  the new 2-instance witnesses added under §8.1.
- `[[batch-9-scope-drift-latent-defect-cascade]]` — the fail-
  loud discipline (D1) explicitly probes the multi-consumer
  activation path from batch 68 forward. First actual multi-
  consumer fixture will exercise a code path never triggered
  before; batch 68 should include a hand-authored WAT that
  activates the bail to lock the message + fixture-hint text
  (per the §8.1 "multi-consumer bail witness").
- Batch 61 Gc consumer fail-loud precedent (commit `0da0b1d`)
  — D1's bail message can mirror the Gc bail's discipline
  (name the feature, name a doc pointer, name a workaround).

### 9.1 Batch sequencing recommendation (refined)

Given D1-D5 lock the design decisions batch 63 flagged open,
the 6-batch arc from batch 63 §9.1 remains structurally
correct but is smaller than projected:

- **Batch 65 (Phase A).** New `populate_wit_import_consumers`
  pass + inverse-map API + 2-3 witnesses. ~30-40 lines Rust
  + ~15-20 test lines. Zero snapshot delta.
- **Batch 66 (Phase B + D).** `SuspendSite::LocalDriverAt(u32)`
  enum extension + wrap-site wiring at 7 transpile sites +
  export auto-wrap. ~70-140 lines Rust. Zero snapshot delta
  (Consumer path unchanged; transpile still bailed until
  batch 67). Bundle the §5.4 D2 tolerant-substring test
  update here so batch 67's bail-lift doesn't unblock a
  still-stale assertion.
- **Batch 67 (Phase C + D5).** Rewrite `_driver` façade + bind
  as `_drivers[i]` array + emit the `const _driver = _drivers[
  <primary>];` alias. Lift the bail at `:5484`. Snapshot
  rebless of `9X-jspi-dual/bindings.mjs`. ~100-160 lines Rust.
- **Batch 68 (Phase E + witnesses).** Land D1's fail-loud bail
  + author the multi-consumer witness WAT (§8.1). Verify the
  two failing shape_* tests now pass on JSPI hosts (`node
  --experimental-wasm-jspi` or Node 26+). ~30-50 lines Rust,
  ~30-50 fixture lines, ~15-20 test lines.
- **Batch 69 (optional — extended witnesses).** `_memoryNames`
  / `_reallocNames` naming-convention-fallback witness + a
  cross-backend two-instance witness (per batch 63 §8.1
  scope-drift lesson). ~40-60 lines test + 30-50 fixture
  lines.

**Total refined:** ~230-390 lines Rust, ~60-100 test lines,
30-100 fixture lines, 1 snapshot rebless. Down from batch 63's
~245-505 line upper bound + optional 500-1500 fixture-lockdown.

### 9.2 Things the sub-scout did NOT resolve

- **Aliasing scope.** D5 pins `_driver = _drivers[<primary>]`
  as an unconditional emit. Whether to *also* keep exposing
  `_driver` on `Object.defineProperty(_exports, "_driver", …)`
  (as the current single-instance code does at `:5936-5964`)
  or upgrade the export shape to `_exports._drivers` (an
  array) is orthogonal to the wrap-site story. Batch 67 makes
  the call; the answer determines whether external callers
  who reach into `_exports._driver.abortAndReset()` continue
  to work (they should — batch 63 §8.1 flagged this as a fan-
  out risk).
- **`_selectSuspensionBackend(_instance)` per-instance vs
  per-emit-run.** Under PR 4, `_selectSuspensionBackend` is
  called N times inside the bind loop (once per real
  Instantiate). If N is large and JSPI is available, the loop
  wastes N `isAvailable` calls. Not a correctness issue;
  optional Phase G perf pass.
- **`abortAndReset` fan-out.** The single-driver façade's
  `abortAndReset` currently reaches ONE `_implDriver`. Under
  PR 4 it becomes `_drivers.forEach(d => d?.abortAndReset())`.
  Semantically obvious but not covered by any current test —
  batch 68's witness set should include a fan-out probe.

## §10 Cargo test summary

```
$ cargo build && cargo test -q
# ... 439 passed / 0 failed / 0 ignored ...
```

Sum: 220 + 29 + 5 + 4 + 6 + 3 + 10 + 9 + 73 + 53 + 27 = **439
passed / 0 failed / 0 ignored** at branch head
(`755fe08` + this scout doc add).

Same baseline as batch 63 §11 (the two shape_* tests skip via
the worktree-based fixture-absence early-return branch at
`tests/transpile.rs:541-553`, i.e. the `../cognition/` sibling
path doesn't resolve from a `.claude/worktrees/*` subdirectory
even though the fixture files exist at
`/Users/zacharywhitley/git/cognition/web/public/adopt/`). This
scout confirmed the fixtures at their absolute path via
`wasm-tools print` — the multi-consumer count in §3.1 and the
instance count in §2.3 are measured against the real bytes,
not the worktree-invisible skip path.

## §11 Report — for parent agent

- **D1** = Fail-loud on multi-consumer (§4.4). Empirically
  covers 100% of current fixture corpus.
- **D2** = §5b — tests are stale; batches 65-69 update to
  tolerant-substring pattern (~4-6 lines test patch).
- **D3/D4** = Reuse `detect_scope_primaries` output extended
  to per-instance level; runtime naming-convention fallback
  for uncovered slots.
- **D5** = `const _driver = _drivers[<primary>]` alias
  preserves 24 existing test assertions byte-invariantly.
- **Multi-consumer count in fixture corpus** = ONE per
  `--async-imports`-matched WIT surface across both failing
  fixtures. Multi-consumer case does not materialise; D1's
  bail is a future-work signal, not a current constraint.
- **Refined effort** = ~230-390 lines Rust, ~60-100 test
  lines, ~30-100 new fixture lines, 1 snapshot rebless.
  Trims batch 63's projection by ~15-30% on the Rust side
  and by ~500-1500 lines on the fixture side (Phase G
  becomes optional and much smaller).
- **Unexpected simplification**: D1 collapses to a 5-10 line
  `bail!` — the multi-consumer concern was a theoretical
  concern from the design, not a fixture-corpus one. Batch
  63's §7 Phase E "30-100 lines" projection was upper-bounded
  by the assumption of a live multi-consumer case; the sub-
  scout demoted that from live-blocker to future-work-signal.
- **Repoint needed**: `src/emit/transpile.rs:5473-5474`'s
  reference to the fictional
  `design-pr3.5-consumer-implementer-asyncify.md` /
  `design-pr4-dual-mode.md` docs must be updated to point at
  `docs/design-async-phase-b.md` §"Instance binding — driver
  map" `:662-777` (with the 2026-08-20 amendment at :695-755
  being the live authority). Bundle into whichever batch first
  edits this comment block.
