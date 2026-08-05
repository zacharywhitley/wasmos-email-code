# Known upstream wasmtime issues this suite currently trips on

Every entry below is a distinct wasmtime bug or feature-gap that
`tests/parse_suite.rs`'s `EXPECTED_FAILURES` list masks. All were
observed against `wasmtime = 47.0.2` on `aarch64-apple-darwin` with
every `Config::wasm_*` proposal method turned on (see the comment
block above the `Config` builder in the harness for the exact list
and the three drops).

Reproduce any single row via:

```sh
cd tests/wasm-cm-parse-suite
WASMCM_DUMP_ALL_FAILURES=1 cargo test wast_cm_parse_suite -- --nocapture --test-threads=1
```

Status on every entry: **Not filed upstream — record only.**

## Verified against standalone binaries

Two representative issues (the GC panic and the canon-names parser gap)
were reproduced against **standalone** `wasm-tools 1.254.0` +
`wasmtime 47.0.2` binaries — no harness code involved — on
2026-08-04. This proves both are wasmtime bugs and not artefacts of
the harness's `catch_unwind` handling, feature-set choice, or
`wast`-crate byte encoding.

**GC panic reproducer** (single-file, ~15 seconds):

```sh
# Take the first component in gc/list-types.wast
awk 'NR>=3 && NR<=14' tests/wasm-cm-parse-suite/wast/gc/list-types.wast \
  > /tmp/first.wat
wasm-tools parse /tmp/first.wat -o /tmp/first.wasm
wasm-tools validate /tmp/first.wasm    # ✓ VALID
wasmtime compile -W gc=y,component-model-gc=y /tmp/first.wasm -o /tmp/out.cwasm
# → thread 'main' panicked at crates/environ/src/compile/module_types.rs:561:65:
#     no entry found for key
```

**Parser-gap reproducer** (single-file, ~15 seconds):

```sh
awk 'NR>=3 && NR<=12' tests/wasm-cm-parse-suite/wast/canon-names.wast \
  > /tmp/first.wat
wasm-tools parse /tmp/first.wat -o /tmp/first.wasm
wasm-tools validate --features cm-canon-names /tmp/first.wasm    # ✓ VALID
wasmtime compile -W component-model=y,component-model-implements=y /tmp/first.wasm \
  -o /tmp/out.cwasm
# → Error: failed to parse WebAssembly module
#     Caused by: invalid leading byte (0x1) for name option (at offset 0x25)
```

Version-skew was ruled out: wasm-tools 1.254.0's own encoder produced
the bytes and its own validator accepted them; wasmtime 47.0.2's
internal wasmparser 0.252.0 is what fails / panics.

---

## GC `module_types.rs:561` panic on component-gc lowerings

Wasmtime version affected: `47.0.2`

Symptom: `catch_unwind` reports `wasmtime PANICKED during validate
(upstream bug, not a spec mismatch): no entry found for key`.
Origin is
`wasmtime-environ-47.0.2/src/compile/module_types.rs:561:65`, reached
via `ComponentTypesBuilder::intern_type` while inlining a component
that lowers a component-model GC type (`list`, `option`, `record`,
`result`, `tuple`, `variant`, or a primitive-of-anyref/eqref/i31ref
family) through `canon lower ... gc (core-type $ty)`.

Affected corpus files (30 directives across 8 files):

- `wast/gc/list-types.wast`
- `wast/gc/option-types.wast`
- `wast/gc/primitive-types.wast`
- `wast/gc/record-types.wast`
- `wast/gc/result-types.wast`
- `wast/gc/tuple-types.wast`
- `wast/gc/variant-types.wast`

All directives on these files that use `canon lower ... gc (core-type
$ty)` hit the same panic. The subset `EXPECTED_FAILURES` records is
the exact line list; `KNOWN_UPSTREAM_ISSUES` groups them here.

Reproduce (single-file):

```sh
cd tests/wasm-cm-parse-suite
WASMCM_DUMP_ALL_FAILURES=1 cargo test wast_cm_parse_suite -- --nocapture --test-threads=1 2>&1 \
  | grep 'gc/primitive-types.wast'
```

Status: **Not filed upstream — record only.**

---

## `component/types.rs:670` `align_to` add-overflow on tuple-of-fixed-length-list

Wasmtime version affected: `47.0.2`

Symptom: `catch_unwind` reports `wasmtime PANICKED during validate
(upstream bug, not a spec mismatch): attempt to add with overflow`.
Origin is
`wasmtime-environ-47.0.2/src/component/types.rs:670:5` (the `align_to`
helper) called from `CanonicalAbiInfo::record` while computing the
tuple-type ABI info for a very-large fixed-length-list element count.

Affected corpus files (1 directive; currently observed only as a
mismatched-message on an `assert_invalid`, so **not** in
`EXPECTED_FAILURES`):

- `wast/fixed-length-lists.wast:41:2` — the corpus asserts
  `fixed-length list element count exceeds limit of 1073741824`
  and wasmtime's rejection comes as a panic instead of a validator
  error. Because the directive is an `assert_invalid` and the
  panic-path rejection counts as a rejection, we get a mismatched-
  message warning rather than a failure.

Reproduce:

```sh
cd tests/wasm-cm-parse-suite
WASMCM_DUMP_ALL_FAILURES=1 cargo test wast_cm_parse_suite -- --nocapture --test-threads=1 2>&1 \
  | grep 'fixed-length-lists.wast:41'
```

Status: **Not filed upstream — record only.** Listed here because a
bump could turn the panic into a real error, at which point the
mismatched-message warning may flip category — worth re-checking on
every wasmtime bump.

---

## Parser gap: invalid leading byte for name option (canon-names, implements)

Wasmtime version affected: `47.0.2`

Symptom: `wasmtime::component::Component::new: failed to parse
WebAssembly module: invalid leading byte (0xN) for name option (at
offset ...)`. Observed values of `N`: `0x1` (canon-names), `0x2`
(implements). wasm-tools' component encoder emits these leading bytes
for name-option variants that wasmparser 0.252.0 doesn't yet
recognise.

Affected corpus files (3 directives across 2 files):

- `wast/canon-names.wast:3`
- `wast/implements.wast:104`
- `wast/implements.wast:149`

Reproduce:

```sh
cd tests/wasm-cm-parse-suite
WASMCM_DUMP_ALL_FAILURES=1 cargo test wast_cm_parse_suite -- --nocapture --test-threads=1 2>&1 \
  | grep 'invalid leading byte'
```

Status: **Not filed upstream — record only.** These may or may not
be the same underlying bug — bytes 0x1 and 0x2 could be different
name-option variants added in successive spec versions.

---

## Parser gap: nested WIT extern names rejected as invalid

Wasmtime version affected: `47.0.2`

Symptom: `wasmtime::component::Component::new: failed to parse
WebAssembly module: import name `<name>` is not a valid extern name`.
Names of the shape `a:b:c:d/e`, `unlocked-dep=<a:b:c:d/e/f/g>`, and
`locked-dep=<a:b:c:d/e/f/g>` fail validation; wasmparser hasn't
caught up to the multi-level namespace shape wasm-tools now emits.

Affected corpus files (3 directives in 1 file):

- `wast/nested-names.wast:6`
- `wast/nested-names.wast:13`
- `wast/nested-names.wast:24`

Reproduce:

```sh
cd tests/wasm-cm-parse-suite
WASMCM_DUMP_ALL_FAILURES=1 cargo test wast_cm_parse_suite -- --nocapture --test-threads=1 2>&1 \
  | grep 'nested-names.wast'
```

Status: **Not filed upstream — record only.**

---

## Parser gap: async threading forms mis-decoded

Wasmtime version affected: `47.0.2`

Symptom: variety of low-level decode errors —
`unexpected end-of-file`, `section size mismatch`, `invalid leading
byte (0x2d) for canonical function`, `invalid boolean value` — when
parsing components that use async threading primitives
(`thread.resume-later`, `thread.suspend`, `thread.yield`,
`thread.index`). Possibly distinct bugs; same file, adjacent lines.

Affected corpus files (4 directives in 1 file):

- `wast/async/threading.wast:120`
- `wast/async/threading.wast:162`
- `wast/async/threading.wast:213`
- `wast/async/threading.wast:231`

Reproduce:

```sh
cd tests/wasm-cm-parse-suite
WASMCM_DUMP_ALL_FAILURES=1 cargo test wast_cm_parse_suite -- --nocapture --test-threads=1 2>&1 \
  | grep 'async/threading.wast'
```

Status: **Not filed upstream — record only.** These may be a single
bug that manifests differently at each directive's byte offset, or
several distinct bugs — unclear without deeper triage.

---

## Spec-vs-impl: async lower/task-builtins validator gaps

Wasmtime version affected: `47.0.2`

Symptom: `assert_invalid expected rejection matching `<spec-wording>`
but wasmtime accepted the module` — wasmtime's component-model
validator accepts three forms the spec (as encoded in the wasm-tools
1.254.0 corpus) requires to be rejected:

- `async/lower.wast:60` — lowering an async function that returns a
  string without a `realloc` canonical option (spec: `realloc` is
  required).
- `async/task-builtins.wast:332` — `(canon context.get i32 1)` (spec:
  immediate MUST be `0`).
- `async/task-builtins.wast:336` — `(canon context.set i32 1)` (same
  spec rule).

Reproduce:

```sh
cd tests/wasm-cm-parse-suite
WASMCM_DUMP_ALL_FAILURES=1 cargo test wast_cm_parse_suite -- --nocapture --test-threads=1 2>&1 \
  | egrep 'async/(lower|task-builtins).wast'
```

Status: **Not filed upstream — record only.** Each is a small
validator rule that hasn't landed yet.

---

## Config-knob gap: proposals with no first-class `Config::wasm_*` method in 47.0.2

Wasmtime version affected: `47.0.2`

Symptom: `wasmtime::component::Component::new: failed to parse
WebAssembly module: <thing> requires the <proposal-name> feature to
be enabled`, or `Unsupported feature: unsupported heap type
Abstract { shared: true, ty: Func }`. Cause: `wasmparser::WasmFeatures`
in 0.252.0 defines the underlying bitflag (`CM_VALUES`, `CM64`, the
shared-abstract-heap-type variants) but wasmtime 47.0.2's `Config`
does not expose them as first-class `wasm_component_model_values` /
`wasm_component_model_memory64` methods. Enabling them would require
`config.wasm_features(WasmFeatures::CM_VALUES | WasmFeatures::CM64,
true)` — deliberately avoided per this harness's "no runtime
workarounds" rule.

Affected corpus files (26 directives across 12 files):

- `wast/legacy-indices.wast:71` — shared abstract func heap type.
- `wast/memory64/context.wast` (3 entries) — 64-bit `context.get/set`.
- `wast/memory64/list.wast` — `cm64` memory-64 list lowering.
- `wast/memory64/memory64.wast` — `cm64` memory-64 canon.
- `wast/memory64/realloc.wast` — `cm64` realloc.
- `wast/memory64/resources.wast` (4 entries) — `cm64` resource-with-i64.
- `wast/memory64/string.wast` — `cm64` string lowering.
- `wast/memory64/waitable-set.wast` (2 entries) — `cm64` waitable-set.
- `wast/shared-everything-threads/not-accepted.wast:13` — shared
  abstract func heap type (same underlying wasmparser gap as
  `legacy-indices.wast:71`).
- `wast/values/start.wast` (2 entries) — CM `value`s in start funcs.
- `wast/values/values.wast` (9 entries) — CM `value`s generally.

The list of proposal names wasmtime 47 does not expose as first-class
methods (as of this recording):

- `wasm_component_model_values` — the CM `value`s proposal
  (`WasmFeatures::CM_VALUES` bitflag).
- `wasm_component_model_memory64` — the CM 64-bit proposal
  (`WasmFeatures::CM64` bitflag). NB: `wasm_memory64(true)` covers
  core memory-64, not the component-model 64-bit types.
- Shared-abstract-heap-type coverage inside
  `wasm_shared_everything_threads(true)` (leaves the
  `Abstract { shared: true, ty: Func }` heap-type variant marked
  as `Unsupported feature` even with the flag on).

Reproduce:

```sh
cd tests/wasm-cm-parse-suite
WASMCM_DUMP_ALL_FAILURES=1 cargo test wast_cm_parse_suite -- --nocapture --test-threads=1 2>&1 \
  | egrep '(memory64|values|shared-everything-threads|legacy-indices)'
```

Status: **Not filed upstream — record only.** These are almost
certainly expected wasmtime-47 gaps — the corresponding proposals
were still stabilising in the 47 series. Bumping wasmtime should
close most of them; re-run and delete matching `EXPECTED_FAILURES`
entries when it does.

---

## Feature-gate inversion (harness posture, not a wasmtime bug)

Wasmtime version affected: `47.0.2` (structural — will persist
across wasmtime bumps as long as the harness stays "all proposals
on").

Symptom: `assert_invalid expected rejection matching `<X> requires
the <proposal> feature` but wasmtime accepted the module`. The corpus
contains directives designed to verify that a proposal is *gated off*
when the feature isn't enabled; our all-on config unavoidably
accepts them. This is not an upstream bug — it's a consequence of
this harness's own posture. Listed here for symmetry.

Affected corpus files (4 directives in 2 files):

- `wast/async/futures.wast:155`
- `wast/async/futures.wast:189`
- `wast/async/streams.wast:146`
- `wast/async/streams.wast:181`

Reproduce:

```sh
cd tests/wasm-cm-parse-suite
WASMCM_DUMP_ALL_FAILURES=1 cargo test wast_cm_parse_suite -- --nocapture --test-threads=1 2>&1 \
  | egrep '(more async builtins)'
```

Status: **Not filed upstream — record only.** Structural to the
harness; will only disappear if the harness gains a per-directive
proposal-toggle policy.
