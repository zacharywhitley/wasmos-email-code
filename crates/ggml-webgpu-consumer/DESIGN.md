# ggml-webgpu-consumer — design memo

Roadmap §2 Phase A.  A downstream component that pulls the Path
D composed `ggml-webgpu.component.wasm` (produced by
`crates/cognition-webgpu-c-shim/scripts/spike-d1-full.sh`) into
its own linked ggml core and exports the `tegmentum:cognition-
llm-engine/llm-engine@0.1.0` SPI so cognition's runtime can drive
LLM inference through the WebGPU-accelerated backend.

Referenced from [[docs/multi-session-roadmap-2026-09-22.md]] §2.

## Why a separate consumer component

The Path D component (from spike-d1-full.sh) is a self-contained
composition of:
- `cognition-webgpu-c-shim` staticlib (browser:webgpu@0.9 →
  Dawn C ABI shim).
- `libggml.a` + `libggml-base.a` + `libggml-cpu.a` +
  `libggml-webgpu.a` (full ggml core built for wasm32-wasip2).

It exports two symbols:
- `cognition:webgpu-shim/backend@0.1.0#register` — WIT-shaped,
  registers the WebGPU backend with ggml's global registry.
- `ggml_backend_webgpu_reg` — raw C ABI (unused by consumers
  written in Rust that go through the WIT export instead).

But it does NOT ship llama.cpp or an inference driver.  It's
just the ggml core + WebGPU backend.

**The consumer supplies the driver half.**  It links against
`libllama.a` (or another engine that consumes ggml), calls
`register()` on instantiation to activate the WebGPU backend,
then handles `load` / `generate` requests through llama-cpp's
API.

## Composition shape

    Layer 1  ggml-webgpu.component.wasm       [Path D, spike-d1-full.sh]
             exports cognition:webgpu-shim/backend@0.1.0

    Layer 2  ggml-webgpu-consumer.component.wasm
             imports cognition:webgpu-shim/backend@0.1.0    [from L1]
             exports tegmentum:cognition-llm-engine/llm-engine@0.1.0

    Layer 3  cognition-runtime host
             satisfies wasi:* + browser:webgpu/*
             consumes  tegmentum:cognition-llm-engine/llm-engine@0.1.0  [from L2]

Layers 1+2 compose into one static component via wasmos-compose
(plan-v1).  Layer 3 is the runtime harness — for tests, a native
wasmtime with cognition's satisfiers; for prod, the browser
loader.

## Phase B — crate skeleton

New crate `crates/ggml-webgpu-consumer/`:

    ggml-webgpu-consumer/
        Cargo.toml
        DESIGN.md                    ← this file
        build.rs                     ← links libllama.a + libggml.a
        src/
            lib.rs                   ← wit-bindgen guest export
            engine.rs                ← llm-engine trait impl
            session.rs               ← per-session state
        wit/
            world.wit                ← imports backend, exports llm-engine
            deps/
                cognition-webgpu-shim/
                    world.wit        ← symlink to shim's WIT
                tegmentum-cognition-llm-engine/
                    llm-engine.wit   ← symlink to wit/spec/llm-engine.wit

`Cargo.toml` — a `staticlib` cdylib crate at `wasm32-wasip2`,
mirroring the shape of other in-tree wasi-nn component crates.

`build.rs` — links `libllama.a` (from
`~/git/llama-cpp-rs/llama-cpp-sys-2/build/libllama.a`, built by
the Path D fork per [[path_d_upstream_staging_2026_09_16]]).
Static-only link, no dylib dependency.

`src/lib.rs` — `wit_bindgen::generate!({ world: "consumer" })`
emits the guest bindings.  Rust glue calls the imported
`cognition::webgpu_shim::backend::register()` at first use,
caches the return value, refuses subsequent calls if it failed.

## Phase C — engine.rs and session.rs

`engine.rs` implements the wit-bindgen-generated Guest trait
for `tegmentum:cognition-llm-engine/llm-engine`:

- `inspect()` — returns EngineInfo with backend name "ggml-
  webgpu-composed", version, supported ExecutionRequirements
  covering webgpu devices.
- `supports(model, requirements)` — model-ref TRI validation +
  ExecutionRequirements match; returns SupportResult::supported
  if the model is a GGUF and requirements include a webgpu
  device.
- `load(artifact, options)` — writes the artifact bytes to a
  tempfile in /tmp (wasi:filesystem preopen), invokes
  `llama_model_load_from_file`, returns an `engine-model`
  resource handle.

`session.rs` implements the `engine-model.new_session()` +
`session.next_token()` streaming resource shape.  Backed by
`llama_new_context_with_model` + `llama_sampling_context`.

## Phase D — composition + test harness

`scripts/compose-ggml-webgpu-consumer.sh`:

    #!/usr/bin/env bash
    set -euo pipefail

    # Layer 1: build the ggml-webgpu component if not cached.
    if [ ! -f /tmp/wgpu_smoke_full/wasm/ggml-webgpu.component.wasm ]; then
        bash crates/cognition-webgpu-c-shim/scripts/spike-d1-full.sh
    fi

    # Layer 2: build ggml-webgpu-consumer as a component.
    bash scripts/native-build.sh build --target wasm32-wasip2 \
        --release -p ggml-webgpu-consumer
    wasm-tools component new \
        target/wasm32-wasip2/release/ggml_webgpu_consumer.wasm \
        --adapt wasi-preview1-component-adapter-provider-46.0.1 \
        -o /tmp/ggml-webgpu-consumer.component.wasm

    # Compose L1 + L2 → single static-composed component.
    cognitionc plan --world consumer ...
    wasmos-compose --plan target/plan-composition/consumer/plan.cbor \
        --output web/public/runtime/ggml-webgpu-composed.wasm

Test harness `web/test/ggml-webgpu-consumer.headless.mjs`:
- Reads `web/public/runtime/ggml-webgpu-composed.wasm`.
- Provides browser:webgpu@0.9 satisfiers via cognition's
  `webgpu-host-impl.js`.
- Provides wasi:* via node:wasi.
- Calls the exported `llm-engine.load(gguf_bytes)`.
- Runs `session.next_token()` in a loop, prints tokens.

Depends on §1 Phase D loader for JSPI-suspending trampolines to
actually run the async WebGPU adapter/device request path — until
§1 lands, the consumer can be built + composed but not executed.

## Dependencies

- **§1 Phase D loader** — the JSPI-aware loader that runs the
  composed consumer against real WebGPU satisfiers.  Phase A-C
  above don't need §1, but Phase D does.
- **Path D forks** — `zacharywhitley/llama.cpp @
  04d8ecdb3` and `zacharywhitley/llama-cpp-rs @ 2ce0f8d` per
  [[path_d_upstream_staging_2026_09_16]].  Both branches
  produce a `libllama.a` linkable against wasm32-wasip2.

## Risks

- **wasmos-compose slice-2b**: static composition of the
  consumer + ggml-webgpu component may hit the same subresource-
  in-union bug documented in
  [[compose_wasi_io_streams_026_skew]].  The composition should
  be trivial (one consumer imports one backend interface from
  one provider), which is the simplest possible shape wasmos-
  compose has to handle.  If it fails, the failure mode is well-
  understood.
- **libllama.a size**: the composed consumer wasm will grow
  substantially beyond the 8.2 MB of the standalone Path D
  component — llama.cpp alone adds ~4-6 MB.  Verify the
  composed artifact stays under the 16 MB browser-blob soft cap.
- **GGUF file access**: llama_model_load_from_file uses stdio
  fread against a path.  We need wasi:filesystem preopen with
  the model file staged; the harness must place the GGUF in a
  preopened directory.  Mitigate by using
  `llama_model_load_from_buffer` (llama.cpp API variant)
  instead, which takes bytes + length — no filesystem needed.
  Available since llama.cpp b3910.

## Phase A conclusion

WIT world drafted (`wit/world.wit`).  Design memo (this file)
captured.  Phase B (crate skeleton + build.rs + basic Guest
trait) is the next concrete implementation step; not started
in this session.

## Related

- [[ggml_webgpu_wit_export_shipped]] — Layer 1 completeness.
- [[path_d_upstream_staging_2026_09_16]] — llama.cpp fork state.
- [[dispatch_configured_perf_lever_wip]] — the WebGPU crossing
  arc; the consumer inherits the fused-verb perf when it runs.
