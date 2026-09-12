# component-opt

`component-opt` is an optimizer and transformation framework for WebAssembly Component Model binaries.

It parses components into a mutable semantic IR, performs component-level analysis and optimization, and emits standard Component Model binaries. It complements core-WebAssembly optimizers such as Binaryen by optimizing component topology, interfaces, instantiation, canonical ABI boundaries, capabilities, and embedded module composition — not the instructions inside individual core modules.

## Status

All ten phases of the project spec are implemented. IR, reader, writer, verifier, pass framework, eight passes (including the identity-adapter fusion of Phase 7), capability analysis, canonical-boundary analysis, component-fusion analysis, cost model with three baselines, Metabolix policy selection over multiple candidate pipelines, Binaryen-style core-opt integration via subprocess, custom-section preservation, retain-export specialization, an embedding facade, and a full CLI. See [`docs/plan-status.md`](docs/plan-status.md) for the section-by-section matrix. Constructs outside the currently-modeled subset of the Component Model fail safely with precise diagnostics per §2.4.

## Build

```
cargo build
cargo test
```

## CLI

```
component-opt validate     <input>
component-opt inspect      <input>  [--format text|json]
component-opt survey       <dir>    [--format text|json|markdown] [-o path]
component-opt roundtrip    <input>  [-o output]
component-opt graph        <input>  [--format text|dot|json]
component-opt capabilities <input>  [--format text|json]
component-opt canonical    <input>  [--format text|json]
component-opt diff         <before> <after>  [--format text|json]
component-opt content-hash <input>
component-opt wat          <input>
component-opt ir           <input>
component-opt cost         <input>  [--model size|startup|capability]
component-opt fusion       <input>
component-opt metabolix    <input>  [--model size|startup|capability] [-o path]
component-opt bench        <input>  [-O 0|1|2|3|s|z] [--iterations N]
component-opt passes
component-opt optimize     <input>
    [-O 0|1|2|3|s|z]
    [--passes name1,name2,…]
    [--retain-export name]     (repeatable, §19 specialization)
    [--strip-names] [--strip-producers] [--strip-debug] [--strip-custom]
    [--core-opt]
        [--core-opt-level {0,1,2,3,4,s,z}]
        [--core-opt-cmd <program>]
    [--explain] [--stats] [--timings]
    [--verify-each] [--no-validate]
    [-o output]
```

Use `-` as the input path to read from stdin.

## Command reference

- `validate` — run `wasmparser::Validator` (component-model + every runtime feature enabled). Works for both core modules and components.
- `inspect` — walk `wasmparser` payloads and print a tally per unit: section counts, canonical breakdown (lifts, lowers, resource ops, async/thread/stream ops), custom sections, unknown section IDs, recursive core-module bytes.
- `survey` — recursive `.wasm` walker for building the §46 corpus report. Markdown output drops directly into `reports/component-model-corpus.md`.
- `roundtrip` — parse → verify_ir → encode → validate; the second gate of §61/§62.
- `graph` — reference chain from every export, as a text tree, Graphviz `dot`, or JSON. §28.
- `capabilities` — every import classified as reachable or unreachable from external exports. §20.
- `canonical` — canonical-ABI boundary analysis: `lift(lower(x))`, `lower(lift(x))`, and canonical-option signature clusters. Report-only per §52.
- `diff` — before/after structural comparison in inspect terms.
- `content-hash` — SHA-256 for every embedded core module (§42).
- `wat` — pretty-print via `wasmprinter`, for debugging.
- `ir` — compact pass-author view of the parsed IR (arenas by type).
- `cost` — cost-model report (size / startup / capability). §55.
- `fusion` — component-fusion opportunities (report-only). §54.
- `metabolix` — score several candidate pipelines against a cost model and emit the best one. §56.
- `bench` — averaged parse / passes / encode timings over N iterations.
- `passes` — list registered passes and their safety classification.
- `optimize` — the workhorse.

## Optimization levels

- `-O 0` — parse, verify, emit. No transformation.
- `-O 1` — alias cleanup, DCE, unused-import elimination. Runs to fixed point.
- `-O 2` — `-O 1` + type-dedup, structural same-scope dedup via outer aliases, module-dedup, and cross-component instance-type hoisting. Runs to fixed point.
- `-O 3`, `-O s`, `-O z` — aliases for `-O 2` today; will diverge as more passes land per §23.

Pass a `--passes` list to override the level and run a bespoke pipeline (see `component-opt passes` for names and safety classes).

### Core-opt: the big lever

Component-model-level optimization is bounded — pass configurations shave hundreds to thousands of bytes off a real composed artifact. The bigger win by two orders of magnitude comes from running an external core-wasm optimizer against every embedded core module inside the component tree.

```
component-opt optimize --level 2 --core-opt input.wasm -o output.wasm
```

`--core-opt` shells out to `wasm-opt` (Binaryen — `brew install binaryen`) once per embedded core module at every nesting depth. Combined with the -O2 component-level pipeline, this is what makes real-world components meaningfully shrink.

Concrete numbers over the current cognition/dist corpus (16 artifacts, 71.3 MB total):

| Mode | Total delta | Ratio |
|---|---|---|
| `-O 2` alone | -1.3 KB | 0.0 % |
| `-O 2 --strip` | -70 KB | 0.1 % |
| `-O 2 --core-opt` | -9.59 MB | 13.5 % |
| `-O 2 --core-opt --strip` | **-9.66 MB** | **13.5 %** |

Where `--strip` is shorthand for `--strip-names --strip-producers --strip-debug`. Strip alone hardly moves the needle; core-opt is the lever; both together adds ~70 KB on top of core-opt because wasm-opt internally strips some names already.

Biggest single wins with `--core-opt`:

| Artifact | Delta |
|---|---|
| `encode-audio.ffmpeg.wasm` | -2.62 MB (12.1 %) |
| `whisper-ort.wasm` | -2.62 MB (17.2 %) |
| `ocr.tesseract.wasm` | -1.69 MB (11.5 %) |
| `piper.static-table.wasm` | -1.49 MB (15.7 %) |
| `text-generation.t5.past-kv.composed.wasm` | -417 KB (9.0 %) |
| `text-generation.t5.composed.wasm` | -414 KB (8.9 %) |

Smaller stubs (mock adapters, wasi-nn placeholders) shrink 30-34 % each because their embedded modules haven't yet been through wasm-opt at build time.

Every output revalidates through `wasmparser::Validator`. Reproduce end-to-end with:

```
cargo run --release --example corpus_bench -- <dir> --core-opt
```

Or run all four modes side-by-side:

```
cargo run --release --example corpus_bench -- <dir> --matrix
```

### Baseline regression check (for CI)

Once a corpus is in a good state, checkpoint it as a baseline
JSON, then re-run future builds against that baseline:

```
# Snapshot current numbers.
cargo run --release --example corpus_bench -- <dir> --core-opt --json bench.baseline.json

# In CI, verify no regression + no interface drift + no invalid output.
scripts/check-baseline.sh <dir> bench.baseline.json --core-opt
```

`scripts/check-baseline.sh` exits 0 when every artifact
validates, every interface is preserved, and no per-artifact
size regressed beyond `REGRESSION_TOLERANCE_BYTES` (default: 0).
Exits 1 on any correctness or regression failure. Exits 2 on
invocation errors. Reads a pre-built `corpus_bench` from
`target/release/examples/corpus_bench` when present; falls
back to `cargo run --release` otherwise (override with
`CORPUS_BENCH=/path/to/binary`).

Wire this into your project's CI as a single step — for
cognition, that's a post-build hook against
`cognition/dist/*.wasm` with a checked-in baseline.

## Optimization architecture

```
component binary
      |
      v
+------------+
| reader     |  wasmparser payloads → stable-ID IR
+------------+
      |
      v
+------------+
| IR         |  §60 entities; arenas; deterministic order
+------------+
      |
      +--> analyses    (reachability, capability, canonical-boundary)
      |
      +--> passes      (alias-cleanup, dce, unused-imports,
      |                 type-dedup, module-dedup,
      |                 retain-exports, strip-custom)
      |
      +--> core-opt    (external wasm-opt subprocess per embedded module)
      |
      v
+------------+
| verifier   |  §32 IR invariants
+------------+
      |
      v
+------------+
| writer     |  IR → wasm-encoder; deterministic canonical order
+------------+
      |
      v
+------------+
| validator  |  wasmparser validation of the emitted bytes
+------------+
      |
      v
optimized component binary
```

## Coverage of the Component Model surface

The reader models these entities today (per §60): core modules and instances (opaque module bytes, instantiation with instance args), aliases (core-instance-export of funcs), component types (function types), component-func lifts and imports, core-func lowers and alias-derived core funcs, canonical options in every wasmparser variant, custom sections, and nested modules and components as opaque bytes.

Everything else (component-level instances, `Alias::InstanceExport`, `Alias::Outer`, resource types, defined types, component-type declarations, instance types, component start functions, non-func imports/exports, non-func core-instance-export aliases) fails safely with a precise diagnostic per §2.4. Support grows one shape at a time as the corpus grows.

## Passes

Every pass declares:

- a **name** used by `--passes` and by `component-opt passes`,
- a **safety classification** (§38): SAFE / SPECIALIZING / AGGRESSIVE / EXPERIMENTAL,
- a **description** for the CLI listing.

Currently registered:

| name              | safety       | purpose                                              |
| ----------------- | ------------ | ---------------------------------------------------- |
| `alias-cleanup`   | SAFE         | Remove aliases nothing references (§17.5)            |
| `dce`             | SAFE         | Reachability-based dead-entity elimination (§17.2)   |
| `unused-imports`  | SAFE         | Drop imports with no reachable user (§17.3)          |
| `type-dedup`      | SAFE         | Merge structurally-equivalent component types (§17.4)|
| `module-dedup`    | SAFE         | Merge byte-identical embedded core modules (§17.6)   |
| `retain-exports`  | SPECIALIZING | Keep only the named exports (§19)                    |
| `strip-custom`    | SAFE         | Strip name/producers/debug/all custom sections (§41) |
| `canonical-fuse-identity` | SAFE | Fuse `lift(lower(f))` identity adapters (§53)        |

## Try it

```
cargo run --example emit_synthetic_component > /tmp/synth.wasm
cargo run --example emit_unused_import_component > /tmp/msg.wasm

cargo run -- inspect       /tmp/msg.wasm
cargo run -- graph         /tmp/msg.wasm
cargo run -- capabilities  /tmp/msg.wasm
cargo run -- optimize      /tmp/msg.wasm -O 1 --explain --stats -o /tmp/msg.opt.wasm
cargo run -- diff          /tmp/msg.wasm /tmp/msg.opt.wasm
```

On the shipped unused-import fixture, `-O 1` shrinks a 103-byte component to 86 bytes by removing the imported func, its `ComponentFunc::Import`, and its now-orphaned function type — §63's "different compiler layer from wasm-opt" demonstration in miniature.

## Library use

The CLI is a thin wrapper. Same pipeline from Rust:

```rust
use component_opt::{Optimizer, OptLevel};

let optimized = Optimizer::new()
    .level(OptLevel::O2)
    .retain_export("infer")
    .strip_names(true)
    .strip_producers(true)
    .wasm_opt()                    // shells out per embedded module
    .optimize(&input_bytes)?;
```

`optimize_with_stats` also returns the pass log; `optimize_to_ir` skips encoding for tools that want to run further analyses.

## Non-goals

`component-opt` does not replace `wit-component`, `wasmparser`, `wasm-encoder`, or Binaryen. Non-goals are enumerated in §3 of the project specification. The organizing principle from §69 remains:

> Binaryen optimizes execution inside core WebAssembly modules. `component-opt` optimizes the program represented by the component graph.

## License

Apache-2.0 WITH LLVM-exception.
