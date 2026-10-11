# Cognition Package Composition — WIT worlds + `wac`

Companion spec to `cognition-semantic-model-framework.md` §13
(Pipeline Description) and §15 (Pipeline Compiler). Answers the
question the framework spec left implicit: **what language do you
write a pipeline in?**

## Status

**Design decision landed 2026-09-01.** Supersedes the earlier `.cog`
bespoke-DSL draft (deleted).  The framework's §13, §15, §80, §81
rows in the semantic-model framework spec's §0 mapping table were
updated in the 2026-09-05 amendment sweep to reflect the pivot.

**Tooling landed:**

- `cognitionc` packaging tool — 7 verbs (`pack` / `verify` /
  `inspect` / `lock` / `unpack` / `import-hf` / `explain`) with
  structured JSON output + committed schemas.  Composition
  through `wasmos-compose` (wasmos-normative `sys:compose/emit`)
  landed 2026-09; wasmtime-handoff continuity binary bundling
  landed via `--continuity-server-binary`.
- `cognition-cli` — model-manifest verbs (`inspect / plan /
  explain / lock / compat / canonicalize / verify / compose /
  pack / import huggingface`) + pipeline-manifest verbs
  (`pipeline validate / graph / resolve / run --dry-run / lock
  [--write]`) + `component list / inspect / compat` for the
  blessed SpecRegistry, all with `--json` output where a
  reporting shape exists.
- `cognition-pipeline` — blessed pre/post StageSpecs
  (image-decode / image-resize / image-normalize / audio-decode
  / audio-resample / log-mel / token-decode / yolo-nms) + LLM
  implementation StageSpecs (`llm-chat` / `llm-complete` /
  `llm-embed`).  `Pipeline::validate → Vec<ResolvedStage>` with
  cross-stage edge enforcement (§21 NodeLifecycle + EdgeConfig).

**Composed lanes running end-to-end** through this substrate today:
piper (audio-wasm Phase 6), inflect, detect, embed, embed-e5,
gliner, text-generation.t5, LiteRT-through-TVM WebGPU
(`litert-tvm-webgpu-adopt`).

## The decision

A Cognition pipeline is:

1. **A WIT world** — declares the pipeline's inputs, outputs, and
   the component imports it needs. Standard WIT syntax; nothing
   Cognition-specific about the file.
2. **A `.wac` composition** — a text file in
   [WebAssembly Composition](https://github.com/bytecodealliance/wac)
   syntax that instantiates each component, wires exports to imports,
   and re-exports the pipeline's public interface.

Neither is a Cognition-invented format. Both are shipped by the
Bytecode Alliance and are the same tools the composed lanes in this
codebase already use (piper, inflect, detect, embed all compose via
`wac plug`).

## Why not a bespoke DSL

The earlier `.cog` draft (`cog-language-bnf.md`, deleted) formalized
an EBNF grammar for a Cognition-specific pipeline source language.
On re-examination, every construct in that grammar had a direct
`wac` equivalent:

| `.cog` construct | `wac` / WIT equivalent |
|---|---|
| `import "teg:…" as alias` | `let alias = new pkg:name { … };` — same aliasing shape |
| `pipeline transcribe(audio) -> transcript { … }` | Pipeline's WIT world declares `import`s + `export`; wac composition re-exports the pipeline surface |
| `x = component(...)` | `let x = new component { input: prev.output };` — dataflow via named field assignments |
| keyword args | wac constructor syntax uses named fields natively |
| `model.encoder(features)` | wac lets a component expose multiple interfaces; caller references `model["cognition:model/encoder"]` |
| type compatibility (§14 IR type-check) | wac + WIT do interface-matching natively |
| `import` alias table | wac's package + `use` statements |

Shipping `.cog` would have created two dialects for the same job —
one for framework packages, one for the wasm-first components
everyone actually composes. That's exactly the kind of divergence
the TRI + component-model foundation is supposed to prevent.

## What a pipeline looks like end-to-end

Whisper transcribe, matching the framework spec §13 conceptual
sketch, formalized as a WIT world plus a wac composition.

### 1. The pipeline's WIT world

```wit
package tegmentum:whisper-transcribe@1.0.0;

/// Whisper's application-facing WIT world. The composed pipeline
/// exports one capability (`cognition:transcribe`); imports name
/// the ADR-0004 Layer-1 primitive its plugged inference-provider
/// consumes (ORT on desktop, WebGPU-backed on browser).
world whisper-transcribe {
    import host:onnx-runtime/runtime@0.1.0;
    export cognition:transcribe/transcribe@1.0.0;
}
```

Nothing exotic — this is the exact shape `wit/world.wit` uses for
the shipped `inflect-composed` / `detect-composed` / `embedder-
composed` / `piper-composed` worlds. Whisper joins the pattern.

### 2. The wac composition

```wac
// pipeline.wac — Whisper transcribe pipeline
//
// Every stage instantiates a component and wires its input from
// the previous stage's output. wac's type checker validates that
// each export→import edge matches at the WIT interface level.

package tegmentum:whisper-transcribe@1.0.0;

let audio_decode  = new tegmentum:audio-decode { };
let audio_resample = new tegmentum:audio-resample {
    input: audio_decode["cognition:audio/decoded"],
    rate: 16000,
    channels: 1,
};
let whisper_features = new openai:whisper-features {
    audio: audio_resample["cognition:audio/pcm"],
};
let whisper_model = new openai:whisper-small { };
let encoded = whisper_model["cognition:model/encoder"](
    features: whisper_features["cognition:tensor/features"],
);
let autoregressive = new tegmentum:autoregressive {
    decoder: whisper_model["cognition:model/decoder"],
    context: encoded,
};
let token_decode = new openai:whisper-token-decode {
    tokens: autoregressive["cognition:tokens/stream"],
};

// Re-export the semantic capability the composed pipeline
// satisfies. The exported name matches the WIT world's
// `export cognition:transcribe/transcribe@1.0.0`.
export token_decode as cognition:transcribe/transcribe@1.0.0;
```

The end-to-end shape corresponds cleanly to the framework's Graph
IR (§14) — each `let` is a `PlanStage`, each `x.output` is a typed
edge — but the IR is now the OUTPUT of wac's composition, not
something we author separately or lower into.

### 3. The CMP wraps both

```text
whisper-small.cognition/
├── cognition.toml           # per docs/spec/cognition-model-package-format.md
├── pipeline.wac             # the composition above
├── world.wit                # the WIT world above
├── models/
│   ├── encoder.onnx
│   ├── decoder.onnx
│   └── config.json
├── tests/
│   └── verify.toml
└── metadata/
    └── README.md
```

`cognition.toml` binds it all together — declares the package
identity, points at `pipeline.wac` as the composition source, lists
the model artifacts + their digests, advertises the capabilities
the composed pipeline exports.

## The role of `cognitionc`

Was going to be a parser + resolver + type-checker + IR emitter.
With wac doing composition + type-checking natively, `cognitionc`
shrinks to a **packaging tool**:

1. Read `cognition.toml`.
2. Resolve TRI-shaped dependency refs via `cognition-resolver` →
   fetches component wasm bytes from `cognition-store` /
   `cognition-distribution`.
3. Invoke `wac plug` (or `wac compose`) with the resolved plug
   list against `pipeline.wac`.
4. Verify each declared artifact's digest matches on-disk.
5. Compute the composed component's digest.
6. Bundle everything into a deterministic-ZIP `.cognition` archive
   per `cognition-model-package-format.md` §5.
7. Write `cognition.toml` back with `[package].digest` populated.

That's roughly 1-2 crates of thin glue rather than the 4-6 (lexer,
parser, resolver, type-checker, IR, codegen) that `.cog` implied.
`wac` itself is already available as a Rust library
([`wac-graph`](https://crates.io/crates/wac-graph),
[`wac-parser`](https://crates.io/crates/wac-parser)) so
`cognitionc` can drive it in-process without shelling out.

## What still belongs to Cognition

Not everything shipped by wac. The bits that stay Cognition-specific:

- **The CMP archive format** — `.cognition` bundles, manifest
  schema, artifact digests, capability advertisements. Covered in
  `cognition-model-package-format.md`.
- **The TRI identity system** — `teg:` scheme, capability-vs-WIT-
  vs-resource coordinates, lockfile format. Covered in
  `cognition-tri.md`.
- **Semantic capability WITs** — `cognition:transcribe@1.0.0`,
  `cognition:embed@1.0.0`, etc. The interfaces THAT a composed
  package exports.
- **The pipeline IR** — `cognition-pipeline::Pipeline` +
  `ExecutionPlan` remain the inspectable graph the runtime
  operates on (framework §14 / §21 / §41). This IR is now
  DERIVED from a wac composition rather than authored directly.
  A wac graph maps 1:1 onto Pipeline stages + edges (thanks to
  the shipped edge-config work — task #622).
- **Capability resolution** — `cognition-resolver` selects between
  competing implementations (§21). Unchanged; wac just consumes
  whatever the resolver returns.

## What becomes obsolete or thin

- **§13 `.cog` pipeline source language** — replaced by "WIT
  world + wac composition". Rewrite the section to point at
  `wac`.
- **§15 `cognitionc` compiler** — shrinks to a packaging tool.
  Retire the "parse pipeline source → produce Graph IR"
  responsibilities; they're wac's job.
- **§80 `.cog` LSP** — obsolete; wac's own tooling covers this.
  Nothing Cognition-specific to add on the syntax side; a lens
  that overlays CMP metadata (capability + artifact digests) is
  a natural downstream project but small.
- **§81 VelaFlow / xyFlow visualization** — the source data
  becomes "wac graph after composition" rather than ".cog AST".
  Still useful — Cognition-flavored visualization of resolver
  choices, capability contracts, artifact identities — but the
  graph structure comes from wac, not a bespoke parser.

## Downstream sequence (revised)

Priority queue rewrite:

- ~~1. Design CMP archive format + `.cog` source language BNF~~ —
  DONE 2026-09-01 for the CMP half; `.cog` half retired in favor
  of WIT + wac (this doc).
- ~~1a. Framework spec §13/§15/§80/§81 cleanup pass.~~ — DONE
  2026-09-05 sweep + subsequent §-mapping refreshes (see
  semantic-model spec §0 mapping table + component-pipeline
  §0.4).
- ~~2. `cognitionc` packaging tool~~ — DONE 2026-09; seven
  verbs shipped with structured JSON output + committed schemas.
- ~~3. Whisper vertical slice~~ — pattern proven end-to-end
  through the composed lanes (piper, inflect, detect, embed,
  embed-e5, gliner, text-generation.t5); Whisper-specific
  packaging is a straightforward application of the same recipe.
- ~~4. HuggingFace importer~~ — SHIPPED as `cognitionc import-hf`
  + `cognitionc fetch-hf`; 4 architecture templates covering 9
  auto-detectable HF `model_type` values (Whisper; BERT /
  DistilBERT / RoBERTa / MPNet / XLM-RoBERTa / MiniLM;
  LLaMA / Mistral).  End-to-end from any of ~500k HF repos to
  a verifiable `.cognition` archive in 4 commands (or 1 via
  `cognitionc pipeline`).

Remaining follow-ups:

- **5.** VelaFlow editor UI (§42-§52 of component-pipeline
  framework) — the xyflow-based visual editor.  Pilot viewer
  landed 2026-09-03 (`web/src/PipelineGraphPanel.jsx`); the
  full editor + palette + live profiling still queued.
- **6.** `cognition pipeline run` real dispatch — today's CLI
  ships `--dry-run` (per-stage dispatcher hints); routing Model
  stages to the concrete `cognition-{ggml,tvm,ort,remote}-llm-
  adapter` at runtime is the next slice.

The rest of the priority queue (generation framework, tokenizer
components, `@tegmentum/cognition` npm) stays unaffected — none
of them assumed `.cog`.

## Composition substrate: wac today, sys:compose tomorrow (maybe)

cognitionc's `compose` module sits directly on `wac-parser` +
`wac-graph` + `wac-types` (the crates that back the `wac` CLI).
That's a Bytecode-Alliance-maintained substrate, versioned
independently of anything in the Cognition or WasmOS worlds.

Two adjacent surfaces exist in WasmOS and are worth naming so
future work has vocabulary:

- **`sys:compose@1.0.0`** — WIT contract at
  `~/git/wasmos/wit/deps/sys-compose/{plan,emit,exec,blobs,types,
  events,trust}.wit`. The declarative-plan compose surface —
  `emit.compose(plan) -> composition-result` would be the moral
  equivalent of what cognitionc does today. **It is a spec
  without a native Rust implementation in WasmOS** as of writing
  (`wasm-compose` is pulled only transitively via wasmtime; no
  `crates/*/src/` code calls it). If a host impl lands
  upstream, cognitionc could route through it and get
  byte-identical output — both sides sit on `wasm-compose`
  underneath. No action today; documenting the future substrate.

- **`compose:dynlink@0.1.0`** (formerly WCO —
  "webassembly-component-orchestration") — WIT contract at
  `~/git/wasmos/wit/deps/compose-dynlink/{linker,endpoint,package,
  world}.wit`. Runtime `dlopen`:
  `linker.resolve-by-digest(digest) -> instance` +
  `instance.invoke(method, payload)`, deliberately opaque-bytes
  to sidestep nominal-resource type identity across dynamically-
  linked instances. Live end-to-end example at
  `~/git/wasmos/examples/guest-demo-compose-dynlink/`. This is a
  DIFFERENT problem from pack-time composition — it's a
  consumer-side seam for satisfying imports at instantiation
  time. It pairs naturally with a CMP's xet-scheme artifacts:
  a consumer resolves a xet pointer to bytes, hands them to
  `compose-dynlink` at load time, and gets a component instance
  back — without baking the bytes into the pack-time composed
  wasm. That's a runtime story for downstream tools; cognitionc
  itself doesn't touch it.

WasmOS's own e2e tests
(`~/git/wasmos/tests/e2e-chronos-guest-composed/`,
`~/git/wasmos/tests/e2e-wasmosctl-composed/`) list `wac-cli` as
an operator prerequisite for producing composed fixtures. WasmOS
does not itself invoke wac.

Consequences:

1. **cognitionc stays on wac-parser** for pack-time offline
   composition. This is the current authoritative substrate.
2. **CMP consumers MAY layer `compose:dynlink`** on top of the
   xet ArtifactResolver seam to resolve xet-scheme model bytes
   dynamically at load time. That's a downstream-tool wire-up,
   not a CMP-format concern.
3. **If `sys:compose/emit` gains a host impl**, cognitionc's
   `compose` module can be re-pointed at the wasmos surface
   without changing the CMP wire format (both sides emit
   `wasm-compose`-shaped output). Track that upstream but do not
   pre-empt it here.

## Change control

Any change to the Cognition-specific pipeline surface — the
mapping between WIT world / wac composition and
`cognition-pipeline::Pipeline` IR, the `pipeline.wac` semantics
inside a CMP, the CMP manifest fields — MUST go through the same
semver discipline as
`cognition-model-package-format.md` §Change Control. wac's own
grammar and WIT's syntax are governed by the Bytecode Alliance and
tracked as external upstream versions.
