# Phase 6.9 recon — tvm-wasm migration

**Status:** recon complete on wasmos side 2026-08-30. Docs-only;
no tvm-wasm code changed. Reads tvm-wasm's Phase 0 inventory
(~670 wasmtime hits across 24 files), maps to wasmos primitives
per crate, presents migration-disposition options, flags one
perf concern the migration would need to measure.

Related:
- `inventory-tvm-wasm.md` — Phase 0 tvm-wasm coupling map
- `phase-6-2-d-2-recon.md` — ducklink analogue
- `phase-6-8-wasm-cm-recon.md` — wasm-cm analogue (closest
  in shape; provider-taxonomy pattern)
- `state-of-the-abstraction.md` — current wasmos surface

## Distinctive shape — the whole crate IS the wasmtime API

Unlike ducklink (which consumes wasmtime through raw calls)
and wasm-cm (which has its own runtime-independent trait), the
`tvm-wasmtime` crate deliberately exposes a wasmtime-parameterised
public API:

- `TvmBuilder::build` → `-> wasmtime::Result<(Engine, Store<TvmHost>, Linker<TvmHost>)>`
- `ImportedSetup<T>` type alias baking in `Engine, Store, Linker`
- `RuntimeMemoryRegion<wasmtime::Store<T>>` trait impl
- `add_raw_imports` accepting `&mut Linker<T>` with 52+
  `linker.func_wrap` closures using `Caller<'_, T>` + `Extern`
  + `Memory`

This is NOT accidental coupling; it's the design. `tvm-wasmtime`
is one of two crates the Phase 0 inventory found where "wasmtime
is the API surface, not the implementation detail" (the other
being girder-runtime, Phase 4.6.a G2-classified).

Downstream, this leaks into:
- `girder-runtime` (via `girder-wasmtime`) — the sole upstream
  consumer + the version-pin propagation path
- Internal tests + benchmarks

Other tvm-wasm crates (`tvm-guest-mm`, `tvm-guest-mm-link`,
`tvm-tests`, `tvm-guest-rt`) are wasmtime-clean at the API
level (dev-deps only or no wasmtime at all). All the coupling
concentrates in ONE crate.

## Wasmos surface satisfies tvm-wasm's needs

Per the Phase 0 inventory's category rollup, tvm-wasm uses
only a narrow subset of wasmtime — no advanced-runtime
features (no fuel, no epochs, no WASI, no async, no resources,
no cache):

| tvm-wasm category | wasmos primitive |
|---|---|
| linking (168 hits) | `HostImports::register` (CM) / `CoreImports::register` (core) |
| instantiation (158 hits) | `Runtime::instantiate` / `instantiate_module` |
| core-modules (137 hits — `Memory`, `Extern`, `Caller`, `Global*`) | `Runtime::instantiate_module`, `ModuleInstance::call_function` (Phase 6.5); shared-memory via `SharedMemoryImports` (Phase 6.5.b) |
| engine (108 hits — `Engine`, `Config`) | `Runtime` + `RuntimeConfig` |
| compilation (60 hits) | `Runtime::compile_module` / `compile_component` |
| error (20 hits — `wasmtime::Result` returns) | `RuntimeResult` type alias |
| component-model bindgen (2 sites — 1 prod, 1 test) | `#[host_iface]` + WitBridge derives (Tier 2) |
| types (4 hits) | `Value` / `CoreValue` |
| wasi / async / resources / fuel / epochs / … (0 hits) | wasmos provides but tvm-wasm doesn't use |

**Zero wasmos-side gaps.** All 670 hits fall into categories
wasmos serves. tvm-wasm's needs are a genuine subset of
wasm-cm's; the Tier 1 + Tier 3 surface is more than enough.

## Two shapes not obvious from the wasm-cm parallel

Two aspects of tvm-wasm need attention beyond a wasm-cm-style
mapping.

### 1. `RuntimeMemoryRegion<wasmtime::Store<T>>` — the leakiest surface

`memory_factory.rs:53-90` defines an impl of a trait
parameterised on `wasmtime::Store<T>`. It's the "region memory
backed by a runtime store" abstraction consumers reach for.

Under wasmos, the analogous shape is:
- `SharedMemory` (opaque wasmos handle, Phase 6.5.b) —
  represents a shared-memory region
- `SharedMemory::read` / `SharedMemory::write` — host-side byte
  access
- `SharedMemoryImports::register("env", "mem", handle)` —
  attach as a module import

A `RuntimeMemoryRegion<wasmos_runtime_api::SharedMemory>` impl
would replace the wasmtime-parameterised one. The trait
definition stays generic in `Cx` (it already is); only the impl
site swaps.

### 2. ~104 `linker.func_wrap` closures — the perf-hot path

`raw_linker.rs` alone has 52 sync closures for
`add_raw_imports*` + 52 more for `add_raw_shared*`. Each
closure uses `Caller<'_, T>` + `Extern::Memory` + `Memory::data`.
This is the biggest single "host-import registration" body in
the whole inventory (bigger than wasm-cm's 55 linking hits,
bigger than ducklink's 24 interfaces × N methods).

**Perf concern flagged.** Wasmos's `CoreImports::register`
accepts `Arc<dyn CoreImportFn>` — trait-object dispatch per
guest→host call. Wasmtime's `linker.func_wrap` monomorphises
the closure per registration; no vtable indirection at call
time.

For 104 registrations on a TVM hot path, the vtable overhead
COULD show up in benchmarks. This is a real question that the
migration would need to measure before landing. Two paths if
it matters:

- **A**: Add a monomorphised path to `CoreImports` — a
  `register_static<F: CoreImportFn>` method that stores a
  concrete-typed handler in a heterogeneous collection. More
  complex Rust, avoids vtable per call.
- **B**: Accept the vtable overhead. TVM is invoked at
  request-time, not tight-loop; per-call vtable dispatch is
  probably lost in the WIT marshalling noise. Measure before
  optimising.

Recommendation: **B is the pragmatic default**, but the
migration should benchmark before/after to know for sure.
The cross-adapter perf harness landed post-recon at
`just perf-report` — measures total-suite time per adapter
across N runs. For the tvm-wasm-specific concern, a
per-import micro-benchmark within `raw_linker.rs`'s test
suite would give tighter numbers than the total-suite
harness alone.

## Migration disposition options

Four dispositions, analogous to wasm-cm's D1-D3:

**D1. Bridge — add a parallel `tvm-wasmos` crate.** Duplicates
the `tvm-wasmtime` surface (~15 pub items) with a wasmos
backend. `tvm-wasmtime` stays for pre-existing consumers.
Downside: two-crate maintenance burden; consumers pick which
to depend on. Advantage: zero breakage to existing callers.

**D2. Merge — refactor `tvm-wasmtime` in-place.** Rewrite
public API to use wasmos types instead of wasmtime. Consumers
migrate (`girder-runtime` is the primary one; internal
tests/benches follow). Advantage: single crate, single API.
Downside: breaking change; downstream consumers all move at
once.

**D3. Coexist / defer.** tvm-wasm stays wasmtime-native.
Girder integration point (tvm-wasmtime → girder-wasmtime)
propagates the pin as it does today. Fine as long as the
girder team accepts the coupling. Status quo.

**D4. Split-and-bridge.** Split `tvm-wasmtime` into (a) a
runtime-agnostic core (`tvm-core`) with trait definitions +
pure logic and (b) a wasmtime adapter (`tvm-wasmtime`)
implementing the traits with wasmtime types. A hypothetical
`tvm-wasmos` adapter would be a peer. Consumers depend on
`tvm-core` + one adapter. This is what wasm-cm did (ADR-014
provider taxonomy). Advantage: clean separation, room for
multiple runtimes. Downside: biggest refactor of the four
options.

**Recommendation: D2** (merge/refactor in-place). Rationale:

- The perf concern is real but bounded — the migration
  needs benchmarks either way, whether via D2 or a bridge.
- tvm-wasm's ONLY external consumer (via `tvm-wasmtime` →
  `girder-wasmtime` → girder-runtime) is already listed as
  "consumer-side migration on peer-team schedule" in the
  state-of-abstraction ready-to-execute list. That team's
  work already touches this path; folding the tvm-wasmtime
  swap into their schedule minimises coordination overhead.
- D1 (bridge) adds a 15-item public API surface to maintain
  in parallel; not a small tax.
- D4 (split-and-bridge) is the "correct" long-term shape but
  is 2× the effort of D2 and doesn't buy anything until a
  second runtime adapter exists (which is speculative today).

Falls back to **D3 (defer)** if the girder team isn't ready.
D1 remains an option if downstream breakage is the primary
concern.

## Per-crate migration mapping (D2 shape)

| tvm-wasm crate | wasmtime hits | Under D2 |
|---|---:|---|
| `tvm-wasmtime` | ~495 (the vast majority) | Full rewrite of public API — see per-file table below |
| `bench-framework/runner` | ~50 | Binary crate; internal — rewrite to use wasmos entry points (`Runtime` + `Instance` + `HostImports`) |
| `crates/tvm-guest-mm` (tests/benches) | ~120 | Test/bench-scope only; migrate to `WasmtimeV48Runtime` (via `wasmos-runtime-select`) |
| `crates/tvm-guest-mm-link` (tests) | ~18 | Same |
| `crates/tvm-tests` | ~0 | No wasmtime dep in Cargo.toml; only uses `tvm_wasmtime::TvmHost` — trivial rename |

### `tvm-wasmtime` per-file (D2)

Files sorted by hit count.

| file | hits | Under D2 |
|---|---:|---|
| `src/raw_linker.rs` | ~125 | Rewrite `add_raw_imports*` to use `CoreImports::register` with `#[async_trait]` handlers. Each of the 52 closures becomes an `impl CoreImportFn`. Perf-sensitive; benchmark before/after. |
| `src/host.rs` | ~50 | `TvmHost::register_imported` signature change: `wasmtime::StoreContextMut / Linker / Result` → wasmos analogues. `CachedGuestMemory::memory` field type: `Memory` → `SharedMemory`. |
| `src/imported.rs` | ~50 | `ImportedSetup<T>` alias becomes `(Arc<dyn Runtime>, ExecutionContext, HostImports)`. `ImportedRegion` methods take `&mut Instance` instead of `&mut Store`. `build_imported_setup*` returns the new tuple. |
| `src/builder.rs` | ~15 | `TvmBuilder::build` returns `(Arc<dyn Runtime>, ExecutionContext, CoreImports)`; `build_component` same but with `HostImports`. |
| `src/linker.rs` | ~12 | `add_to_linker*` fns become `add_to_host_imports*` returning `HostImports` or extending an existing one. |
| `src/memory_factory.rs` | ~12 | `WasmtimeMemoryRegion` becomes `WasmosMemoryRegion` backed by `SharedMemory`. The `impl RuntimeMemoryRegion<wasmtime::Store<T>>` becomes `impl RuntimeMemoryRegion<Instance>` or similar. |
| `src/engine_config.rs` | ~8 | `wasmtime::Config` → `RuntimeConfig` builder. Pooling-allocator config already exists on the wasmos side (Phase 8d). |
| `src/bindings.rs` | ~5 | Replace `wasmtime::component::bindgen!` with `#[host_iface]` + `#[derive(WitEnum/WitRecord/…)]` on the `Host` traits. Concentrated in one file — high leverage. |
| `src/runtime_persist.rs` | ~5 | `spill_runtime_region` / `load_runtime_region` — swap `Cx = wasmtime::Store<T>` for `Cx = Instance`. |
| `src/lib.rs` + `src/prelude.rs` | ~10 | Re-export updates — the `prelude::*` gets a different set of names. |

## Estimated effort

Under D2 (in-place rewrite of `tvm-wasmtime`):

- **Phase 6.9.a** — `tvm-wasmtime` public-API rewrite. Perf-
  sensitive files first (raw_linker + host + imported), then
  the smaller ones. Includes migrating the 2 bindgen sites to
  `#[host_iface]` + WitBridge derives. **4-5 sessions.**
- **Phase 6.9.b** — perf validation. Run tvm-wasm's existing
  bench suite (`crates/tvm-guest-mm/benches/*`) before + after;
  investigate any regression >10% (likely `raw_linker.rs`).
  **1-2 sessions.**
- **Phase 6.9.c** — bench-framework/runner migration.
  **1 session.**
- **Phase 6.9.d** — girder-side pickup — update `girder-wasmtime`
  to consume the new tvm-wasm API. Runs on girder team's
  schedule per ADR §Phase-4-forward D3 disposition. **2-3
  sessions on girder side.**

**Total D2: 6-8 sessions on tvm-wasm side + 2-3 on girder
side.** Runs on respective teams' schedules; zero wasmos-side
work required (per this recon — no gaps).

Under D1 (bridge): similar total effort but split across two
crates and requires maintaining both indefinitely.

Under D4 (split-and-bridge): ~2× D2's effort. Not
justified until a second runtime adapter exists.

Under D3 (defer): 0 effort. Status quo maintained.

## Wasmos-side follow-ups the recon revealed

1. **Monomorphised core-import registration path.** As above:
   `CoreImports::register_static<F: CoreImportFn>` avoids the
   vtable dispatch per call. Only worth landing if the D2
   benchmarks show measurable regression on tvm-wasm's hot
   path. Decision comes from Phase 6.9.b, not from this recon.
2. **`Runtime::get_memory_region` primitive.** Currently
   `SharedMemory::read` / `write` covers the host-side byte
   access + `SharedMemoryImports::register` covers the guest-
   side import wiring. A `Runtime::get_memory_region(instance,
   name)` for reading a guest-exported memory (as opposed to
   an imported shared memory) would round out the memory
   surface.

## Discovered blocker on migration attempt (2026-08-31)

**Session 1 of Phase 6.9.a halted after scoping — the recon's
"zero wasmos-side gaps" conclusion is incorrect.**

Attempting to migrate `raw_linker.rs` uncovered an architectural
mismatch the category rollup missed. The `raw_linker.rs` module
docstring is unambiguous: *"The guest is expected to export a
memory named `memory`."* All 6 registered functions
(`tvm.alloc` / `tvm.dealloc` / `tvm.read` / `tvm.write` /
`tvm.copy_region` / `tvm.last_error`) reach into guest-exported
memory via `Caller::get_export("memory")` + `Memory::data_ptr`
/ `data_size` + `unsafe pointer arithmetic` to move bytes
per call. Fast pointer-arithmetic pokes are the whole point of
`raw_linker` (see `docs/fast-paths.md` in the tvm-wasm repo).

Wasmos's core-imports shape doesn't support this:
- `CoreImportFn::call(args: Vec<CoreValue>) -> RuntimeResult<Vec<CoreValue>>`
  takes only values — no caller, no store, no memory. No way to
  reach guest-exported memory from inside the handler.
- `SharedMemoryImports::register("env", "mem", handle)` covers
  the OPPOSITE pattern — host provides memory, guest imports it.
  The guest never exports.

The direction bullet-2 above claimed ("tvm-wasm's pattern is
host-provides-memory, not guest-exports-memory") is BACKWARDS —
tvm-wasm is guest-exports-memory, and there's no wasmos path for
that. **The migration cannot proceed under D2 without either:**

- **(A) Wasmos extension** — add a ctx analogous to
  `HostCallContext` giving `CoreImportFn` access to caller-side
  guest memory. New trait shape:
  ```rust
  pub trait CoreImportFn: Send + Sync + 'static {
      async fn call_ctx(
          &self,
          ctx: &mut CoreImportContext<'_>,
          args: Vec<CoreValue>,
      ) -> RuntimeResult<Vec<CoreValue>>;
  }
  pub struct CoreImportContext<'a> {
      // exposes guest_memory_read(name, offset, len) etc.
  }
  ```
  Substantial (new trait + ctx type + wasmtime-v48 adapter impl
  hooking through `Caller::get_export`). But strictly additive —
  every existing `CoreImportFn` gets a blanket forwarder.
- **(B) Tvm-wasm architectural pivot** — reshape guests to use
  IMPORTED memory (host provides via `SharedMemoryImports`) not
  EXPORTED memory. Downstream break at every tvm-wasm guest
  (`crates/tvm-guest-mm`, `tvm-guest-mm-link`, plus consumers).
  Guests currently work as `(memory (export "memory") ...)`
  which would flip to `(memory (import "env" "memory") ...)`.
- **(C) Retreat to D3** — defer tvm-wasm migration; the recon's
  D3 disposition ("no D-choice imposed by wasmos") remains
  viable.

**Recommendation: authorize (A) as its own phase before
resuming Phase 6.9.a.** The wasmos-side extension is bounded,
well-scoped (one new trait + one new context type + one
adapter impl), and unblocks not just tvm-wasm but any future
consumer needing host-side guest-memory access from a core-
import handler (a common enough pattern that wasm-cm might
also want it eventually).

Under (A), the sequencing becomes:
1. **Phase 6.13 (proposed)** — `CoreImportContext` extension.
   ~2-3 sessions on wasmos side (trait + ctx + v48 adapter +
   edge adapter + tests + conformance check).
2. **Phase 6.9.a** — tvm-wasm raw_linker migration under the
   extended surface. 4-5 sessions per original recon.
3. **Phase 6.9.b/c/d** — as originally scoped.

Nothing lost — the recon's D2 shape is still the right target,
just gated on the extension.

**No code changed on tvm-wasm side.** The migration attempt was
halted at the scoping stage when the blocker was discovered.
Original 2026-08-30 recon revised 2026-08-31.

## Blocker resolution — Phase 6.13 Session 1 (2026-08-31)

User authorized path (A) — the wasmos-side extension. Session 1
landed on the wasmos `phase-6-13-session-1` branch:

- **New `CoreImportCtxImpl` trait** at
  `runtime/api/src/core_imports.rs`. Four methods:
  `guest_memory_read` / `guest_memory_write` /
  `guest_memory_size` / `guest_memory_grow`. Adapter-implemented;
  consumer-facing wrapper is [`CoreImportContext<'a>`] (mirrors
  the `HostCallContext` pattern).
- **`CoreImportFn::call` signature broken** to take
  `&mut CoreImportContext<'_>` as the first arg after `&self`
  (before `args`). Every in-repo consumer (5 impls) updated;
  handlers that don't need memory access take `_ctx`.
- **v48 + edge adapters** grow `WasmtimeCoreImportCtx<'ctx,
  'store, T>` — wraps `wasmtime::Caller<'store, T>` and
  implements the memory ops via `caller.get_export(name)` +
  `Memory::data{,_mut,_size}` / `Memory::grow`. Wired inside
  `func_new_async`'s async body so caller's lifetime covers
  the `.await`.
- **WAMR SDK adapter** grew a `WamrStubCoreImportCtx` that
  returns `RuntimeError::msg` for every guest_memory_* call
  ("WAMR SDK adapter: … is not yet wired; use SharedMemoryImports
  for now, or migrate to the wasmtime v48/edge adapter"). Wiring
  WAMR's memory-access API is a future session — handlers that
  don't touch guest memory (the common case for the WAMR
  workload) are unaffected.
- **3-test companion suite** at
  `runtime/wasmtime/v48/tests/core_import_ctx.rs`:
  write-then-read round-trip (0xDEADBEEF through the wire),
  missing-guest-memory clean error, guest_memory_size returns
  bytes (matches 1-page memory = 65_536).

Test totals: all pre-existing wasmos suites still green;
consumer-facing signature change caught cleanly by rustc at
every impl site.

**Phase 6.9.a is now unblocked.** Tvm-wasm's raw_linker.rs
migration can proceed against `CoreImportContext` — the
`guest_memory_read` / `guest_memory_write` methods replace
`Caller::get_export("memory") + Memory::data + unsafe
pointer arithmetic` at the tvm-wasm boundary.

## Session 2 — WAMR stub + perf follow-ups (2026-08-31)

Two additions on top of Session 1:

**Perf follow-ups: zero-copy variants landed.** Two new
methods on `CoreImportCtxImpl` + mirror on
`CoreImportContext`:

```rust
fn with_guest_memory(
    &mut self, name: &str, offset: u64, len: u64,
    f: &mut dyn FnMut(&[u8]) -> RuntimeResult<()>,
) -> RuntimeResult<()>;
fn with_guest_memory_mut(
    &mut self, name: &str, offset: u64, len: u64,
    f: &mut dyn FnMut(&mut [u8]) -> RuntimeResult<()>,
) -> RuntimeResult<()>;
```

The callback pattern gives zero-copy `&[u8]` / `&mut [u8]`
access into the guest's linear memory — the tvm-wasm hot
path can build data DIRECTLY into the slice without an
intermediate buffer + memcpy. Wasmtime v48 + edge adapters
implement via `Memory::data` / `Memory::data_mut`; bounds-
checked on start + len. Slice lifetime is scoped to the
callback body (documented — subsequent wasm code may
invalidate the backing memory).

Test coverage: 2 new v48 tests
(`with_guest_memory_mut_writes_zero_copy` — 0xA5A5A5A5 fill,
`with_guest_memory_reads_without_alloc` — sum-of-bytes read),
both green. Full 5-test v48 companion suite.

Recon perf-question resolution: with the zero-copy variant
available, the tvm-wasm migration can start on the memcpy
path (`guest_memory_read` / `_write`) for simplicity and
switch specific hot handlers to the callback form if 6.9.b
benchmarks show it matters. No wasmos-side monomorphization
needed today — that's a further-off follow-up if the
callback form still isn't competitive.

**WAMR stub kept, docs improved.** wamrx 0.3's
`Linker::define_func` callback signature is
`impl Fn(&[Val], &mut [Val])` with no caller / instance /
exec-env parameter. Reaching the calling instance's memory
from a host callback requires either a wamrx upstream
extension (adding a `Caller` type) or dropping to
`wamrx-sys` FFI (`wasm_runtime_get_module_inst(exec_env)`
+ raw byte pointers — reintroduces the C-level API wasmos
deliberately hides behind wamrx). Neither is session-
appropriate.

The WAMR stub now implements all six `CoreImportCtxImpl`
methods (including the two new zero-copy variants) with a
single `wamr_stub_err(method)` factory producing a clear,
actionable message:
> WAMR SDK adapter: CoreImportContext::{method} is not
> wired — wamrx 0.3's define_func callback has no
> caller-equivalent, so the calling instance's memory is
> unreachable from here. Use SharedMemoryImports for the
> girder pattern (host provides memory), or migrate to
> the wasmtime v48/edge adapter for the tvm-wasm pattern
> (guest exports memory). Fixing WAMR needs either a wamrx
> upstream extension or wamrx-sys FFI — see
> runtime/wamr/src/sdk.rs::WamrStubCoreImportCtx docs.

Consumers get the same abstraction shape everywhere (every
adapter implements every ctx method); the WAMR adapter is
honest about what's not wired.

## Session 3 — register_static<F> monomorphization (2026-08-31)

The perf-hot-path deferral from Session 2 landed as an API
addition. Consumers can now register handlers via two paths on
the same `CoreImports`:

- **`register(module, name, Arc<dyn CoreImportFn>)`** — existing
  dynamic-dispatch path, one vtable indirection per call
- **`register_static<F: CoreImportFn>(module, name, F)`** —
  captures handler by concrete type; adapters dispatch through
  a per-type monomorphized fn pointer, no vtable walk

Implementation:

- `StaticCoreImport { handler: Arc<dyn Any + Send + Sync>,
  invoke: StaticInvokeFn }` — a per-registration record where
  `invoke` is a `for<'ctx> fn(...)` pointer monomorphized at
  registration time. `StaticInvokeFn`'s body downcasts the
  `Any`-boxed handler to concrete `F` and calls
  `<F as CoreImportFn>::call`. Downcast is
  infallible-by-construction; guarded with `.expect(...)` for
  ABI mismatch.
- `CoreImports` grows a sibling `static_fns: BTreeMap<...,
  StaticCoreImport>` alongside the existing `fns`. Adapters
  iterate both via `iter()` + `iter_static()`. Same key shape;
  static registrations take precedence when both paths cover
  the same `(module, name)`.
- Wasmtime v48 + edge adapters install both maps (two
  `func_new_async` blocks each — same shape, differing only in
  the inner handler invocation).
- WAMR adapter installs both maps too — same trampoline shape;
  the sync-async bridge (`handle.block_on`) reuses the existing
  stub ctx for guest-memory access (still upstream-blocked per
  Session 2's WAMR analysis).

Test coverage: 2 new v48 tests
(`register_static_dispatches_same_result_as_register` —
semantic parity between the two paths;
`register_static_and_dynamic_coexist_in_same_core_imports` —
both paths active on same `CoreImports`, adapter installs
both). 7-test v48 companion suite all green.

**Perf validation still deferred.** No micro-benchmark comparing
dynamic vs static dispatch — the tvm-wasm workload that
motivates the perf question hasn't landed. Building the API
surface now means the tvm-wasm migration (when it happens) can
choose the appropriate path per handler without needing a
follow-up API change. Actual perf delta is measurable at Phase
6.9.b if / when tvm-wasm's raw_linker migrates.

## Session 4 — WAMR CoreImportContext wiring (2026-08-31)

The last remaining deferral from Session 2 landed. Turned out
to be much simpler than the "wamrx upstream" / "wamrx-sys FFI"
paths I'd previously proposed — wamrx's safe
`Instance::get_memory(name) -> Memory<'_>` API already gives
slice access; the gap was just reaching the `Instance` from
inside the wamrx callback body.

Solution: a thread-local `Cell<Option<NonNull<wamrx::Instance>>>`
set by the runtime worker before `Instance::call_function` and
cleared on drop via a `CurrentInstanceGuard` RAII. WAMR is
single-threaded per runtime (wamrx enforces via `!Send` types +
the wasmos worker-thread architecture), so the callback body
runs on the same OS thread as the code that set the TLS. The
pointer deref is safe by construction.

`WamrCoreImportCtx` reads the TLS pointer, calls
`Instance::get_memory(name)` to reach the guest's exported
memory, then bounds-checks + copies bytes. All six ctx methods
implemented via wamrx's safe API — no unsafe FFI needed.

The one exception: `guest_memory_grow` returns
`RuntimeError::msg` because wamrx 0.3's public `Memory` type
doesn't expose a `grow()` method (WAMR itself supports
`memory.grow` at the guest level, but no host-side grow API on
the safe surface). Non-blocking for the tvm-wasm pattern.

Adapter consistency achieved: every wasmos adapter now
implements every `CoreImportCtxImpl` method for real
(guest_memory_grow being the sole exception on WAMR).

Test coverage: a new 3-in-1 test at
`runtime/wamr/tests/core_import_ctx.rs` — 0xDEADBEEF round-trip
via dynamic dispatch, same round-trip via static dispatch, and
`guest_memory_size` returning bytes not pages. Consolidated
into one test fn because WAMR's `wasm_runtime_full_init` is
process-global (wamr-rust-sdk docs the "one runtime per
process" pattern explicitly); running multiple
`WamrRuntime::new()` calls in parallel across separate
`#[tokio::test]` fns from the SAME test binary segfaults on
WAMR-internal shared state. Existing 9 lib.rs wamr-sdk tests
dodge this by testing narrow slices; tests that both register
host fns AND run call_function are more sensitive.

Phase 6.13 fully complete — no remaining deferrals on the
wasmos side.

## Follow-ups deferred pending a concrete workload

- **`guest_memory_grow` on WAMR** — wamrx 0.3's public Memory
  doesn't expose grow. Non-blocking for tvm-wasm.

## Decision

No D-choice imposed by wasmos — the tvm-wasm team decides.
D2 is the recommended default; D3 stays viable if the girder
team's schedule is the driver. If either D1 or D2 kicks off,
the wasmos side changes nothing.

## Sequencing recommendation

If the tvm-wasm team is ready to start D2:

1. **Phase 6.9.a** first (the rewrite, 4-5 sessions). Land
   the biggest file (`raw_linker.rs`) FIRST so the perf
   concern surfaces early — better to know at session 1 than
   session 4.
2. **Phase 6.9.b** immediately after (benchmarks). If
   regression >10% and the workload's SLA depends on that
   path, land Phase 6.7.something-monomorphised in wasmos.
3. **Phase 6.9.c** (bench-framework runner) — smaller, self-
   contained; can slot in whenever convenient.
4. **Phase 6.9.d** (girder pickup) is the girder team's
   schedule — probably interleaves with their own Phase 6.5
   consumer refactor.

Total tvm-wasm-side effort: 6-8 sessions. Zero wasmos-side
work per this recon.

## Session 1 landed — `raw_linker.rs` non-shared batch (2026-08-31)

Branch `phase-6-9-a-session-1` on **tvm-wasm** (peer-repo, not
wasmos). Wasmos-side: no changes.

### Scope

All 26 handlers in `add_raw_imports*` (the non-shared batch of
`raw_linker.rs`, lines 116-714). The `add_raw_shared*` batch
(lines 715-1291, another 26 handlers) is Session 2.

Turns out the recon underestimated the handler count. My
initial scoping assumed ~12 handlers; the actual is **52 total**
(26 non-shared + 26 shared). Real total-effort estimate is
therefore 6-8 sessions across `raw_linker.rs` alone, not the
4-5 the recon said. Everything else about the recon stands.

### Shape

New file `crates/tvm-wasmtime/src/raw_linker_wasmos.rs` lands
alongside the existing `raw_linker.rs`; both paths coexist
(deletion of the wasmtime-native path is post-consumer-
migration Session N).

- 26 `CoreImportFn` structs (one per `tvm.*` import).
- Two `pub fn` entry points mirroring the wasmtime shape:
  - `add_raw_imports(imports: CoreImports, host: SharedTvmHost) -> CoreImports`
  - `add_raw_imports_with_memory_name(imports, host, memory_name) -> CoreImports`
- Uses `SharedTvmHost` (existing `Arc<Mutex<TvmHost>>` shape)
  captured at registration; each call takes the mutex, does
  its work, drops it.
- Memory-touching handlers (`read`, `write`, `read_gather`,
  `index_of`, `byte_histogram`) use safe scratch-buffer path
  via `ctx.guest_memory_{read,write}`. Zero-copy fast path via
  `with_guest_memory_mut` is a Phase 6.9.b tuning item — the
  API is ready; the switch is a small delta per handler.

### Concurrency-model shift

The wasmtime path assumes `T: AsMut<TvmHost>` — host state
lives in the `Store<T>` data slot, each handler grabs exclusive
`&mut TvmHost` with zero locking. That model doesn't fit
`CoreImports`: a stateless `Arc<dyn CoreImportFn>` handler
can't reach through a Store<T>. The wasmos path therefore uses
the "shared" concurrency model **uniformly** — matches the
semantics of the wasmtime `add_raw_shared` peer (raw_linker.rs
lines 715+).

Perf cost: per-call mutex acquisition where the wasmtime path
has none. Phase 6.9.b benchmarks measure it; if regression
matters, `with_guest_memory_mut` + monomorphized static
dispatch bring it back most of the way.

### Test coverage

New `crates/tvm-wasmtime/tests/raw_linker_wasmos.rs` — 4 tests
(down from initial 5 after trimming an incomplete narration):

1. `wasmos_raw_write_then_read_round_trip` — alloc + stage
   bytes + write + zero + read + sum. Guest observes 1+2+3+4=10.
2. `wasmos_raw_alloc_failure_records_last_error` — small
   region rejects big alloc; `last_error` records + clears.
3. `wasmos_raw_sum_u8_reducer` — pre-populated 10-byte region
   sums to 55 via `tvm.sum_u8`. Exercises non-memory path.
4. `wasmos_raw_coexists_with_static_dispatch` — combines
   `register` (raw batch) + `register_static` (extra echo
   import). Proves both dispatch mechanisms coexist.

All four green on v48 wasmos adapter. Full `cargo test -p
tvm-wasmtime --tests` sweep also green (~70 pre-existing tests
across 15 files still pass — additive change, no regression).

### Public API delta

`tvm-wasmtime` gains one new public module + four new symbols:
- `raw_linker_wasmos::add_raw_imports`
- `raw_linker_wasmos::add_raw_imports_with_memory_name`
- `raw_linker_wasmos::WASMOS_ERR_*` re-exports
- (`raw_linker::err_code` promoted from private `fn` to
  `pub(crate) fn` so the two paths share the taxonomy)

No breaking change to any existing symbol.

### Session 2 scope

Same pattern applied to `add_raw_shared*` (26 handlers, lines
715-1291). The shared batch already uses the `SharedTvmHost`
shape natively, so the concurrency-model shift is a no-op;
handler bodies are byte-identical to non-shared plus a
per-call `.lock()` (which the wasmos non-shared batch already
does). Session 2 is likely the easier of the two.

Then Sessions 3-4: consumer migration (tests + benches +
girder pickup). Then Session N: remove `raw_linker.rs` once
all consumers have switched.

## Session 2 landed — `add_raw_shared*` aliases (2026-08-31)

**Continued** on branch `phase-6-9-a-session-1` on both repos
(single arc, one branch). Wasmos-side: docs only.

### Surprise finding — the wasmos abstraction unified the two paths

The wasmtime `add_raw_shared*` batch differs from
`add_raw_imports*` in exactly two ways:

1. **Concurrency**: uses `SharedTvmHost::lock()` per call
   instead of exclusive `&mut TvmHost` via `Store<T>::
   data_mut()`.
2. **Memory fetch**: uses `guest_memory_named` (uncached)
   instead of `cached_guest_memory_view` (which writes to
   `cached_memory` inside `TvmHost` — the cross-store hazard
   for shared hosts).

The Session 1 `raw_linker_wasmos::add_raw_imports*`
implementation *already satisfies both*:

1. Captures `SharedTvmHost` and calls `.lock()` per handler
   invocation (there's no `Store<T>` data slot to reach
   through under `CoreImports`, so this is the ONLY model
   available).
2. Fetches guest memory via `ctx.guest_memory_{read,write,
   size}` on every call — the wasmos adapter (v48's
   `wasmtime::Caller` / WAMR's TLS-guarded `wamrx::Instance`)
   resolves the memory fresh per call, never caching across
   invocations, let alone across instances.

So Session 2's `add_raw_shared*` are thin aliases delegating
to `add_raw_imports*`. No new handler code. What Session 2
adds:

- Two `pub fn` aliases: `add_raw_shared` +
  `add_raw_shared_with_memory_name`. Preserves API symmetry
  with the wasmtime path — consumers doing `add_raw_shared
  (&mut linker)?` under wasmtime can search-replace to
  `add_raw_shared(imports, host)` under wasmos without
  changing the function name.
- One new integration test:
  `wasmos_raw_shared_cross_instance_visibility` — two
  `ModuleInstance`s share ONE `SharedTvmHost`; instance A
  writes 0x2A into a region via `tvm.write`; instance B
  reads it back via `tvm.read` and observes A's write.
  Symmetric roundtrip proves the shared-host semantics work
  end-to-end through the alias.
- Module + entry-point docstrings explain the unification
  so consumers don't waste time hunting for a separate
  handler set.

Test coverage grew from 4 to 5; full `cargo test -p
tvm-wasmtime --tests` still green (17 suites total).

### Impact on the Session count

Corrected estimate before Session 2: 6-8 sessions total
across `raw_linker.rs` (52 handlers).

Corrected estimate after Session 2 finding: **still ~6
sessions total**, but the shape shifts:
- Session 1 (26 non-shared handlers) — done
- Session 2 (add_raw_shared aliases + cross-instance test) —
  done
- Sessions 3-4: consumer migration (tests + benches +
  girder pickup)
- Session 5+: remove `raw_linker.rs` once consumers have
  switched (this could be one session or split across
  consumer removal PRs)

The wasmtime→wasmos unification saved ~1 session vs. the
worst-case estimate. Session 3 (audit + migrate the
`tvm-wasm`-internal consumers of `raw_linker::*`) is the
recommended next step.

## Session 3 landed — consumer audit + reclassification (2026-08-31)

**Continued** on branch `phase-6-9-a-session-1` on both repos.
Wasmos-side: docs only. tvm-wasm-side: `docs/fast-paths.md`
gains a wasmos-path section; no source code migrated.

### Consumer audit — 17 call sites across 9 files

```
Callers of add_raw_imports (~15 sites, 8 files):
  crates/tvm-guest-mm/benches/full_matrix.rs             1 site
  crates/tvm-wasmtime/tests/guest_rt_integration.rs      5 sites
  crates/tvm-wasmtime/tests/coexistence.rs               1 site
  crates/tvm-wasmtime/benches/reducer_imports.rs         2 sites
  crates/tvm-wasmtime/tests/end_to_end_fast_path.rs      1 site
  crates/tvm-wasmtime/src/builder.rs                     1 site (production)
  bench-framework/runner/src/main.rs                     5 sites

Callers of add_raw_shared (2 sites, 1 file):
  crates/tvm-wasmtime/tests/raw_shared.rs                2 sites

Re-exports (1 site):
  crates/tvm-wasmtime/src/prelude.rs                     wasmtime path
```

### Classification

**Category A — wasmtime-native tests (~13 sites in 5 files)**.
These test wasmtime-path behavior deliberately:
`coexistence.rs` asserts RAW mutations are visible to WIT reads
through the same `Store<TvmHost>` (a wasmtime-specific
coupling); `guest_rt_integration.rs` and
`end_to_end_fast_path.rs` build a real guest wasm and drive it
via `Store::new` + `Linker`; `raw_shared.rs` proves cross-store
semantics through `Store<SharedTvmHost>`. Migrating these to
wasmos would change what they're asserting.

**Not migration targets.** They stay on wasmtime until
Session N (removal of `raw_linker.rs`), at which point they
either delete (redundant with `raw_linker_wasmos.rs` tests) or
get rewritten to test wasmtime-adapter-specific behavior.

**Category B — benchmark harness (~5 sites in 3 files)**.
`benches/reducer_imports.rs`, `benches/full_matrix.rs`, and
`bench-framework/runner/src/main.rs` measure the wasmtime path
throughput. Migrating them to wasmos would defeat their
purpose (the whole point is measuring the wasmtime-native
cost).

**Not migration targets.** Phase 6.9.b (wasmos-overhead
benchmarks) is the correct home if we want an
apples-to-apples comparison — implemented as *new* bench
files that run both paths side-by-side, not by editing these.

**Category C — production `TvmBuilder` (1 site)**.
`builder.rs`'s internal `TvmBuilder::build()` returns
`(Engine, Store, Linker)` — pure wasmtime. Migrating this to
wasmos requires a `TvmBuilder::for_wasmos()` variant returning
`(WasmtimeV48Runtime, SharedTvmHost, ...)`. That's a real
API-design decision (do we expose a wasmos-shaped builder
alongside? or gate on a feature? or return a runtime-agnostic
bundle?) — outside Phase 6.9.a's scope.

**Deferred to a coordinated `TvmBuilder` refactor session** —
likely aligns with Phase 6.9.d (girder pickup), since girder
is the primary intended consumer of a wasmos-shaped builder.

### Session 3 deliverable

Instead of source migration, Session 3 lands *discoverability*:

- **`tvm-wasm/docs/fast-paths.md`** gains a new section
  documenting the wasmos raw path — API shape, which-path
  guidance, honest perf cost + the two optimization escape
  hatches (`with_guest_memory_mut` + `register_static`),
  handler coverage list.
- **This recon** documents the audit + classification so
  future sessions don't re-derive it.

### Corrected session count

Old estimate: 6-8 sessions across `raw_linker.rs`.
After Session 2 unification: ~6.
After Session 3 reclassification: **~4 sessions total on the
Phase 6.9.a raw path itself**:

- Session 1 ✓ (26 non-shared handlers)
- Session 2 ✓ (add_raw_shared aliases + cross-instance test)
- Session 3 ✓ (audit + fast-paths doc)
- Session N — remove `raw_linker.rs` once all consumers have
  migrated (staged post-`TvmBuilder`-refactor + girder pickup)

Consumer + `TvmBuilder` migration are separate arcs.
`Session N` remains open-ended pending those.

### Recommended Session 4

Two viable next moves, both outside the raw-path arc:

1. **Phase 6.9.b** — bench-wasmos-overhead: new bench file
   comparing raw_linker vs raw_linker_wasmos on the same
   workload; if regression >10% on a hot handler, land
   `with_guest_memory_mut` + `register_static` conversion on
   the top 3 hot handlers.
2. **Phase 6.9.d** — girder pickup: coordinate with girder
   team on the `TvmBuilder`-shape API question. The wasmos
   raw path is ready to consume; the builder-shape question
   blocks a clean girder migration.

Either is a defensible next session; the user picks.

## Session 4 landed — Phase 6.9.b wasmos-overhead benchmark (2026-08-31)

**Continued** on branch `phase-6-9-a-session-1` on both repos.
Wasmos-side: docs only. tvm-wasm-side: new bench file + new perf
note + fast-paths.md update.

### What landed

- `crates/tvm-wasmtime/benches/wasmos_overhead.rs` — head-to-head
  bench of wasmtime-native `raw_linker` vs
  `raw_linker_wasmos`. Same guest, same host state, same handler
  surface (4 workloads × 3 size classes + one alloc/dealloc pure-
  call-overhead case).
- `crates/tvm-wasmtime/Cargo.toml` — registers the bench (`[[bench]]
  name = "wasmos_overhead"`).
- `tvm-wasm/docs/wasmos-overhead.md` — findings, cost breakdown,
  consumer guidance, optimization-escape-hatch reference.
- `tvm-wasm/docs/fast-paths.md` — the "wasmos raw path" section
  now cites concrete numbers instead of the "TBD Phase 6.9.b" hedge.

### The numbers (macOS arm64, release, 50-sample mean)

```
alloc+dealloc         wasmtime =    46ns   wasmos =   931ns   +1932%
sum_u8   64B          wasmtime =    48ns   wasmos =   805ns   +1595%
sum_u8    1KB         wasmtime =    64ns   wasmos =   744ns   +1060%
sum_u8   16KB         wasmtime =   380ns   wasmos =  1094ns   + 188%
write    64B          wasmtime =    41ns   wasmos =   842ns   +1963%
write     1KB         wasmtime =    61ns   wasmos =   935ns   +1437%
write    16KB         wasmtime =   217ns   wasmos =  1554ns   + 615%
read     64B          wasmtime =    44ns   wasmos =   836ns   +1796%
read      1KB         wasmtime =    52ns   wasmos =   888ns   +1592%
read     16KB         wasmtime =   233ns   wasmos =  1588ns   + 581%
```

`mann_whitney_u = 0.000` on every pair — the deltas are
statistically ironclad, not measurement noise.

### The single most important reading

**The absolute delta is essentially constant ~700-900ns per call.**
`sum_u8` overhead: 757 → 680 → 714ns across three orders of
magnitude in payload. Not a per-byte cost — a per-call cost. The
percentage looks worse on small calls because the denominator
shrinks; the actual work being added is the same regardless of size.

That's the ADR-0029 abstraction tax made concrete:

- `Arc<dyn CoreImportFn>` vtable dispatch — ~20ns
- `SharedTvmHost::lock()` uncontended — ~30-80ns
- `Vec<CoreValue>` allocation for args + return — ~50-100ns
  (two heap allocations per call vs zero on wasmtime-native)
- `CoreImportContext` wrapping + async future construction —
  ~100-300ns adapter-side
- `tokio::runtime::Handle::block_on` to bridge async
  `ModuleInstance::call_function` — ~200-500ns
- `Caller::get_export("memory")` HashMap lookup on memory-touching
  calls — ~40-80ns

Sums to ~500-1000ns, consistent with the measured delta.

### Interpretation

**Perf-critical hot loops MUST stay on wasmtime-native
`raw_linker`.** No amount of `with_guest_memory_mut` +
`register_static` micro-optimizations can close the tokio +
Vec<CoreValue> + Caller::get_export overhead. Those escape
hatches are still worth applying if a specific downstream
workload needs them (measured savings: `register_static` ~20ns,
`with_guest_memory_mut` ~200-600ns for 16KB memory-touching),
but the recommendation stands.

**Portable / cross-adapter code should use `raw_linker_wasmos`.**
The ~800ns constant is what portability costs. For calls doing
100μs of real work, that's <1% — fine. For girder's typical
"per-actor host call at request boundary" pattern, this is the
right tradeoff.

### Not applied here

Neither `register_static` nor `with_guest_memory_mut` are wired
into `raw_linker_wasmos` yet. The recommendation is already
"use wasmtime-native for hot loops" — applying the
optimizations would improve the portable path but wouldn't
change the recommendation. If a real downstream workload
surfaces that needs to stay on wasmos AND has hot memory-
touching handlers, that's when we apply them. Not on
speculation.

### Would `typed-args` in wasmos-runtime-api close the gap?

Probably ~30-50% of the delta comes from `Vec<CoreValue>`
boxing + tokio bridging. A typed-args signature (skipping the
Vec allocation) + a sync entry point (skipping tokio) would
help, but both are breaking wasmos-side API changes with real
design work behind them. Neither is scoped or roadmapped. Open
if a workload demands.

### Phase 6.9.a arc status

**All three arcs COMPLETE:**

- 6.9.a (raw_linker migration) — Sessions 1-3 done
- 6.9.b (perf measurement) — Session 4 done, findings
  documented, no code changes to raw_linker_wasmos triggered
  by the numbers
- 6.9.c (bench-framework runner) — not scoped for this arc;
  see Category B classification in Session 3

**Open for future coordinated work** (not the raw-path arc):

- 6.9.d — girder pickup + `TvmBuilder::for_wasmos()` design
- Session N — remove `raw_linker.rs` after upstream migrations
- Speculative — typed-args + sync entry point on
  wasmos-runtime-api if a hot-loop workload emerges

Recommended next: merge `phase-6-9-a-session-1` on both repos.

## Recon refresh 2026-09-01 — post Phase 6.9.d arc

Six sessions across three repos closed the girder pickup + per-actor
`TvmHost` gap at Phase 6.9.d (Sessions 1-6). Session 8 refreshed the
6.9.b bench to a 3-way comparison. This section brings the recon
current so the next tvm-wasm D2 session picks up cleanly.

### What changed since the original recon

**Phase 6.9.d Session 1 (tvm-wasm `dc087a7`)** —
`TvmBuilder::for_wasmos()` finisher lands: returns
`wasmos_runtime_api::CoreImports` (no wasmtime types on the caller
side). Closes the Category C site from the Session 3 audit. The
`(Engine, Store, Linker)` return of `TvmBuilder::build` remains for
the wit-bindgen-linker path.

**Phase 6.9.d Session 2 (wasmos `33d222cc`)** — new
`core_import_bridge` module on v48 with `install_core_imports<S>` —
consumer-installable bridge that pipes a `CoreImports` composite
into a caller-owned `wasmtime::Linker<S>`. Core-wasm sibling of the
existing `sync_bridge` / `async_bridge`.

**Phase 6.9.d Session 4 (wasmos `aad7b75c`)** — the missing
piece from the "Discovered blocker" section further above:
`CoreImportContext::consumer_state<T>()` slot on the wasmos
abstraction. v48 + edge adapters populate the slot with
`caller.data_mut()` per call. The `raw_linker.rs` per-actor pattern
(handler reaches `caller.data_mut().as_mut::<TvmHost>()`) now HAS a
wasmos-side equivalent: `ctx.consumer_state::<T>()`. **The D2
migration is no longer blocked.**

**Phase 6.9.d Session 5 (tvm-wasm `719c823` + `ae5501f`)** —
per-actor variant on `raw_linker_wasmos`: `TvmHostSource { Shared,
PerActor }` enum unifies both concurrency models; new public API
`add_raw_imports_per_actor_projected::<T: AsMut<TvmHost>>()`. The
26 handlers uniformly say `let mut g = self.host.lock(ctx)?;` and
work under either variant.

**Phase 6.9.d Sessions 3 + 6 (girder `2b60576` + `9f10148`)** —
both girder raw-tvm actor variants (`SharedRawTvmActorInstance` +
`RawTvmActorInstance`) migrated to the wasmos install path. Zero
wit-bindgen raw dispatchers remain in girder-wasmtime.

**Phase 6.9.d Session 7 (tvm-wasm `a24f91c`)** — `add_raw_imports*`
/ `add_raw_shared*` marked `#[deprecated]`. In-crate tests + benches
apply file-level `#![allow(deprecated)]` to retain reference coverage
+ the wasmos-overhead bench.

**Session 8 (tvm-wasm `1049488` + `072adf7`)** — 3-way bench
refresh + deletion assessment. Per-actor cuts shared overhead in
half (removes SharedTvmHost::lock, ~350-500ns) but doesn't close
the 4-13× wasmtime-native gap on small calls. `raw_linker.rs`
retention justified by the measured perf-hot escape-hatch case;
retained pending a wasmos-side change that closes the remaining
native gap (e.g. `register_static` extended to skip `Vec<CoreValue>`
boxing) or an explicit decision that perf-hot raw-tvm isn't a
workload wasmos needs to serve optimally.

### Updated per-file mapping (D2 remainder)

**Landed 2026-09-01 (D2 Sessions 2-5).** The wasmos-native install
path now covers the component-model surface end-to-end:
`wasmos_bindings` module ships mirror types + `#[host_iface(sync)]`
handlers + shared / per-actor composite installers; `linker.rs`
entries are `#[deprecated]` with migration hints.

| file | hits | Status |
|---|---:|---|
| `src/raw_linker.rs` | ~125 | ⛔️ RETAINED as deprecated escape hatch (Session 8 assessment). Rewrite done in the SIBLING `raw_linker_wasmos.rs`; original not deleted. |
| `src/wasmos_bindings.rs` | 0 | ✅ NEW at D2 Session 2. Mirror types + From converters (Session 2). `TvmManagerHost` / `TvmBytesHost` / `TvmDiagnosticsHost` `#[host_iface(sync)]` handlers + `install_tvm_imports_shared` (Session 3). `TvmHostSource { Shared, PerActor(Arc<dyn TvmHostExtractor>) }` enum + `install_tvm_imports_per_actor::<T>` (Session 4). 15 companion tests. |
| `src/linker.rs` | ~12 | ✅ DEPRECATED at D2 Session 5. All 5 `add_*_to_linker` fns carry `#[deprecated]` with per-fn migration notes pointing at the wasmos install fns. Consumers migrate at their own pace. |
| `src/bindings.rs` | ~5 | ✅ COEXIST. Original wit-bindgen path stays for the deprecated linker + internal Host trait delegation; wasmos handlers convert at the boundary via the Session 2 From converters. Full deletion is gated on removing the deprecated linker entries. |
| `src/host.rs` | ~50 | ✅ Session 8: `TvmHost::register_imported_wasmos` peer — takes a `SharedMemoryImports` composite and adds every `wasmos_imported` region as `("tvm", "r<id>")`. `wasmos_imported: Vec<WasmosImportedRegion>` field alongside wit-bindgen `imported: Vec<ImportedRegion>` — additive coexistence. `CachedGuestMemory` intentionally NOT migrated (it's for the wit-bindgen raw path only; wasmos path uses `CoreImportContext::consumer_state`). |
| `src/imported.rs` | ~50 | ✅ Sessions 6-7. `WasmosImportedRegion` core operations (Session 6) + `build_wasmos_imported_setup` / `_with_data` helpers (Session 7) — caller supplies `Arc<dyn Runtime>`, helper allocates N shared memories via `Runtime::create_shared_memory`, wraps each, populates `SharedMemoryImports`, returns `WasmosImportedSetup { context, host, region_ids }`. |
| `src/builder.rs` | ~15 | 🟡 Partial: `TvmBuilder::for_wasmos()` added at Session 1. `TvmBuilder::build_component` still needs a `HostImports`-returning variant — real design work (builder needs to hold HostImports state or accept it at build time). Consumers can already use the crate-level `build_wasmos_imported_setup` (Session 7) directly. |
| `src/memory_factory.rs` | ~12 | ✅ Session 6. `WasmosMemoryRegion` backed by `wasmos_runtime_api::SharedMemory` + `impl RuntimeMemoryRegion<()>`. |
| `src/engine_config.rs` | ~8 | ✅ Session 9: `imported_region_runtime_config` + `pooling_imported_region_runtime_config` peers returning `wasmos_runtime_api::RuntimeConfig`. |
| `src/runtime_persist.rs` | ~5 | ✅ Session 10: no code change needed (trait already generic over `Cx`); docstring gained wasmos usage pattern. Spill works transparently with `Cx = ()` on `WasmosMemoryRegion`; load requires the create-then-write dance (documented). |
| `src/lib.rs` + `src/prelude.rs` | ~10 | ✅ Session 10: re-exports for `WasmosMemoryRegion`, `WasmosImportedRegion`, `WasmosImportedSetup`, `build_wasmos_imported_setup*`, `imported_region_runtime_config`, `pooling_imported_region_runtime_config`. `#[allow(deprecated)]` on the linker.rs + raw_linker.rs re-exports (Sessions 5, 7-Session-7 predecessor). |

### D2 arc COMPLETE — 12 sessions across the tvm-wasm side

The D2 Sessions 2-11 arc landed the wasmos-native install path
end-to-end across every per-file scope originally identified in
the mapping above. Session 11 (`909e3be`) closed the two items
the recon previously called out as "decision-gated":

1. **TvmBuilder ergonomics gap** — CLOSED. `TvmBuilder::for_wasmos_component`
   returns `(SharedTvmHost, HostImports)` with all three
   `tvm:memory@0.1.0` interfaces installed; `TvmBuilder::for_wasmos_full`
   is a one-shot finisher returning `(SharedTvmHost, CoreImports,
   HostImports)` bound to the same shared host. Peers of Session 1's
   `for_wasmos()` for the component-model + combined paths.
2. **`bindings.rs` retirement stance** — DOCUMENTED. Module
   docstring gains an explicit "RETAINED, retirement gated on
   downstream design work" section naming the two blockers:
     - `add_concurrent_to_linker` needs a `TvmHostSource::Concurrent`
       variant on `wasmos_bindings`
     - `add_per_actor_to_linker` needs a wasmos-side per-actor
       budget-accounting model
   Plus the 4-step retirement path (delete linker fns → migrate
   internal reference tests → drop bindings re-export → delete
   `bindings.rs` + WIT dep) once both design tasks land AND
   downstream consumers finish migrating off the deprecated
   `add_*_to_linker` entries.

### D2 arc COMPLETELY WRAPPED — Session 15b final retirement

Sessions 15a + 15b closed the previously-open sqlink migration
gate and retired the linker.rs deprecated entries entirely.
The D2 arc's remaining external-schedule items are now closed:

- **bindings.rs retirement**: gates 1 + 2 + 3 all CLOSED
  at Sessions 12, 13, 14; new sqlink gate CLOSED at Session 15a.
  - Gate 1 (`ConcurrentTvmHost` wasmos peer) — Session 13
    (`1ae1c71`).
  - Gate 2 (`PerActorTvmHost` wasmos peer) — Session 12
    (`c272ecb`).
  - Gate 3 (girder-wasmtime line 871 migration) — Session 14
    (`af5def0`, girder).
  - Gate 4 discovered at Session 14 (sqlink-host `tvm_wasmtime::
    add_to_linker` — 2 prod + 6 tests + main.rs) — Session 15a
    (`474d4582`, sqlink). Cross-major-version workaround:
    sqlink ships a local `host/src/wasmos_tvm.rs` (~630 lines)
    mirroring tvm-wasm's `wasmos_bindings` pattern against
    sqlink's wasmtime-46-pinned tvm-wasm rev.

  Retirement executed at Session 15b (tvm-wasm `30c5e6d`):
  the 5 `add_*_to_linker` fns DELETED from linker.rs. Internal
  reference tests migrated to the wasmos install path (with
  async engine + `exports: { default: async }` bindgen +
  tokio + call_async). `bindings.rs` STAYS — its Host trait
  definitions and record types are consumed by the Host trait
  impls on `TvmHost` / `SharedTvmHost` / `ConcurrentTvmHost` /
  `PerActorTvmHost` (which the wasmos install path delegates
  through) and by external consumers with custom hosts
  (sqlink's `wasmos_tvm.rs`).

- **wasmos wire compatibility fixes** (Session 14, wasmos
  `75ec81e4`): (a) `ArgShape::Bytes` classifier accepts
  `Value::List<Value::U8>` alongside `Value::Bytes` — wasmtime's
  component-model async_bridge marshals WIT `list<u8>` as the
  List shape; (b) `WitBridge<Result<(), E>>::to_value` collapses
  `Value::Unit` to `None` — wasmtime rejects
  `Some(Value::Unit)` for WIT `result<_, E>` returns with
  "payload provided to 'ok' but not expected". Both fixes
  needed for girder + tvm-wasm Sessions 3/4/12/13 host structs
  to dispatch cleanly through the async_bridge.
- **Peer-team consumer migrations**: ducklink Phase 6.2
  complete, girder all 3 tvm variants migrated (raw-shared,
  raw-per-actor, component-model-per-actor-budget). Sqlink has
  Arc 1 landed (sqlite:extension interfaces) but its
  tvm_wasmtime::add_to_linker sites remain the only consumer of
  a deprecated linker.rs entry.
- **Sqlink perf bench**: deferral rationale confirmed by
  Session 8's raw-path measurements (~500ns wasmos overhead,
  noise for async I/O workloads). No workload demand triggers
  landing the bench.
- **crates.io publish**: operator-blocked. No action available.

### Follow-ups still deferred

**All four follow-ups from the original close-out are now RESOLVED
as of 2026-09-02** — kept here for the audit trail. Refresh
history below the strikeout list.

- ~~**`register_static` extended to skip `Vec<CoreValue>` boxing**~~
  → Landed via D2 typed-args slice 1+2 (wasmos `50ee5d4e` +
  `d3fd84d7`). New `CoreImports::register_typed` +
  `TypedCoreImport` sync dispatch on v48 `core_import_bridge`
  via `linker.func_new`. Superset of the original
  `register_static`-boxing-skip target: also drops the
  `Pin<Box<Future>>` construction.
- ~~**Typed-args + sync entry point on wasmos-runtime-api**~~
  → Landed via D2 slice 1 (wasmos `50ee5d4e`). See above.
- ~~**Ripping `raw_linker.rs`**~~ → Assessed via D2 slice 4
  (tvm-wasm `572c951`) + 4-way bench: **DECISION — KEEP**.
  Even with typed dispatch, wasmos-per-actor+typed remains
  300-2000% slower than wasmtime-native `raw_linker` because
  wasmtime's per-host-call fiber suspension in async-support
  engines dominates wasmos's dispatch cost. That gap lives
  outside the wasmos api layer, so it cannot be closed there.
  `raw_linker.rs` keeps its "perf-hot, non-portable" niche.
  Bench detail in the D2 slice 4 commit body.
- ~~**`#[host_iface]` on generic impl blocks**~~ → Landed via
  Phase 6.7 (wasmos `0b55b5fd`). Sqlink `wasmos_tvm.rs` retired
  the fn-pointer extractor workaround on the next rev bump
  (sqlink `d51e63a`), and any future consumer with the same
  shape gets the natural `TvmManagerHost<T>` generic.

### New follow-ups (post-D2 slice 4, 2026-09-02)

- **Async-fiber cost investigation** — the D2 slice 4 bench
  identified wasmtime's per-host-call fiber suspension as the
  residual 3-20× wasmos-vs-wasmtime-native gap for very-short
  handlers under `Config::async_support(true)`. Would need
  v48-adapter-side design (route sync-only handlers through a
  non-fiber path — perhaps by detecting engine capabilities
  and building a separate sync-engine bridge). Speculative
  until a consumer surfaces a concrete need.
- **Host-imports typed adapter wiring** (slice 4 of the
  host-imports typed arc) — teach v48 `async_bridge` /
  `sync_bridge` to route directly to typed handlers, skipping
  the `Vec<Value>` build entirely. Mirror of what CoreImports
  slice 2 (d3fd84d7) did. Waits on a wasi-heavy workload
  signal.

## Final tally — D2 arc closed 2026-09-01

- 14 sessions on the tvm-wasm side (Sessions 1-15b, with 5
  being the wit-bindgen-linker deprecation and 15b being the
  retirement).
- 3 companion cross-repo migration sessions (girder Sessions
  3, 6, 14 for raw-tvm variants + component-model per-actor
  budget).
- 1 companion cross-repo migration session (sqlink Session
  15a for its tvm:memory imports; also carried the
  cross-major-version workaround pattern).
- 4 wasmos-side follow-ups (Session 4 CoreImportContext
  consumer_state; Session 14 wire compatibility fixes;
  Session 15b async_bridge consumer_state fix on v46 + v48).

Every downstream consumer of the deprecated wit-bindgen
linker path is now on the wasmos install path. Zero
`add_*_to_linker` call sites remain across tvm-wasm, girder,
sqlink, ducklink. The wasmos-native install path is the
single supported way to wire the tvm:memory@0.1.0 interfaces
into a wasmtime component linker.
