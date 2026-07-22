# wasi-p2-rs :: Endive Shim

Java / Maven module implementing the `wasip2:host/primitives` WIT
interface on top of Endive.

Standalone: **not** part of the Cargo workspace and does not share a
parent POM with Endive itself.

## Layout

```
adapters/endive/
  pom.xml
  src/main/java/run/tegmentum/wasip2/endive/
    HostPrimitives.java         Java equivalent of wasip2:host/primitives
    JvmHostPrimitives.java      HostPrimitives implemented against System.*, java.io, java.nio
    WasiP2EndiveShim.java       walks a wasi-p2-*.wasm's imports and wires each into HostPrimitives
    HostErrorCode.java          host-error tag <-> C ABI return code
  src/test/java/run/tegmentum/wasip2/endive/
    WasiP2ClocksSmokeTest.java  the end-to-end shape-proof: loads
                                wasi_p2_clocks.wasm and asserts
                                monotonic time advances
```

## Build

Requires Java 11+ and Maven 3.8+.

```sh
mvn -q compile
mvn -q test
```

`mvn test` is safe on a fresh checkout: the smoke test is
conditionally skipped when
`target/wasm32-unknown-unknown/release/wasi_p2_clocks.wasm` (from
the top-level Cargo workspace) is not present. To run it end-to-end:

```sh
# from the repo root
cargo build --workspace --target wasm32-unknown-unknown --release
cd adapters/endive
mvn -q test
```

Alternatively, point `wasi.p2.rs.wasm.dir` at any directory containing
the built `.wasm` files:

```sh
mvn -q test -Dwasi.p2.rs.wasm.dir=/absolute/path/to/wasm
```

## Design rules (mirror of wasm-cm ADR-002)

- **No WASI semantics live in this module.** Every operation is a
  leaf call on `HostPrimitives`; anything WASI-shaped is the Rust
  crates' job.
- **Handles are opaque `int` / `long`.** File descriptors and preopen
  ids are host-owned integers, never Java `File` objects on the wire.
- **Byte-oriented boundary.** Strings cross the boundary via
  `(len, read)` primitive pairs, never as reference-typed arguments.
- **`Xlint:all -Werror`.** Any Java warning fails the build.
