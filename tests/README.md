# Tests

Corpus and harness layout (plan §25, §26). Populated across milestones.

```
tests/
├── fixtures/       hand-authored components (00-empty ... 30-fiji-minimal)
├── differential/   WasmCM vs native Wasmtime Component execution
├── conformance/    the golden corpus, run against every adapter
├── endive/         end-to-end runs through the Endive adapter
└── fuzz/           parser, validator, canonical layout, lift/lower
```

Every supported engine adapter runs the same conformance corpus. See
plan §26 for the full 31-item matrix.

## Acceptance suites we run against

WasmCM is validated against external test corpora at every stage of
maturity. All are Apache-2.0 or compatibly licensed; we vendor with
attribution in `tests/fixtures/NOTICES`.

- **Wasmtime Component Model test suite** — the authoritative
  differential oracle (plan §23). This is the acceptance target for the
  full runtime:
  - `crates/wit-component/tests/components/` — component fixtures used
    by wit-component's own tests.
  - `tests/misc_testsuite/component-model/*.wast` — Wasmtime's own CM
    validation and adapter tests.
  - `crates/component-macro/tests/expanded/` — canonical
    bindings-generation outputs; useful as *reference decoding output*
    for a golden differential in Milestone 1.
- **wasm-tools component test suite** — `tests/cli/component-model/*.wast`
  from bytecodealliance/wasm-tools. The de-facto reference corpus for
  Component Model text-format construction and roundtrip. Milestone 1
  reuses several of these fixtures (see corpus research in
  [`../docs/milestones/m1-artifacts/research-corpus.md`](../docs/milestones/m1-artifacts/research-corpus.md)).
- **WebAssembly core spec testsuite** — `WebAssembly/spec/test/core`.
  Not directly relevant to Component Model, but every core-engine
  adapter (mock, Wasmtime-core, Endive) inherits core-Wasm conformance
  from its underlying engine.
- **wit-bindgen test runtime** — `tests/runtime/{strings,lists,records,…}/`
  from bytecodealliance/wit-bindgen. Real components exercising each
  WIT type kind; useful for canonical ABI conformance.

## Acceptance ordering

- **Milestone 1 (parser + validator):** the 12 seed fixtures plus a
  hand-crafted invalid corpus. As soon as `wasmcm inspect` is stable,
  additionally run parse+validate over Wasmtime's and wasm-tools' CM
  corpora — for every file Wasmtime's `wasm-tools validate` accepts,
  `wasmcm validate` must also accept, and vice versa.
- **Milestones 3–7 (canonical ABI + resources + composition):**
  differential execution against native Wasmtime Component execution
  per plan §23. Same corpus, same inputs, compare results / traps /
  side effects.
- **Milestone 8 (Endive):** the same corpus, executed through the
  Endive adapter.

Status: empty. Milestone 1 seeds the first fixtures.
