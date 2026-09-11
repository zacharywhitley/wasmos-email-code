# build-integration example

Shows how a downstream crate wires `wasmos-component-opt` into its
build so the shipped bytes are already optimized when the runtime
loads them.

## Shape

```
example-build-integration/
├── Cargo.toml       # build-depends on wasmos-component-opt (path)
├── build.rs         # runs the Optimizer over input/component.wasm
├── input/
│   └── component.wasm   # pre-optimization input (whatever wit-component produced)
└── src/main.rs      # include_bytes!(env!("COMPONENT_OPT_WASM"))
```

## Try it

```
cd crates/wasmos-component-opt/examples/build-integration
cargo run
```

The build script prints a size-delta line via `cargo:warning=…`
(default cargo verbosity surfaces this), then `main.rs` reports the
embedded byte count.

## Env vars

- `WASMOS_COMPONENT_INPUT=/path/to/component.wasm` — override the
  input the script reads. Point CI at whatever `cargo-component` /
  `wit-component` produced.
- `WASMOS_RETAIN_EXPORT=a,b,c` — comma-separated exports to retain.
  Everything else is dropped by DCE (specialization; §19).

## Turning on Binaryen

The build script uses `Optimizer::new()...` with `wasm-opt` off so
this example builds without Binaryen on `PATH`. In a real wasmos
deploy pipeline, swap the builder for `Optimizer::wasmos()`:

```rust
let optimized = Optimizer::wasmos()
    .retain_export("wasi:my-world/run")
    .optimize(&bytes)?;
```

`Optimizer::wasmos()` = `-O2` + strip name/producers/debug custom
sections + run `wasm-opt` at `-Oz` on every embedded core module.
Requires `wasm-opt` on `PATH` — `brew install binaryen` on macOS.

## Where this lives in a real pipeline

```
source                  → wit-component / cargo-component
                       (build step 1)

pre-optimization .wasm  → build.rs (this example)
                           → wasmos-component-opt
                       (build step 2)

deploy artifact         → wasmos runtime instantiates the bytes
```

`wasmos-component-opt` runs at build/deploy time only. The runtime
never links or invokes it.
