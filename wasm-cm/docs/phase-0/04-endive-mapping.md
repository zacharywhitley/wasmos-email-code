# 04 — Mapping the Host ABI onto Endive

Each primitive in [`wit/core-engine.wit`](../../wit/core-engine.wit) is
mapped to a concrete Endive Java API call (path `run.endive.*`).
File and line citations are from `~/git/endive` on `main` as of the
Phase 0 spike.

The mapping demonstrates that **an Endive adapter can implement the
entire v0.1 host ABI using only Endive's public embedding API.** No
Endive source modification is required.

Verdict legend (per-primitive):

- **G** — green: direct fit, no adapter workaround required.
- **Y** — yellow: works, but the adapter must interpose logic (e.g. parse
  a trap message, cache a Machine factory, marshal callbacks through a
  numeric registry).
- **R** — red: cannot be implemented on unmodified Endive today.

## Modules

| Primitive | Endive mapping | Verdict |
|---|---|---|
| `compile(bytes) -> module` | `Parser.parse(InputStream)` → `WasmModule` (`wasm/src/main/java/run/endive/wasm/Parser.java:231`). Adapter wraps the `WasmModule` in a `module` handle. Optionally pre-runs the runtime compiler via `MachineFactoryCompiler.compile(WasmModule)` (`compiler/src/main/java/run/endive/compiler/MachineFactoryCompiler.java:60`) and stores the resulting `Function<Instance,Machine>` alongside the module for use at `instantiate`. | G |
| `module-imports(m)` | Iterate `WasmModule.importSection()` and convert each entry to `(import-key, external-type)`. | G |
| `module-exports(m)` | Iterate `WasmModule.exportSection()`; look up types via `WasmModule.typeSection()`. | G |

## Instances

| Primitive | Endive mapping | Verdict |
|---|---|---|
| `instantiate(m, imports) -> instance` | Build `ImportValues` (`runtime/src/main/java/run/endive/runtime/ImportValues.java:93`). For each function binding, allocate a `WasmFunctionHandle` lambda that marshals args to the guest dispatcher (see below). Then `Instance.builder(module).withMachineFactory(cachedFactory).withImportValues(iv).build()` (`runtime/src/main/java/run/endive/runtime/Instance.java:585`, `:1065`). Return the resulting `Instance` wrapped in an `instance` handle. | Y — adapter must build the lambda-to-dispatcher marshaller once per unique signature. |
| `instance-export-func(i, name)` | `instance.exports().function(name)` (`Instance.java:296`) → `ExportFunction`. Wrap in `func` handle. Fresh `ExportFunction` per lookup is fine; underlying machine is stable. | G |
| `instance-export-memory(i, name)` | `instance.exports().memory(name)` (`Instance.java:324`) → `Memory`. Adapter caches. | G |
| `instance-export-table(i, name)` | `instance.exports().table(name)` (`Instance.java:308`). | G |
| `instance-export-global(i, name)` | `instance.exports().global(name)` (`Instance.java:316`). | G |

Endive-specific detail: `Instance.Builder.build()` is single-shot — it
links imports, initializes data / element segments, and runs `_start`
in one call ([05-endive-gaps.md](05-endive-gaps.md) §4). WasmCM's
planner already computes an instantiation order (`InstantiationPlan`)
so this is compatible; cyclic import graphs are threaded through the
dispatcher callback-id (which is assigned before instantiation and
resolved after), not through post-build rebind.

## Functions

| Primitive | Endive mapping | Verdict |
|---|---|---|
| `func-type-of(f)` | Cached at export lookup time from `Instance.exportType(name)` (`Instance.java:262`). | G |
| `call(f, args) -> results` | `ExportFunction.apply(long... args)` (`ExportFunction.java:10`) for scalar signatures, `applyWithRefs` (`ExportFunction.java:13`) if any param or result is a reference type. Adapter converts WIT `value` → `long[]` (v128 spans two slots). Result `long[]` → `list<value>`. | Y — must special-case reference-typed signatures and v128 slot packing. |

## Memory

| Primitive | Endive mapping | Verdict |
|---|---|---|
| `memory-type-of(m)` | Endive's `Memory` interface exposes `initialPages()`, `maximumPages()`, `shared()` (`runtime/src/main/java/run/endive/runtime/Memory.java:7`). `is64` is always false (Endive has no `memory64`; see [05](05-endive-gaps.md) §3). | Y — `is64` hardcoded to false; will need re-visit if Endive adds memory64. |
| `memory-size-pages(m)` | `Memory.pages()` (`Memory.java:36`). | G |
| `memory-grow(m, delta)` | `Memory.grow(int delta)` returns previous page count or `-1` on failure (`Memory.java:39`, impl at `ByteBufferMemory.java:219`). Adapter translates `-1` → `error::io(...)`. Note: Endive's `int` cap is `RUNTIME_MAX_PAGES = 32767` (`Memory.java:19`). | Y — 32-bit page count is fine for v0.1 (no memory64). |
| `memory-read(m, off, len)` | `Memory.readBytes(int, int)` (`Memory.java:214`). Returns a copied `byte[]`. Adapter checks `off + len` against `pages() * 65536` before calling and surfaces bounds errors as `error::io(...)` rather than exception. | G |
| `memory-write(m, off, bytes)` | `Memory.write(int, byte[])` / `Memory.write(int, byte[], int off, int size)` (`Memory.java:212`). Bounds handling same as above. | G |
| `memory-read-uNN / fNN` | `Memory.readU8 / readU16 / readI32 / readU32 / readI64 / readF32 / readF64` (`Memory.java:210`+). Two-line adapter each. | G |
| `memory-write-uNN / fNN` | `Memory.writeByte / writeShort / writeI32 / writeLong / writeF32 / writeF64` (`Memory.java:212`+). | G |

## Tables

| Primitive | Endive mapping | Verdict |
|---|---|---|
| `table-type-of(t)` | `TableInstance.elementType()`, `.limits()` (`runtime/src/main/java/run/endive/runtime/TableInstance.java:12`+). | G |
| `table-size(t)` | `TableInstance.size()` (`TableInstance.java:14`). | G |
| `table-grow(t, delta, init)` | `TableInstance.grow(int, int, Instance)` for funcref, `.growWithRef(int, Object, Instance)` for externref (`TableInstance.java:41`, `:47`). | Y — element-kind dispatch; adapter picks the right overload. |
| `table-get(t, i)` | `TableInstance.ref(int)` (funcref) or `.objRef(int)` (externref) (`TableInstance.java:29`, `:35`). | Y — kind dispatch. |
| `table-set(t, i, v)` | `TableInstance.setRef(int, int, Instance)` or `.setObjRef(int, Object, Instance)` (`TableInstance.java:53`, `:60`). | Y — kind dispatch. |

## Globals

| Primitive | Endive mapping | Verdict |
|---|---|---|
| `global-type-of(g)` | `GlobalInstance.getType()` + `.getMutabilityType()` (`runtime/src/main/java/run/endive/runtime/GlobalInstance.java:8`+). | G |
| `global-get(g)` | `GlobalInstance.getValue()` for i32/i64/f32/f64, `.getValueLow()` + `.getValueHigh()` for v128 (`GlobalInstance.java:24`+). | G |
| `global-set(g, v)` | `GlobalInstance.setValue(long)` etc. Adapter enforces the mutable-flag itself (Endive's setter does not — see [05](05-endive-gaps.md) §5). | Y |

## The dispatcher pattern on Endive

Per [03-host-abi.md](03-host-abi.md) §The dispatcher pattern:

1. On `guest-dispatch.constructor(dispatcher-instance, "dispatch")`:
   adapter caches `dispatcher-instance.exports().function("dispatch")`.
2. For each function-import binding in an `instantiate` call:
   ```
   long callbackId = binding.callbackId;
   FunctionType type = toEndiveType(binding.type);
   WasmFunctionHandle handle = (instance, args) -> {
       // 1. serialize args to WasmCM's canonical dispatch-frame layout
       long[] argBuffer = packDispatchFrame(callbackId, args);
       // 2. allocate space in the dispatcher instance's memory via its realloc
       long argPtr = dispatcherRealloc.apply(argBuffer.length_bytes)[0];
       dispatcherMemory.write((int) argPtr, packedBytes);
       // 3. call dispatch
       long resPtr = dispatcher.apply(callbackId, argPtr, argBuffer.length)[0];
       // 4. read result layout back
       return unpackDispatchResult(dispatcherMemory, resPtr);
   };
   iv.addFunction(new ImportFunction(mod, name, type, handle));
   ```
3. This exactly matches the pattern Endive itself demonstrates in
   `wasi/src/test/java/wasi/WasiPreview1Test.java:117-127`
   (Javy component's `canonical_abi_realloc` invoked from a Java host).

**Verdict for the dispatcher pattern: G/Y.** The primitive is `G` on
Endive (dynamic `WasmFunctionHandle` lambdas that re-enter arbitrary
guest exports are the normal Endive import mechanism). The **Y** is
because WasmCM must define and stabilize the canonical `dispatch-frame`
byte layout — but that layout is a WasmCM concern, not an Endive one.

## Trap surfacing

Endive throws:

- `TrapException` (`runtime/src/main/java/run/endive/runtime/TrapException.java:6`) — message only, no kind enum.
- `WasmRuntimeException` — arithmetic traps: `"integer divide by zero"`, `"integer overflow"`.
- `WasmException` — exception-handling proposal throws.
- `WasmInterruptedException` — thread interrupt.
- `WasmEngineException("call stack exhausted", StackOverflowError)` — stack overflow (`InterpreterMachine.java:120`).

The adapter categorizes by matching known message strings:

```
"Trapped on unreachable instruction"       -> trap-code::unreachable
"out of bounds memory access"              -> trap-code::memory-out-of-bounds
"out of bounds table access"               -> trap-code::table-out-of-bounds
"integer divide by zero"                   -> trap-code::integer-divide-by-zero
"integer overflow"                         -> trap-code::integer-overflow
"invalid conversion to integer"            -> trap-code::invalid-conversion-to-integer
"null i31 reference" | "null structure ..."
| "null array reference" | "Trapped on ...
    null function reference"               -> trap-code::null-reference
"cast failure"                             -> trap-code::cast-failure
"indirect call type mismatch"              -> trap-code::indirect-call-type-mismatch
"call stack exhausted"                     -> trap-code::stack-overflow
WasmInterruptedException                   -> trap-code::interrupted
anything else                              -> trap-code::other(message)
```

The message table lives in the Endive adapter (`adapters/endive/…`),
not in the portable WasmCM runtime.

## Engine capabilities

Endive has no runtime capability query API
([05-endive-gaps.md](05-endive-gaps.md) §2). The adapter returns a
hard-coded record derived from the Endive README's completed-features
list, revised whenever WasmCM is compiled against a new Endive version:

```
engine-capabilities {
    multi-value:          true,
    reference-types:      true,
    bulk-memory:          true,
    multi-memory:         true,
    memory64:             false,   // not on the Endive roadmap yet
    function-references:  true,
    gc:                   true,
    exceptions:           true,
    threads:              true,
    simd:                 true,
    tail-call:            true,
}
```

## Summary

| Category | Green | Yellow | Red |
|---|---:|---:|---:|
| Modules | 3 | 0 | 0 |
| Instances | 4 | 1 | 0 |
| Functions | 1 | 1 | 0 |
| Memory | 12 | 2 | 0 |
| Tables | 2 | 3 | 0 |
| Globals | 2 | 1 | 0 |
| Traps / capabilities | 0 | 2 | 0 |
| **Total** | **24** | **10** | **0** |

**No red rows.** Every primitive in `wasmcm:host/core-engine@0.1.0` can
be implemented on unmodified Endive. Yellow rows require adapter logic
(kind dispatch, trap-message parsing, dispatcher marshalling) but no
change to Endive itself.

Remaining Endive-side limitations are documented in
[05-endive-gaps.md](05-endive-gaps.md); none of them makes any host
primitive impossible.
