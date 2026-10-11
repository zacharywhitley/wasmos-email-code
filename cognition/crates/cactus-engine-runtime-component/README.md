# `cactus-engine-runtime-component`

Wasm-first satisfier for `host:cactus-engine@0.1.0`.  Exports the
Cactus model resource backed by the forked `libcactus_wasm.a`,
static-linked at build time via wasi-sdk.

Pattern mirror: `needle-runtime-component`,
`litert-runtime-component`.  Composition chain:

```
<semantic>.wasm                    (imports host:cactus-engine)
      ⤒ composed with
cactus-engine-runtime-component.wasm  (THIS — exports host:cactus-engine)
      ⤒ composed with
wasi-browser-* satisfiers          (wasi:filesystem/clocks/io/cli)
   = <semantic>.wit-composed.wasm  (ready for the browser)
```

Any Cactus-family semantic component (`whistle-component`,
`needle-text-component`, `needle-vlm-component`,
`needle-tool-call-component`) plugs through this single satisfier.

## Build modes

### Stub (default)

```bash
cargo build -p cactus-engine-runtime-component --target wasm32-wasip1
```

Compiles the component with FFI shims that return
`ExecutionFailed("libcactus_wasm.a not linked …")` at every entry.
Workspace builds clean while the kernel port at
`~/git/cactus-wasm/wasip2-port` is in progress.

### Real (with libcactus_wasm.a)

```bash
# 1. Finish the kernel port (see ~/git/cactus-wasm/WASM_PORT_STATUS.md).
# 2. Build the library.
cd ~/git/cactus-wasm/cactus-engine
cmake -S . -B build-wasip2 \
  -DCMAKE_TOOLCHAIN_FILE=$WASI_SDK_PREFIX/share/cmake/wasi-sdk-pthread.cmake \
  -DCACTUS_WASM=ON
cmake --build build-wasip2

# 3. Link against it.
export CACTUS_WASM_BUILD_DIR=~/git/cactus-wasm/cactus-engine/build-wasip2
export WASI_SDK_PREFIX=~/wasi-sdk

cargo build -p cactus-engine-runtime-component \
  --target wasm32-wasip1 \
  --features cactus --no-default-features --release
```

Produces `target/wasm32-wasip1/release/cactus_engine_runtime_component.wasm`
with the full Cactus engine embedded.

## FFI contract

The real-link path adds `src/ffi.rs` with hand-written declarations
matching `cactus-engine/cactus_engine.h`.  Scaffolded in stub mode;
land FFI once the fork's `libcactus_wasm.a` builds.

Key C API verbs (from `cactus_engine.h`):

| C symbol             | WIT verb                              |
|----------------------|---------------------------------------|
| `cactus_init`        | `model.load-from-path`                |
| `cactus_destroy`     | drop                                  |
| `cactus_reset`       | `model.reset`                         |
| `cactus_models`      | `model.kinds-loaded`                  |
| `cactus_complete`    | `model.complete-text` + `complete-audio` |
| `cactus_transcribe`  | `model.transcribe`                    |
| `cactus_embed`       | `model.embed-text` + `embed-audio`    |
| `cactus_last_error`  | error-string lookup                   |
| `cactus_set_audio`   | (combined with transcribe-options)    |

## Current status

- 2026-10-09: scaffold ships, stub-mode build clean on
  `wasm32-wasip1`.  Live path awaits the kernel port
  (~/git/cactus-wasm/wasip2-port).
