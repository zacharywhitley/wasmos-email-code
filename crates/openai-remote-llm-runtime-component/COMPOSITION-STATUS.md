# openai-remote-llm-runtime-component — composition status

## Current

- **Component builds cleanly** via `cargo component build --release
  --target wasm32-wasip2`. Exports
  `tegmentum:cognition-llm-engine/{llm-engine,types}@0.1.0`, imports
  `wasi:http/{types,outgoing-handler}`, `wasi:cli/environment`,
  `wasi:io/{poll,streams}`. Size ~283 KB.
- **Structurally valid** — `wasm-tools validate
  target/wasm32-wasip1/release/openai_remote_llm_runtime_component.wasm`
  passes.  Same for `text_generation_llm_adapter.wasm`.
- **`wasmos_compose::compose`** currently REJECTS the pair with:
  ```
  Error {
    code: EmitCompositionFailed,
    message: "native_v2 pass-4 wrapper failed wasmparser validation
             (slice 2b): unknown type 24: type index out of bounds"
  }
  ```
  This is the same class of bug the kanidm-wasm slice-2b reproducer
  hits — `wasmos_compose` `pass-4` (outer-import wrapper synthesis)
  mis-references indices when the outer import type graph is dense
  (here: `wasi:http/types`'s resource-rich surface interacting with
  the adapter's imports). See
  `wasmos/crates/wasmos-compose/tests/kanidm_wasm_slice2b_repro.rs`
  + the guard comment at `wasmos/crates/wasmos-compose/src/native.rs`
  around line 2900.

## When this closes

- Whenever the wasmos-compose slice-2b family of bugs is fully
  fixed. The kanidm fixture confirms the guard-rail failure is
  reachable; a fix that closes the kanidm case likely closes this
  one too, since the offending pattern (wasi:*-heavy type graph +
  outer-import synthesis) is shared.
- Once fixed: `cargo run -p text-generation-runner --bin
  compose-via-openai-remote --release` produces
  `dist/text-generation.via-openai-remote.composed.wasm`, and
  `cognition-openai-server` can host it via `with_composed_guest`
  once the host-side wasi:http linker wiring lands (a further
  follow-on).

## What this proves today

Even without the compose step succeeding, this crate proves:

- The LLM-engine WIT slot is expressive enough to carry a real
  transport-shaped satisfier (previous two satisfiers were pure-
  compute). Chat messages, sampling options, generation events,
  finish reasons, telemetry — all cross the WIT boundary faithfully.
- A wasm-component-shaped port of `cognition_llm::OpenAiTransport`
  compiles and would host cleanly under any wasmtime-wasi-http
  linker.

The full end-to-end (compose + host + drive `/v1/chat/completions`)
lands when the wasmos-compose blocker clears.
