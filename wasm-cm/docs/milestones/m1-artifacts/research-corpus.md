I have enough concrete data. Producing the deliverable.

---

# Real-world component.wasm samples for WasmCM Milestone 1

## Landscape summary

The Component Model ecosystem has **no widely published prebuilt `.wasm` corpus** — every serious project either checks in `.wat`/`.wast` source and reassembles at test time, or uses a generator that downloads a canonical suite. So Milestone 1 has two viable acquisition paths:

1. **Textual fixtures reassembled with `wasm-tools parse`** — the wasm-tools `tests/cli/component-model/*.wast` files are the de-facto reference corpus. They exist in checked-in source form, cover every shape enumerated in plan §26 items 00-13, and reassemble deterministically. `roastedroot/endive-cm`'s `cm-test-gen-plugin` already treats this suite as authoritative — good precedent for WasmCM.
2. **Pipeline-built components** — for the "real-world larger components" portion of the exit criterion, we assemble our own via `wit-bindgen` + `wasm-tools component new`, or run `componentize-py`/`javy` locally.

## Candidate corpus (accessible today)

| Source | File / directory | Approx size | Shape / notable structure | Access |
|---|---|---|---|---|
| wasm-tools | `tests/cli/component-model/empty.wast` | 103 B | Empty component; smallest valid header | git clone / gh api |
| wasm-tools | `tests/cli/component-model/example.wast` | 484 B | Toy import+export scalar function | git clone |
| wasm-tools | `tests/cli/component-model/definedtypes.wast` | 3.0 KB | All 13 §26 shapes (bool..enum..variant..list..tuple..flags..option..result) in one component | git clone |
| wasm-tools | `tests/cli/component-model/func.wast` | 4.4 KB | Many function-parameter arities and result shapes | git clone |
| wasm-tools | `tests/cli/component-model/import.wast` / `export.wast` | 10 KB / 1.5 KB | Import/export ascription, aliasing | git clone |
| wasm-tools | `tests/cli/component-model/instantiate.wast` | 23 KB | Nested-component instantiation, argument passing | git clone |
| wasm-tools | `tests/cli/component-model/resources.wast` | 30 KB | Resources, `own`/`borrow`, dtors | git clone |
| wasm-tools | `tests/cli/component-model/fixed-length-lists.wast` | 2.4 KB | `list<T, N>` (preview 3) | git clone |
| wasm-tools | `tests/cli/component-model/alias.wast`, `nested-names.wast`, `virtualize.wast` | 7-8 KB each | Alias chains, virtualization, component-of-component | git clone |
| wasm-tools | `tests/cli/component-model/async/{abi,futures,streams,lift,lower}.wast` | 2-30 KB each | Preview 3 async: futures, streams, task builtins | git clone |
| wit-bindgen | `tests/runtime/{strings,lists,records,variants,options,results,numbers,flags,many-arguments,resources,resource_aggregates,list-in-variant,flavorful}/` | source only | One directory per shape; produces a real component per test | git clone; must build |
| wasmtime | `tests/misc_testsuite/component-model/*.wast` | varies | Adapter, aliasing, canonicalize, resource lifecycles used to validate Wasmtime itself | git clone |
| wasmtime | `crates/component-macro/tests/expanded/{empty,char,conventions,dead-code,direct-import}.rs` | 6-56 KB | Not `.wasm` — generated Rust bindings kept in-tree; useful as *reference decoding output* for a golden differential | git clone |
| WebAssembly/component-model | `design/mvp/canonical-abi/{definitions.py,run_tests.py}` | — | Reference lift/lower semantics, not distributable `.wasm` | git clone |
| WebAssembly/wasi-http | `wit-0.2.x/`, `wit-0.3.0-draft/` | — | Preview-2 WIT world for `wasi:http/proxy`; needs adapter+bindings to become a component | git clone |
| componentize-py | `examples/{cli,http,matrix-math,sandbox}/` | 5-20 MB built | Python-runtime-embedded components; heavyweight but real-world | git clone; must build |
| Javy | `bytecodealliance/javy` release binaries | — | JS→component compiler; produces components in the 200 KB–2 MB range for small JS | binary download + local `javy build` |
| roastedroot/endive-cm | `wasm-tools/src/test/resources/example.wit`; `cm-test-gen-plugin` | small | The parser project has no prebuilt corpus — its Maven plugin downloads wasm-tools' suite. Signal: reuse wasm-tools' corpus | git clone |

Sources like `bytecodealliance/wasi` and `WebAssembly/wasi-*` distribute WIT worlds, not compiled components. `warg` / `wac` / `component-registry-index` are composition tooling — they produce components from other components, not a distributable seed corpus.

## Test-vector generators

Three usable paths, in order of authoring cost:

1. **`wasm-tools parse foo.wat -o foo.wasm`** — component-flavored `.wat` has been first-class since 2023. This is exactly what the wasm-tools test suite relies on. Fastest way to hand-author §26 items 00-13; a fixture is 20-80 lines of text.
2. **`wasm-tools component embed types.wit --world W core.wasm > embed.wasm && wasm-tools component new embed.wasm -o comp.wasm`** — the canonical pipeline when you want to start from a core module + a WIT world. Optional `--adapt wasi_snapshot_preview1=…` for a preview-1 module.
3. **`wac plug`/`wac compose`** — composes existing components. Useful for the "nested components" fixture without hand-writing them.

All three run offline from a git checkout of wasm-tools. Yes — small components can be authored end-to-end locally by writing a `.wat` next to a `.wit` and running two `wasm-tools` invocations. This should be the default author flow for `tests/fixtures/`.

## Recommended Milestone 1 starter set (10 fixtures)

Named to match the plan §26 slot they cover. Hand-author with `.wat` → `wasm-tools parse` unless noted. Store both `.wat` (source of truth, diff-reviewable) and generated `.wasm` (parser input) in `tests/fixtures/`.

| # | Fixture | Source | Rationale |
|---|---|---|---|
| 00 | `00-empty.wat` | **Hand-authored** (10 lines) | Smallest valid header; validates preamble decode |
| 01 | `01-scalar.wat` | **Hand-authored** — one export `add: func(u32,u32) -> u32` | Numeric primitives, canonical ABI direct-mapped |
| 02 | `02-multi-param.wat` | **Hand-authored** — 8+ params to force spill onto memory | Exercises `MAX_FLAT_PARAMS` boundary |
| 03 | `03-string-in-out.wat` | **Hand-authored** — `greet: func(string) -> string` | `realloc`+`memory` canonopts, UTF-8 lift/lower |
| 04 | `04-list.wat` | **Hand-authored** — `sum: func(list<u32>) -> u32` | Variable-length list decode; ties parser to canonical |
| 05 | `05-record.wat` | **Hand-authored** — `point { x:f32, y:f32 }` | Record field layout math |
| 06 | `06-tuple-variant-option-result.wat` | **Adapted from `definedtypes.wast`** (BCA-Apache-2.0) | Compact coverage of §26 items 06-10 in one file |
| 07 | `07-flags-enum.wat` | **Hand-authored** — `flags { read,write,exec }`, `enum { red,green,blue }` | Bitfield + discriminant packing edge cases |
| 08 | `08-nested-records.wat` | **Hand-authored** — record-of-record-of-list-of-record | Recursive layout, alignment propagation |
| 09 | `09-two-modules-instantiated.wat` | **Hand-authored** — component containing two core modules aliased | Nested-instance and alias machinery without full sub-components |
| 10 | `10-wasi-hello-adapter.wasm` | **Externally sourced** — build once from wasm-tools' `crates/wit-component/tests/components/adapt-preview1/` via `wasm-tools component new` | Real preview-1 hello-world adapted to a component; medium-sized (~30 KB); representative real-world shape |
| 11 | `11-componentize-py-sandbox.wasm` | **Externally sourced** — build `componentize-py/examples/sandbox` per its README | ~5-10 MB "real" component with a Preview-2 world, memory64 off, no async; stresses parser at scale |

(Slot 10/11 double up to satisfy the "2-3 real-world larger components for realism" ask; keep them out of the fast unit-test lane and put them in `tests/conformance/large/`.)

### Notes on the starter set

- **Everything is Apache-2.0 or MIT** — wasm-tools, wit-bindgen, wasmtime, componentize-py all Apache-2.0-with-LLVM-exception; safe to vendor with attribution in `tests/fixtures/NOTICES`.
- **Authoring cost estimate:** slots 00-09 are ~1 developer-day total (each fixture is <100 lines of `.wat`). Slot 10 is ~30 minutes. Slot 11 is ~2 hours including toolchain install.
- **CI reproducibility:** commit both the `.wat` source and the `wasm-tools parse` output; add a `justfile` recipe `just regenerate-fixtures` that re-runs the pipeline against a pinned wasm-tools version so the `.wasm` bytes are auditable.
- **What we deliberately defer past Milestone 1:** async/futures/streams (wasm-tools `async/*.wast`), resources with dtors (`resources.wast`), `wac`-composed multi-component graphs, and the full componentize-py `http` example — all belong to later milestones per plan §26 slots 14+.