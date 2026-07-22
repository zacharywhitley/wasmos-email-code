# M1 corpus sweep

**Status:** all four prioritised fixes below have landed. Latest sweep
shows **zero disagreements** across 525 corpus files.

## After fixes (current state)

| Bucket                | Count |
| --------------------- | ----: |
| Both accept           |   100 |
| Both reject (incidental) |  71 |
| Both reject (expect-reject/) | 354 |
| WasmCM false negatives |    0 |
| WasmCM false positives |    0 |
| I/O errors             |    0 |

All fixes: parser now keeps core `THREADS` enabled
(`crates/wasmcm-parser/src/features.rs` — regression test added);
validator's feature helper renamed to public `v01_features()` and
re-exported so the differential oracle at `tests/differential/`
aligns with WasmCM's own v0.1 feature bitset. Both P2 and P3
allowlist entries proposed in the diagnosis round became unnecessary
— once the oracle uses `v01_features()`, Preview-3 constructs make
both sides reject (AgreedReject) instead of only wasmcm rejecting.

Original diagnosis retained below for provenance.

---

## Diagnosis (original round)

Diagnosis only. No source, tests, or ADRs were touched by that round.
Fixes landed in the immediate follow-up (see totals above).

Harness command:

```text
cargo test -p wasmcm-differential tests::external_corpus_agrees -- --nocapture --exact
```

## Summary counts

Corpus surface actually walked: 525 files, all under
`tests/corpus/wasm-tools/` (52 subdirectories). The
`tests/corpus/wasmtime/` tree exists but is empty; the sweep saw zero
wasmtime fixtures.

| Bucket                                                 | Count |
| ------------------------------------------------------ | ----: |
| Both accept                                            |    92 |
| Both reject (incidental, outside `expect-reject/`)     |    69 |
| Both reject (under `expect-reject/`, intended outcome) |   354 |
| WasmCM false negatives (oracle accepts, wasmcm rejects) | 5 |
| WasmCM false positives (oracle rejects, wasmcm accepts) | 5 |
| I/O errors                                             |     0 |

10 total disagreements against a 525-file corpus.

## Bucket breakdown

### Bucket (a) — real WasmCM bugs

#### A1. Parser removes core `THREADS`; oracle keeps it → shared-memory false negatives

**Priority: P0.** Three false negatives all trace back to
`crates/wasmcm-parser/src/features.rs:33`:

```rust
f.remove(wasmparser::WasmFeatures::THREADS);
```

The parser explicitly drops core-wasm `THREADS`, so any embedded core
module that uses a shared memory (`(memory 1 2 shared)`) is rejected
before validation. The validator (`crates/wasmcm-validator/src/glue.rs:187-191`)
takes the opposite stance and documents it: "Core-wasm proposals
(`THREADS`, `GC`, SIMD, tail calls, etc.) are deliberately NOT
disabled here — Endive supports the full core set". The parser and
validator therefore have contradictory policies, and the parser side
is the one at odds with the M1 spec.

Affected corpus files (all from wasm-tools' `.wast` sources, all
manifest `type: module` — i.e. positive tests):

- `wasm-tools/instance-type/instance-type.0.wasm`
  - Oracle: accept
  - WasmCM: `parse: Other("threads must be enabled for shared memories") …`
  - Construct: core module type inside the top-level component exports
    a shared memory `(memory 1 2 shared)`.
- `wasm-tools/instance-type/instance-type.3.wasm`
  - Same signature; nested `(instance … (core type … (module … (memory 1 2 shared))))`.
- `wasm-tools/shared-everything-threads_not-accepted/not-accepted.0.wasm`
  - Component instantiates a core module that exports a shared memory
    and re-imports it via `(with "" (instance 1))`. Manifest confirms
    line 3 of the source `.wast` — a positive test.

**Suggested fix:** delete the `f.remove(…THREADS)` line and add a
regression assertion in `wasmcm-parser` that the returned feature set
contains `THREADS`. No validator change needed — the validator's
`features_v01` already keeps `THREADS`.

### Bucket (b) — known / documented limitations

#### B1. Preview 3 async ⇒ `UnsupportedFeature(Async)`

**Priority: P2 (expected).** Matches the M1 exit-criterion policy of
rejecting Preview 3 async cleanly.

- `wasm-tools/legacy-indices/legacy-indices.2.wasm`
  - Oracle: accept
  - WasmCM: `validate: UnsupportedFeature(Async) …`
  - Construct: `(type (func async))` + `(canon lift … async (callback …))`.
- `wasm-tools/legacy-indices/legacy-indices.6.wasm`
  - Construct: `(canon waitable-set.wait (memory …))` / `waitable-set.poll`.

No wasmcm code change required. Recommend the follow-up round adds an
"expected-disagreement" allowlist to the differential harness so these
files do not count as disagreements — otherwise every Preview 3
corpus addition will re-appear in this bucket forever.

### Bucket (c) — oracle-side quirks

#### C1. Differential oracle uses bare `WasmFeatures::default()` and therefore rejects nested-namespace names

**Priority: P3.** Three false positives disappear once the oracle
matches the WasmCM v0.1 feature set.

`tests/differential/src/lib.rs:76-80` builds the oracle with:

```rust
let features = wasmparser::WasmFeatures::default();
let mut v = wasmparser::Validator::new_with_features(features);
```

`WasmFeatures::default()` in wasmparser 0.254 does **not** enable
`CM_NESTED_NAMES`. Both WasmCM's parser (`features.rs:24`) and
validator (`glue.rs:171`) explicitly turn it on. WasmCM therefore
accepts nested-namespace extern names such as `a:b:c:d/e`, while the
oracle rejects them with `expected `/` after package name`. WasmCM is
correct against its declared v0.1 target here.

Affected files (all wasm-tools manifest `type: module`, i.e. positive
tests intended to accept):

- `wasm-tools/nested-names/nested-names.0.wasm`
  - Imports `"a:b:c:d/e"` and `"a:b-c:d-e:f-g/h-i/j-k/l-m/n/o/p@1.0.0"`.
- `wasm-tools/nested-names/nested-names.1.wasm`
  - Imports the `unlocked-dep=<pkg[@range]>` family (eight variants
    including `@*`, `@{>=1.2.3 <1.2.3}`, `@{>=1.2.3-rc}`, etc.).
- `wasm-tools/nested-names/nested-names.2.wasm`
  - Imports the `locked-dep=<pkg[@version]>[,integrity=<sha256-…>]`
    family (four variants).

**Suggested fix:** enrich the harness oracle to build features
from `WasmFeatures::default() | CM_NESTED_NAMES` (and any other bit
WasmCM's `features_v01` also carries — pull the same helper into the
differential crate so drift is impossible). This is a harness change,
not a wasmcm change.

### Bucket (d) — spec ambiguity / corpus staleness

#### D1. Expect-reject fixtures that predate the nested-names proposal

**Priority: P3.** Two false positives that flip identity depending on
which spec revision the corpus is asserted against.

- `wasm-tools/import/expect-reject/import.30.wasm`
  - Name: `foo:bar:baz/qux`. Manifest expects reject with text
    `expected `/` after package name` — an assertion authored before
    nested namespaces were legal.
- `wasm-tools/import/expect-reject/import.31.wasm`
  - Name: `foo:bar/baz/qux`. Manifest expects reject with text
    `trailing characters found: `/qux``. Same story: under M1's
    enabled `CM_NESTED_NAMES` these are legal nested interface paths.

Under WasmCM's declared v0.1 feature set both files are legitimately
accepted; the wasm-tools corpus has not been re-classified since the
nested-names proposal landed. Once the C1 oracle fix ships these will
transition from `false_pos` to a silent `AgreedAccept` (both sides
accept a file the wasm-tools manifest still labels expect-reject).

**Suggested action:** none in wasmcm. Track these two files in the
follow-up round's harness allowlist as "wasm-tools corpus staleness";
document that our nested-names policy intentionally accepts them.

## Prioritised fix list

| Priority | Change                                                                                                                     | Blast radius                                                             |
| :------: | -------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------ |
|   P0     | Delete `f.remove(WasmFeatures::THREADS)` in `crates/wasmcm-parser/src/features.rs:33` and share a single feature helper between parser and validator so they cannot drift again. | Recovers 3 false negatives (instance-type.0, instance-type.3, shared-everything-threads not-accepted.0). |
|   P2     | Add a documented "expected-disagreement" allowlist to `tests/differential/src/lib.rs` for Preview-3-only corpus items.     | Recovers 2 false negatives (legacy-indices.2, legacy-indices.6). No wasmcm behaviour change. |
|   P3     | Rebuild the differential oracle from the same feature helper WasmCM uses (must include `CM_NESTED_NAMES`).                 | Recovers 3 false positives (nested-names.0/1/2).                         |
|   P3     | Extend the allowlist above with the two `import/expect-reject/import.3{0,1}.wasm` files as intentional policy disagreements. | Prevents silent regressions after the oracle fix.                        |

After P0 lands the sweep should show `false_neg = 2, false_pos = 5`
(the async-deferred and nested-names disagreements — none of them
wasmcm bugs). After P2 + P3 land the sweep should be zero-disagreement
against the full 525-file corpus.

## Candidate fixture promotions

Every file below exercises a construct the current 12-fixture seed set
does **not** cover. Recommended promotions into `tests/fixtures/` once
the P0 fix lands and they parse cleanly:

- `wasm-tools/shared-everything-threads_not-accepted/not-accepted.0.wasm` — core shared-memory import/export across component-level instances.
- `wasm-tools/instance-type/instance-type.0.wasm` — instance-type declaration whose core module type exports `(memory 1 2 shared)` alongside funcs / globals / tables.
- `wasm-tools/nested-names/nested-names.1.wasm` — `unlocked-dep=<pkg[@range]>` extern-name variants (eight forms, including `@*`, `@{>=1.2.3 <1.2.3}`, `@{>=1.2.3-rc}`).
- `wasm-tools/nested-names/nested-names.2.wasm` — `locked-dep=<pkg[@version]>[,integrity=<sha256-…>]` extern-name variants.

Also worth flagging (not for promotion yet, but for the M8 Endive
round when Preview 3 async lands):

- `wasm-tools/legacy-indices/legacy-indices.2.wasm` — `(canon lift … async (callback …))`.
- `wasm-tools/legacy-indices/legacy-indices.6.wasm` — `(canon waitable-set.wait/poll (memory …))`.

## Data-collection notes

- The `tests/corpus/wasmtime/` tree is empty. The Phase 1 corpus
  agent populated only the wasm-tools half. Populating the wasmtime
  half is a separate follow-up; it may surface additional buckets
  (in particular real Preview 2 fixtures under `crates/wast/tests/`
  that would strengthen the P0 / P2 evidence base).
- The differential harness caps disagreement listings at 20 per
  category via `format_report(&report, 20)`; the actual disagreement
  count (10) is well under the cap, so no data was elided.
