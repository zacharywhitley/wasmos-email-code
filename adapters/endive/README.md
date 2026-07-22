# Endive Adapter

Java / Maven module — **not** part of the Cargo workspace.

Implements `wasmcm:host/core-engine@0.1.0` (see
[`../../wit/core-engine.wit`](../../wit/core-engine.wit)) on top of Endive's
public embedding API. This is the first Java-side code in WasmCM and the
acceptance target for the "Component Model on unmodified Endive" thesis
(Milestone 8 of the plan).

## Layout

```
adapters/endive/
  pom.xml                         standalone Maven build
  src/main/java/run/tegmentum/wasmcm/endive/
    HostEngine.java               Java equivalent of the Rust HostEngine trait
    WasmcmEndiveAdapter.java      Endive-backed HostEngine implementation
    WasmcmRuntimeGuestLoader.java loader for wasmcm_runtime_guest.wasm; wires
                                  the adapter as the guest's env module
    Handle.java                   generation-checked handle newtype
    {Module,Instance,Func,Memory,Table,Global}Handle.java
    Value.java, ValType.java      core-Wasm value types
    Error.java, TrapCode.java     canonical error + trap enums
    FuncType.java, MemoryType.java, TableType.java, GlobalType.java
    ExternalType.java             import/export kind discriminator
    ImportKey.java, FuncBinding.java, ExternBinding.java, ExternImport.java
    CanonicalDispatcherFrame.java v1 wire format (align_up / frame_size / …)
    GuestDispatch.java            numeric-callback dispatcher companion
    EngineCapabilities.java       flat capability record
  src/test/java/run/tegmentum/wasmcm/endive/
    WasmcmEndiveAdapterTest.java  end-to-end smoke test (add module)
    CanonicalDispatcherFrameTest.java  §Examples from dispatcher-frame.md
    WasmcmRuntimeGuestEndToEndTest.java
                                  loads a real component through
                                  wasmcm_runtime_guest.wasm on top of Endive
  src/test/resources/
    scalar-component.wasm         01-scalar fixture (add(u32,u32) -> u32)
```

## End-to-end acceptance

`WasmcmRuntimeGuestEndToEndTest` drives the M8 exit criterion in practice:
it loads `target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm`
into an Endive `Instance` with the adapter registered as the satisfier for
every `env.host_*` import, then calls `wasmcm_parse_v2` /
`wasmcm_instantiate_v2` / `wasmcm_call_export_v2` to run the
`add(u32, u32) -> u32` scalar component through the portable Rust runtime.

The test is skipped cleanly on a fresh checkout that has not built the guest
crate — build it first with:

```
cargo build -p wasmcm-runtime-guest --target wasm32-unknown-unknown --release
```

or point `WasmcmRuntimeGuestLoader.SYSTEM_PROPERTY`
(`-Dwasmcm.runtime.guest.wasm=/path/to/blob.wasm`) at the blob explicitly.

## Building

Requires Java 11+ and Maven, plus Endive's `run.endive:{runtime,wasm}:1.0.1`
resolvable via Maven Central (or a local `mvn install` inside
`~/git/endive`).

```
cd adapters/endive
mvn compile
mvn test
```

## Design constraints

Per [ADR-002](../../docs/decisions/ADR-002-core-engine-boundary.md):

- **No Component Model semantics live here.** All CM logic
  (lift/lower, resources, linking, type identity) is in the guest-side Rust
  portable runtime.
- **Handles are generation-checked**, never raw pointers.
- **Traps flow through `TrapCode`**, which parses Endive's exception messages
  per [`docs/phase-0/04-endive-mapping.md`](../../docs/phase-0/04-endive-mapping.md)
  §Trap surfacing.
- **Function imports use the numeric callback pattern** described in
  [`docs/dispatcher-frame.md`](../../docs/dispatcher-frame.md). Each
  `extern-binding::func` produces an Endive `WasmFunctionHandle` that
  marshals args through the v1 dispatch frame into
  `wasmcm_dispatch(callback_id, arg_ptr)` on the guest CM runtime instance.

If more than trivial CM-aware code appears here the design has drifted — fix
it in the Rust crates.

## Endive rough edges surfaced by the mapping

- **`memory64` unavailable** on Endive today. Reported as `false` in
  `engine-capabilities`; `memory-type::is64` is hard-wired `false`.
- **Endive's `Memory` interface exposes `.grow(int)` (not long)**; the
  adapter downcasts the `u64` delta from the WIT interface and surfaces
  overflow as `error::io(...)`.
- **Trap categorization is best-effort string matching.** Any unrecognized
  message flows through as `trap-code::other(message)` verbatim.
- **GC reference types beyond the basic `funcref`/`externref` pair** map
  down to `externref` on the wire. The guest CM runtime is responsible for
  stricter GC-heap-type identity — that's an ADR-002 boundary rule, not a
  limitation.
