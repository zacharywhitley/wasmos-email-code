# hello-wasi

Smallest end-to-end demo of the wasi-p2-rs sandwich.

The Rust source is `src/lib.rs`. It exports a single core-Wasm function
`run() -> i32` that touches three of the wasi-p2-* crates
(cli/environment, cli/args, clocks/monotonic, stdio) so that the
produced `.wasm` imports several `wasip2_host.*` symbols — enough to
exercise the Java shim beyond the clocks-only smoke test.

## Build

```sh
cargo build -p hello-wasi --target wasm32-unknown-unknown --release
```

## Run through the Endive shim

Once the Java shim grows a `run(...)` example (post-scaffold), the
recipe will be:

```sh
just build-wasm
# then, on the JVM:
mvn -pl adapters/endive exec:java \
    -Dexec.mainClass=run.tegmentum.wasip2.endive.HelloWasiRunner \
    -Dwasi.p2.rs.wasm=target/wasm32-unknown-unknown/release/hello_wasi.wasm
```

For the initial scaffold the acceptance target is the Java-side unit
test that loads `wasi_p2_clocks.wasm` (see
`adapters/endive/src/test/java`); `hello-wasi.wasm` is a companion
artifact that confirms the compiled module's import list matches the
shim's implemented primitives.
