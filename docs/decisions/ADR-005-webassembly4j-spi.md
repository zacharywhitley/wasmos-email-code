# ADR-005 — Java Host Layer on webassembly4j SPI + Bindgen

- Status: **Accepted with caveat** (M8 follow-through)
- Date: 2026-07-22
- Depends on: [ADR-001](ADR-001-portable-component-runtime.md),
  [ADR-002](ADR-002-core-engine-boundary.md)
- Related: [`../milestones/M8-endive-execution.md`](../milestones/M8-endive-execution.md),
  `adapters/endive/` (this repo), `~/git/wasi-p2-rs/adapters/endive/`

## Context

ADR-002 froze the core-engine boundary. Its concrete Java-side landing
in M8 is `adapters/endive/` — ~3,208 hand-written lines that (a) drive
Endive's native API to load and instantiate `wasmcm_runtime_guest.wasm`,
(b) introspect components via shell-out to `wasmcm inspect --wit`, and
(c) verify world shapes for the sandwich. The wasi-p2-rs sibling repo
adds another 916 lines of the same shape for its own capability
provider (`JvmHostPrimitives` + `WasiP2EndiveShim`).

That surface has two structural problems:

1. **Engine lock-in.** Every method call in
   `WasmcmEndiveAdapter.java` (729 lines) speaks Endive types directly
   (`run.endive.runtime.Instance`, `run.endive.wasm.WasmModule`, etc.).
   Adding wasmtime or WAMR as an alternative host engine requires
   rewriting the adapter, not swapping a dependency.
2. **Hand-written WIT introspection.**
   `WitIntrospector.java` (279 lines) + `WorldManifest.java` (151
   lines) shell out to `wasmcm inspect --wit --format=json` and hand-parse
   the result. Any WIT-level change requires a code edit on the Java
   side; there is no generated code path.

Meanwhile a sibling project — `~/git/webassembly4j/` — already exists
as **a unified Java API for executing WebAssembly across multiple
runtimes** (README:3). Its surface, verified by reading:

### SPI import/export shapes (all present)

- **Host-function imports.** `HostFunctionDefinition`
  (`webassembly4j-api/src/main/java/ai/tegmentum/webassembly4j/api/HostFunctionDefinition.java:1-41`)
  bundles `(moduleName, functionName, ValueType[] params, ValueType[]
  results, HostFunction body)`. Plumbed into Endive via
  `EndiveModuleAdapter.instantiate(LinkingContext)`
  (`endive4j-provider/…/EndiveModuleAdapter.java:91-108`).
- **Linear memory.** `Memory`
  (`webassembly4j-api/…/Memory.java:1-83`) exposes `byteSize`,
  `pageCount`, `maxPageCount`, `grow(pages)`, `read(offset,length)`,
  `write(offset, bytes)`, plus a bulk `write(offset,bytes,srcOffset,length)`
  default. Endive-backed at
  `endive4j-provider/…/EndiveMemoryAdapter.java:1-60`. Note:
  `asByteBuffer()` throws on Endive
  (`EndiveMemoryAdapter.java:37-40`) — Endive does not expose a
  direct `ByteBuffer` view, and callers must use `read`/`write`.
- **Tables and globals.** `Table` + `Global` interfaces plus batch
  `Instance.getGlobals(String...)` / `setGlobals(Map)`
  (`Instance.java:43-75`). Endive impls in
  `EndiveTableAdapter.java` (29 lines) + `EndiveGlobalAdapter.java`
  (80 lines).
- **Component model.** `Component` (`webassembly4j-api/…/Component.java:1-110`) +
  `ComponentInstance` (`webassembly4j-api/…/ComponentInstance.java:1-204`)
  exist for providers that host CM natively (wasmtime4j-provider).
  **Endive's `loadComponent()` throws `UnsupportedFeatureException`**
  (`endive4j-provider/…/EndiveEngineAdapter.java:70-73`). This is
  intentional and correct: Endive is a core-Wasm engine, and the
  wasmcm sandwich runs the entire Component-Model surface *inside*
  `wasmcm_runtime_guest.wasm` (a core module). We use the SPI's
  core-Wasm surface, not its Component surface.

### Endive provider fidelity

Full core-Wasm implementation. 1,409 lines across 13 files. The
only two `Unsupported`/`throws` sites are the two expected ones:
`loadComponent` (above) and `Memory.asByteBuffer` (above). Every
other SPI method has a real Endive-backed body — module loading,
linking-context wiring (WASI + host functions), memory read/write,
function invocation with typed conversion, global read/write, module
introspection, and a `GcExtension` for wasm-gc.

### Bindgen coverage

`WitTypeCategory`
(`webassembly4j-bindgen/src/main/java/ai/tegmentum/webassembly4j/bindgen/wit/WitTypeCategory.java:25-55`)
declares PRIMITIVE, RECORD, VARIANT, ENUM, FLAGS, LIST, OPTION,
RESULT, TUPLE, RESOURCE. `WitTypeKind`
(`webassembly4j-bindgen/…/wit/WitTypeKind.java:31-852`) provides
structural modelling for all 10 categories with size-in-bytes and
compatibility checks.

**Resources are the caveat** (bindgen 1.x). `ModernCodeGenerator.generateResource`
(`webassembly4j-bindgen/…/generator/ModernCodeGenerator.java:191-233`)
emits an `AutoCloseable` class with an opaque `long handle` field —
but no constructor methods, no instance methods, no own/borrow
distinction, and an empty `close()` body (line 229 comment reads
`Resource cleanup - to be implemented by runtime`). Type-level
resource identity is modelled; operational resource dispatch (canon
`resource.new`/`.drop`/`.rep`, own vs borrow lifecycles, method
invocation on a resource receiver) is not generated.

For the wasi-p2-* WITs currently in play (clocks, random, io, cli
stdio, filesystem) this is not blocking — the WITs use only
primitives, strings, options, records, lists, and enums. For future
WITs that expose resource-shaped Java surfaces (e.g. `wasi:filesystem`
descriptors used as own/borrow rather than via
`read-via-stream`-style factory calls) this would need a bindgen
enhancement.

**Update (2026-07-23) — bindgen 2.0 landed.** The caveat above is now
**substantially closed**. Invoked with `--runtime-provider <NAME>`,
the generator emits a `<NAME>` runtime-provider SPI interface plus a
`<NAME>Registry` carrier, and rewrites every resource method body
(constructor factory, static, instance, and `close()`) to dispatch
through the registry. Design writeup:
`~/git/webassembly4j/webassembly4j-bindgen/docs/design-2.0.md`;
implementation:
`ai.tegmentum.webassembly4j.bindgen.generator.RuntimeProviderCodeGenerator`.
`wasmos-embedder-generated` regenerated with real, dispatching
bodies; wasi-p2-rs's `WasmosEmbedderConnector` shrunk from 392 LOC of
hand-written glue to ~160 LOC of boot shim + a ~250 LOC
`WasmcmEmbedderRuntime` SPI impl (the "one per embedder" leg of
ADR-006). The residue explicitly not closed by bindgen 2.0:

- **Own/borrow lifecycle beyond `close()`.** The generated Java
  surface still doesn't distinguish `own<T>` from `borrow<T>` in
  method signatures (both compile to the same Java type). A future
  bindgen 2.x bump would add the distinction if a WIT world exercises
  it meaningfully.
- **Per-instance `introspect` / `verify-world`.** The SPI dispatches
  reach the JVM provider cleanly, but `WasmcmRuntimeGuestLoader` has
  no runtime-guest export addressable from an instance handle that
  would service them. `WasmcmEmbedderRuntime` reports failure with a
  specific `TODO(bindgen 2.x)`-marked message. The gap is at the
  runtime guest, not at bindgen.

### Version + Maven story

- Group: `ai.tegmentum.webassembly4j`. Current version: **2.5.1**
  (`~/git/webassembly4j/pom.xml:3`).
- `endive4j-provider` transitively pulls `run.endive:runtime`,
  `run.endive:wasm`, `run.endive:wasi` (compile scope) plus
  `run.endive:compiler` as `optional`. Consumers add
  `endive4j-provider` and get Endive automatically.
- `webassembly4j-bindgen` packaging is `maven-plugin`
  (`webassembly4j-bindgen/pom.xml`) — WIT→Java runs at build time
  via `<plugin>` config, not a runtime jar.

### Concrete before/after

`~/git/wasm-cm/adapters/endive/` (3,208 lines total; migration
target lines):

| File | LOC | After |
|---|--:|---|
| `WasmcmEndiveAdapter.java` | 729 | ~200 lines against the webassembly4j `Engine`/`Module`/`Instance` API |
| `WasmcmRuntimeGuestLoader.java` | 718 | Stays hand-written; SPI-based instead of Endive-typed |
| `WitIntrospector.java` | 279 | Deleted; replaced by bindgen-generated bindings |
| `WorldManifest.java` | 151 | Deleted; world-shape check becomes generated code |
| `CanonicalDispatcherFrame.java` + supporting handle/type shims | ~1,331 | Mostly deletable — SPI's `Function`/`Memory`/`Global` handles replace hand-written wrappers |

Net: ~2,000-line reduction with a strictly stronger story (portable
across every provider webassembly4j supports).

`~/git/wasi-p2-rs/adapters/endive/` (916 lines):

| File | LOC | After |
|---|--:|---|
| `WasiP2EndiveShim.java` | 441 | ~150 lines; SPI-neutral shim |
| `JvmHostPrimitives.java` | 407 | Unchanged — pure Java capability provider, engine-agnostic |
| `HostPrimitives.java` / `HostErrorCode.java` | 68 | Unchanged |

### The three walls, re-expressed

The sandwich-e2e agent flagged three architectural walls in
`~/git/wasm-cm/crates/wasmcm-runtime/`:

1. Guest ABI needs `wasmcm_instantiate_with_imports_v2` with an
   imports frame.
2. Runtime needs a host-callback-backed `ImportedInstance` variant
   (M9 slice — canon `lower` still traps `Unsupported` at bind
   time).
3. Component-level `wasip2:host/primitives` imports have no route
   to Java lambdas.

**All three are Rust-side runtime walls, not Java-side walls.**
Adopting the SPI does not knock them down. It does, however,
change *where* they land on the Java side: instead of hand-written
Endive plumbing carrying the host callbacks, the eventual solution
routes them through
`HostFunctionDefinition`s in the `LinkingContext` — a much smaller
Java surface that will not need reworking per engine.

## Decision

**Adopt webassembly4j SPI + bindgen as the Java host layer for
both `adapters/endive/` modules.** With the caveat: **activation
in code paths that require resource own/borrow lifecycle is gated
on bindgen resource-generation completeness.** Today's wasi-p2-*
WITs do not exercise that path; if a future WIT needs it, the fix
is either (a) contribute the bindgen enhancement upstream to
`~/git/webassembly4j/webassembly4j-bindgen/` or (b) keep a
hand-written slice for that specific resource type and generate
the rest.

### Migration order

1. **wasi-p2-rs first (smaller, lower blast-radius).** Add
   `endive4j-provider` + `webassembly4j-bindgen` (Maven plugin) to
   `adapters/endive/pom.xml`. Introduce a new `WasiP2Engine` class
   that talks the SPI. Keep the existing `WasiP2EndiveShim`
   compiling for one release cycle behind a `@Deprecated` marker so
   consumers migrate incrementally. Remove `WitIntrospector`-shape
   code by adopting the bindgen Maven plugin for WIT-typed bindings.
2. **wasm-cm second.** Same pattern: add the SPI, introduce
   `WasmcmEngine` that delegates to a `webassembly4j` provider,
   have `WasmcmRuntimeGuestLoader` use `Engine.loadModule` +
   `Module.instantiate(linkingContext)` instead of the Endive-typed
   path. Delete `WasmcmEndiveAdapter.java` after tests migrate.
   `WitIntrospector.java` + `WorldManifest.java` deleted wholesale
   when bindgen-generated bindings replace the shape check.
3. **Update ADR-002** to reference `webassembly4j`'s
   `Engine`/`Module`/`Instance` as the canonical boundary rather
   than Endive-specific types. ADR-002's substantive rules
   (no CM concepts in adapters, handle safety, capability probing)
   remain unchanged.

### Rejected

- **Do nothing / keep hand-written glue.** Locks us to Endive.
  Every new engine (wasmtime4j, wamr4j, graalwasm4j) requires an
  ADR-002-shaped rewrite. Contrary to the spirit of ADR-001
  (portable runtime, portable host boundary).
- **Migrate wasm-cm first.** wasm-cm's Java layer is 3.5× larger
  and drives the sandwich; blast radius on regression is much
  higher. wasi-p2-rs is the safer first landing.
- **Additive-only, no deletions.** Would leave two parallel
  Java paths indefinitely. Commit to migration, don't fork.

## Rationale

The webassembly4j SPI was written for exactly this shape of
consumer: a project that needs to speak core-Wasm to a host
engine and does not want to marry that choice to any particular
runtime. `wasmcm-runtime-guest.wasm` is a core-Wasm module; the
sandwich runs entirely on the core-Wasm subset of the SPI, which
is where the SPI is most mature (four providers ship: Endive,
Wasmtime, WAMR, GraalWasm).

The bindgen resource-generation gap is real but bounded: it does
not affect what M8 delivers today, and it is remediable in the
same repo when the need lands. Blocking on it would be pre-optimizing
for a WIT surface we have not yet needed.

The three runtime walls do not shift, but the Java side of their
eventual solution shrinks: `HostFunctionDefinition` in a
`LinkingContext` is a clean expression of "wire the host callback
here"; there is nothing in the SPI that the Rust runtime cannot
reach through it.

## Consequences

- **`adapters/endive/pom.xml`** (both repos) gains
  `ai.tegmentum.webassembly4j:webassembly4j-api` and
  `ai.tegmentum.webassembly4j:endive4j-provider` at compile scope,
  plus the `webassembly4j-bindgen` Maven plugin at build scope.
  Direct `run.endive:*` deps are dropped (transitively pulled by
  the provider).
- **~2,500 lines net deletion** across both repos once migration
  completes. Every remaining line is either capability-provider
  business logic (which stays hand-written and is engine-agnostic)
  or SPI shim (which replaces Endive-specific code).
- **`WitIntrospector.java` deletion cascades to
  `wasmcm inspect --wit --format=json`** — that CLI entrypoint
  loses its primary consumer. Keep it (it's still useful for
  humans and other integrations) but it stops being a
  build-time dependency of the Java layer.
- **`docs/milestones/M8-endive-execution.md` gets a follow-up
  note** — the exit criterion (`WasmcmRuntimeGuestLoader` runs
  through unmodified Endive; 10/10 Java tests) remains true; the
  implementation shifts from Endive-typed to SPI-typed. No
  milestone re-open, no status change on the board.
- **Downstream milestone ripple** — none. M8 was the only
  milestone whose implementation was Endive-typed; M9/M10 are
  Rust-side.
- **Version pin: `ai.tegmentum.webassembly4j:2.5.1`.** Locked
  in both `pom.xml` files. Bumps get their own PR with a
  changelog scan; do not float.
- **CI**: existing Java test suite must stay green through
  migration. Feature-flag the SPI path if needed for the
  intermediate commit.

## Deferred

- **Bindgen resource-generation completeness.** Constructor / method
  emission and `resource.drop` dispatch are now covered by
  bindgen 2.0 (see the Update note above). **Own/borrow lifecycle
  beyond `close()`** remains deferred — needed when a wasi WIT with
  resource-shaped Java surface enters play with meaningful own/borrow
  semantics. Contribute upstream to
  `~/git/webassembly4j/webassembly4j-bindgen/` when that lands.
- **Multi-engine sandwich stories.** The whole point of adopting
  the SPI is that swapping to `wasmtime4j-provider` or
  `wamr4j-provider` becomes a Maven dep change. First non-Endive
  engine we exercise in the sandwich is out of scope for this
  ADR; it gets its own follow-up when we pick which one and why.
- **`Memory.asByteBuffer` fallback.** Endive throws on this call;
  a subset of Java callers may prefer the ByteBuffer view for
  zero-copy semantics. If it becomes a hotspot for wasmcm-runtime-guest
  bulk data transfer, either use `read`/`write` throughout (current
  plan) or use a provider that supports ByteBuffer (wasmtime4j)
  behind an `unwrap`.
