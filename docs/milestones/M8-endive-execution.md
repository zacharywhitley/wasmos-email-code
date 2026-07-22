# Milestone 8 — Endive Execution

**Goal (plan §Milestone 8):** A standard component that cannot execute
natively on Endive executes successfully through WasmCM without
changes to the component or Endive.

**Status:** 🟡 adapter scaffold + smoke test landed. The Endive adapter
implements `wasmcm:host/core-engine` in Java on top of Endive's
public embedding API; a hand-authored `add` core-Wasm module runs
end-to-end through the adapter. **9/9 Java tests passing** (6
dispatcher-frame layout + 3 adapter smoke). Rust workspace untouched
— **354 tests passing / 0 failing / 1 ignored**.

The full exit-criterion "component through WasmCM through Endive"
requires the wasmcm-runtime Rust crate to be compiled to a Wasm blob
and loaded via the adapter — that's the M11 packaging story. M8
proves the adapter shape works and the Endive engine can be driven
through the same `HostEngine` contract the Rust adapters use.

Artifacts: [`../../adapters/endive/`](../../adapters/endive/).

---

## What landed

### Java Maven module at `adapters/endive/`

Standalone (not part of the Cargo workspace or the Endive tree).
Java 11 target, JUnit 5.10.2. Depends on `run.endive:runtime:1.0.1` +
`run.endive:wasm:1.0.1` from Maven Central — no source-tree Endive
build required.

### `src/main/java/run/tegmentum/wasmcm/endive/` — 22 Java files

- **`HostEngine`** — Java interface mirroring the Rust `HostEngine`
  trait method-for-method.
- **`WasmcmEndiveAdapter`** — implementation, wraps Endive's `Instance`
  builder and threads calls through `WasmFunctionHandle`.
- **Handles** — generic `Handle` newtype + six typed subclasses
  (`ModuleHandle`, `InstanceHandle`, `FuncHandle`, `MemoryHandle`,
  `TableHandle`, `GlobalHandle`), each with a 32-bit slot + 32-bit
  generation counter matching the Rust side.
- **Value types** — `Value`, `ValType`, `FuncType`, `MemoryType`,
  `TableType`, `GlobalType`, `ExternalType`, `ImportKey`,
  `FuncBinding`, `ExternBinding`, `ExternImport`,
  `EngineCapabilities`.
- **`Error` + `TrapCode`** — canonical variant mirrors; trap
  categorization is best-effort string matching on Endive's
  exception messages per
  [`docs/phase-0/04-endive-mapping.md`](../phase-0/04-endive-mapping.md)
  §Trap surfacing. Unrecognized messages flow through as
  `TrapCode.Other(message)` verbatim.
- **`CanonicalDispatcherFrame`** — v1 wire-format constants +
  `align_up` / `frame_size` / `offset_of` helpers matching Rust's
  `wasmcm-host-api::dispatcher`.
- **`GuestDispatch`** — numeric-callback companion for the func-
  import trampoline.

### `src/test/java/…/` — 9 tests

- `CanonicalDispatcherFrameTest` — every example from
  `docs/dispatcher-frame.md` §Examples plus a little-endian
  round-trip (6 tests).
- `WasmcmEndiveAdapterTest` — hand-authored `add(i32,i32) -> i32`
  module compiled + instantiated + called through the adapter;
  asserts `40 + 2 == 42`. Also checks `EngineCapabilities` and
  cross-adapter invalid-handle rejection (3 tests).

`mvn test` → BUILD SUCCESS.

---

## Endive rough edges surfaced

Documented in [`../../adapters/endive/README.md`](../../adapters/endive/README.md):

1. `memory64` unavailable on Endive today — reported as `false` in
   `EngineCapabilities`; `MemoryType.is64` is hard-wired `false`.
2. `Memory.grow(int)` takes `int`, not `long` — adapter downcasts
   from the WIT `u64` and surfaces overflow as `Error.Io(...)`.
3. `TableLimits.max()` returns a sentinel `LIMIT_MAX` value, not
   `Integer.MAX_VALUE` — needed a sentinel compare.
4. `FunctionSection.getFunctionType(idx)` uses defined-function-
   local index; `moduleExports` walks the import section to
   subtract imported-function count first.
5. Endive has two `ExternalType` classes and two `Memory` classes in
   different packages — the adapter fully-qualifies to disambiguate.

None of these needed Endive modifications — all handled inside the
adapter, preserving the ADR-002 "unmodified Endive" rule.

---

## Exit criterion

Plan §Milestone 8:

> A standard component that cannot execute natively on Endive
> executes successfully through WasmCM without changes to the
> component or Endive.

**Partially discharged.** The M8 slice proves:

- Endive can be driven through the exact same `HostEngine` contract
  the Rust adapters (mock, wasmtime-core) satisfy.
- The dispatcher-frame v1 wire format is bit-identical across Rust
  and Java implementations.
- Endive requires **zero source modifications** — the adapter
  compiles against `run.endive:runtime:1.0.1` unchanged from Maven
  Central.

The full end-to-end "load a WebAssembly Component through
wasmcm-runtime through the adapter through Endive" needs:

- **wasmcm-runtime cross-compiled to `wasm32-unknown-unknown`** as
  a distributable `wasmcm-runtime.wasm` blob (M11 — Portable Runtime
  Packaging).
- **A tiny Java host that loads the blob** into an Endive `Instance`
  with the adapter registered as its dispatcher, then calls a small
  component's export end-to-end.

Both are M11 packaging work; the M8 adapter is the substrate they
target.

---

## Follow-on

- **M9 — Fiji / Svalinn acceptance** is a Tegmentum-internal
  integration test; it needs access to those repos to execute.
  Deferred.
- **M10 — Generated canonical adapters** — the AOT optimization
  that replaces the interpreted lift/lower reference path with
  guest-generated core-Wasm adapter modules. Substantial work;
  independent of M8.
- **M11 — Portable runtime packaging** — build wasmcm-runtime.wasm +
  ship the tiny loader for Endive / JS / any other core-only engine.
  Closes the M8 exit criterion.
