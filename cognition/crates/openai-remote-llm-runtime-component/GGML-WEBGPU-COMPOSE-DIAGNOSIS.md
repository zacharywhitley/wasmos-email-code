# wasmos-compose ggml-webgpu-consumer failure — 2026-09-22

Reproducer: `cargo run -p text-generation-runner --bin
compose-via-ggml-webgpu --release` after building
`text-generation-llm-adapter` + `ggml-webgpu-consumer`.

Pre-validation bytes dumped with
`WASMOS_COMPOSE_DUMP_PASS4=/tmp/ggml_webgpu_pass4.wasm`.

## Symptom

    Error: wasmos_compose::compose:
      EmitCompositionFailed: "native_v2 pass-4 wrapper failed
      wasmparser validation (slice 2b): expected a version
      header for a component (at offset 0x39835a)"

`wasm-tools dump` on the pre-validation bytes at offset
0x39835a:

    0x398356 | 04 bf 9b 05 | [component 1] inline size
    0x39835a | 00 61 73 6d | version 1 (Module)
             | 01 00 00 00
    0x398362 | 01 93 01    | type section

The pass-4 wrapper declared a **component** (`[component 1]
inline size` — section-kind byte 0x04 followed by leb128
size 0x5cdbf = ~380 KB) at 0x398356.  The bytes at 0x39835a
that immediately follow the size prefix are a **module**
(`\0asm 01 00 00 00`, wasm module version 1), not a
**component** (which would be `\0asm 0d 00 01 00`, component
version 13).

Wasmparser correctly rejects this mismatch: the wrapper
promised a nested component but embedded a module.

## Why this is distinct from the earlier slice-2b bug

The 2026-09-18 fix (wasmos-compose 189169b9,
`analyze_source_drops` cascade type-ref drops) resolved the
`Alias(Outer { index: N })` referring to a not-yet-lifted
type case ("unknown type N: type index out of bounds").
That error surfaced at parse-time as a bad type reference.

This new case is different: the reference IS valid, but the
component-section-kind byte doesn't match the actual bytes
that follow.  The bytes are a wasm module masquerading as a
wasm component.

## Structural context

The `ggml-webgpu-consumer.wasm` source component has:
- version 13 magic (`\0asm 0d 00 01 00`) at its own root
- an inner core module (the wit-bindgen-generated glue with
  the linked libllama.a + libggml*.a code) nested inside its
  component wrapper

Hypothesis: the wasmos-compose pass-4 emitter re-encodes
component sections but when it hits the ggml-webgpu-consumer's
outer component section, it emits an inner core module's
bytes instead of the outer component's bytes.  Off-by-one
in whichever indexer walks nested component/module sources.

Alternative hypothesis: the size prefix `04 bf 9b 05` is
correct for a component embed, but the emitter wrote a
component-header-less body (skipping the `\0asm 0d 00 01 00`
prefix that would establish the nested component's identity).
Wasmparser then sees a fresh module-magic and reports the
mismatch.

## Instances

- `compose-via-ggml-webgpu` (the freshly-landed 5th compose
  harness) — this diagnosis.
- Potentially the same underlying pattern applies to any
  source component whose adapter-provider produces a
  nested component wrapper (cargo-component fork adapter-46
  vs older adapter-29).  The `ggml-webgpu-consumer` uses
  the `cargo build --target wasm32-wasip2` path with
  wasm-tools componentize (not cargo-component), so its
  wrapper shape may differ from the sibling composes.

## Investigation state

- Cognition-side: this diagnosis + fixture reproducer
  (`/tmp/ggml_webgpu_pass4.wasm`).
- wasmos-side: no fix yet.  Requires inspecting whichever
  emit step in `wasmos-compose/src/native.rs` writes
  nested component-section bodies — likely near the
  `translate_component_source` or equivalent function that
  copies source component bytes into the wrapper output.
- Cognition-side sidestep: use a satisfier without the
  wasm-tools-componentize shape.  The mock (pure Rust) and
  scripted (fixed script) composes work; llama-cpp and
  openai-remote hit related-but-different bugs; the
  ggml-webgpu-consumer hits THIS bug.

## Update — 2026-09-22 afternoon

Root cause of the `expected a version header for a component`
error narrowed: the adapter was being built for
`wasm32-wasip1` (which emits a wasm MODULE, magic v1 bytes)
while the consumer builds for `wasm32-wasip2` (which emits
a wasm COMPONENT, magic v13 bytes).  Wasmos-compose's
pass-4 wrapper embedded both as `[component 1]` sections
(kind byte 0x04) regardless of their actual magic — the
module bytes tripped the version-header check.

Bypass: build BOTH adapter and consumer for
`wasm32-wasip2` so they're both components at compose input
time.  Recipe in
`crates/text-generation-runner/src/bin/compose_via_ggml_webgpu.rs`
updated to read the adapter from
`target/wasm32-wasip2/release/`.

After the bypass, a NEW compose error appears at pass-4
wrapper validation:

    type mismatch for import `wasi:cli/stdin@0.2.6`
    type mismatch in instance export `input-stream`
    resource types are not the same
    (ResourceId { globally_unique_id: 2, contextually_unique_id: 9 }
    vs. ResourceId { globally_unique_id: 2, contextually_unique_id: 21 })

Root cause: the consumer's wit-bindgen 0.44 output mixes
wasi versions — the world.wit explicitly imports
`wasi:filesystem/*@0.2.12` + `wasi:io/*@0.2.12` (for the
GGUF staging path) alongside the wasi-sdk-33 adapter's
transitive `wasi:cli/*@0.2.6` + `wasi:clocks/*@0.2.6`
(from the C standard library shim).  The @0.2.6 cli
interface transitively `use`s `wasi:io/streams@0.2.6`
while the consumer's own `wasi:io/streams` is at @0.2.12
— wasmparser rejects the resource-identity split.

Same class of bug as memory `[[compose_wasi_io_streams_026_skew]]`
— "resolved via workspace @0.2.12 alignment (800093f)"
— but the ggml-webgpu-consumer's wasi-sdk-33 clang++ path
brings in an @0.2.6 adapter that our workspace-level
alignment doesn't cover.  Fixing this either needs a
wasi-sdk build with the @0.2.12 adapter baked in, or a
wit-bindgen-side alias-map from @0.2.6 → @0.2.12 for
transitive imports.

## Filed by

Cognition session 2026-09-22.  Backed by
`/tmp/ggml_webgpu_pass4.wasm` (3855390 bytes), matched to
`text_generation_llm_adapter.wasm` at 85439 bytes +
`ggml_webgpu_consumer.wasm` at 3765123 bytes.
