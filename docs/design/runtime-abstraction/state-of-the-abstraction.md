# State of the ADR-0029 wasmos runtime abstraction

**As of 2026-09-27** — the WasmOS Execution Model arc landed
its full 7-slice roadmap on top of the previous arcs.

7. **Execution-model arc COMPLETE** (7 slices, 2026-09-27):
   Reframes `wasmos-runtime-api` from a Wasmtime abstraction
   into a WasmOS execution model. Adds invariant I13
   (a component's authority is derivable entirely from its
   ExecutionSpec + transitive service delegation) alongside
   ADR-0029's V1 invariants. See
   `wasmos-execution-model.md` for the model and
   `execution-model-migration.md` for the consumer-side
   how-to. Landed commits:
   - `90ee82d64` — design doc
   - `21edf8269` — Slice 1a-d (ExecutionSpec + AuthorityGraph
     + ServiceGrant + I13 checker)
   - `aa02990ad` — Slice 2 (spec.resolve → ResolutionPlan)
   - `9ea8dee00` — Slice 3 (ResourceHierarchy)
   - `bd5efe46c` — Slices 4-5 (CancellationTree +
     ServiceDescriptor + DescriptorRegistry)
   - `6e351c1d9` — Slice 6 (InstanceCapabilities +
     check_live_instance)
   - Slice 7 = migration guide (this landing) + explicit
     no-deprecation policy for `Runtime::instantiate`.

**As of 2026-09-26 (evening)** — two arcs on top of the
afternoon landing:

5. **Engine-independence arc COMPLETE**
   (`e2a4e121d`..`505c5c1df`, 6 slices). 5 of 6 residual
   API-surface leaks from the WasmOS Runtime API Redesign
   proposal's fork survey closed: friction-ledger template +
   `engine_extension()` escape hatch + `.grant(capability)` verb
   + `HostCallContext::{deadline, cancelled, task_id}` +
   `#[doc(hidden)]` `ResourceTable` with grep gate + workspace
   verification. Second-adapter falsification (§25) split into
   its own arc.

6. **Second-adapter arc COMPLETE + wamr-cm consumer-ready**
   (`866fac4d5`..`ff2fe2cdf`). **§25 Test E falsified
   quantitatively**: `runtime/wamr-cm/tests`
   `slice3_import_free_roundtrip` executes a real component-model
   call through `wamrx` + `wasmcm-runtime` +
   `WamrPortableRuntime` returning `U32(42)`; differential test
   at `runtime/differential/tests/v48_vs_wamr_cm.rs` passes
   un-ignored across every check both adapters honestly run
   (58 agreements, 0 disagreements). Selector integration
   (Slice 5) adds `wamr-cm` as a third `SelectedRuntime`
   variant. **All 6 Slice-4 divergences closed** (`9e9d88fc0`
   error mapping + wasmparser import walk, `1ac676714`
   WASI-taxonomy conformance-side, `e923e9ba0` memory.grow
   initial-size question — root-cause traced to
   `wasm-cm/hosts/wamr-cm`'s embedder `heap_size = 64 * 1024`
   default (`7c36ed14d`); both allocation shapes are
   spec-legal, check relaxed to accept both). Toolchain fix:
   `scripts/wamr-env.sh` unwedges wamrx-sys + WAMR cmake on
   Apple Silicon.

   **HostImports plumbing** (`aae346e63`, second-adapter arc
   post-closure) — the Slice-3-deferred item lands. Guest
   components with imports now execute end-to-end through
   wamr-cm; marshal covers primitives + string + list + record
   + tuple + option + result + enum + flags + variant. Test:
   `run(3) → U32(103)` through an `example:host/echo/bump`
   handler. Recon Risk #1 worked around by calling
   `Runtime::instantiate_with_imports` directly.

   **Sync-facade for wamr-cm** (`ff2fe2cdf`) — `SyncRuntime` +
   `SyncInstance` mirror v48's block-on shape.
   `wasmos-runtime-select`'s `sync-facade` feature now works
   with `wamr-cm` too — `SelectedSyncRuntime` swap to wamr-cm
   is now viable for any sync consumer. Compile_error
   alternation widened; new `sync_facade_roundtrip` test
   proves plain-sync caller works.

   **ADR-0034 capability-taxonomy** (`b9189379a`) — codifies
   the convention adapters SHOULD declare unshipped
   capabilities absent + return `CapabilityUnavailable`;
   consumers accept both variants where either legitimately
   answers. Precedent + resolution for friction-ledger entry #5.

   Consumer-level cross-adapter smoke (e.g. vtpm-wasm on
   wamr-cm) now enabled by the HostImports + sync-facade
   landings.

7. **Second-adapter Path B arc OPEN** (plan doc `1c4c62ed3`).
   Browser adapter via `wit-js-bindgen` (wasmos-native
   successor to jco) + vela-wasm SDK. Slice 0 plan doc landed
   with 7 open architectural questions catalogued. Multi-week
   execution deferred.

Below: 2026-09-26 (afternoon) snapshot.

**As of 2026-09-26 (afternoon)** — one landing on top of the
2026-09-26 (morning) three-arc block below:

4. **Selector-migration arc COMPLETE**
   (`89a274e4d`..`1f722f7be`, 6 slices; Slice 4 collapsed).
   14 wasmos consumers migrated off direct
   `wasmos-runtime-wasmtime-v48` deps onto
   `wasmos-runtime-select`'s `SelectedRuntime` /
   `SelectedSyncRuntime` / `SelectedSyncInstance` type aliases.
   Slice 1 added bridge module re-exports
   (`sync_bridge` / `async_bridge` / `core_import_bridge`) so
   the selector is a proper superset of the adapter's public
   surface. Slice 5 expanded the §6.5 dual-dep test's whitelist
   with 7 documented legitimate direct-adapter consumers (v46
   adapter self-ref, 3 differential/perf harnesses,
   fc-runtime-wasmtime-v48, 2 tvm-wasm entries deferred).
   Post-arc invariant: every non-adapter, non-selector-aggregator
   crate in the workspace either programs through the selector
   or has a whitelist exception. See
   `docs/design/runtime-abstraction/selector-migration-arc.md`
   and memory `project_selector_migration_arc`.

**Deferred:** tvm-wasm (both Cargo.tomls) — inner crate pins its
dep via `git = tag = "v0.3.2"` which pre-dates
wasmos-runtime-select. Retires when a new wasmos release lands
and the git-tag bumps.

Below: 2026-09-26 (morning) snapshot.

**As of 2026-09-26** — three landings on top of the 2026-09-22
Phase 6.22 + 6.24 baseline:

1. **TPM + PKCS11 substrate migration COMPLETE**
   (`bc61fcd7a`..`331c1338d`). vtpm-wasm + hwtpm-host +
   pkcs11-bridge/harness + pkcs11-gateway-adapter/harness all on
   `wasmos-runtime-api`, all four subsequently migrated onto
   `wasmos-runtime-select`'s `SelectedRuntime` /
   `SelectedSyncRuntime` / `SelectedSyncInstance` aliases.
   Real-runtime smoke: all 6 signature algorithms + vtpm-wasm
   end-to-end via `SelectedSyncRuntime` → wasmtime-lts →
   libtpms 0.10.0 verified.

2. **ADR-0029 §6.5 facade contract now compile-time enforced**
   (`d62768277`). The two adapter crates gained
   `compile_error!` gated on a new
   `wasmos-facade-authorized` feature; `wasmos-runtime-select`
   enables that feature via passthrough for its two adapter
   variants (`wasmtime-lts` / `wasmtime-edge`). The dual-dep
   bypass Cargo's feature unification allows (a crate pulling
   selector AND directly naming the adapter — the compile_error
   disarms silently) is caught by
   `runtime/selector/tests/no_direct_adapter_dep.rs`
   (`a24d30ab3`), which greps every git-tracked Cargo.toml and
   fails on the pattern. All four TPM/PKCS11 harnesses migrated
   under the gate; test currently green.

3. **wasmos-node userspace TPM arc COMPLETE**
   (`be634ffa8`..`db15dfee0`, 5 slices + 3 post-arc refinements).
   Adds a `TpmBackend` trait with three backends (hwtpm-userspace
   → nanos-syscall → vtpm-software, hardware-first precedence) +
   `WASMOS_TPM_PREFER` runtime override. Boot JSON gains
   `tpm.engine` + `providers` fields under any TPM backend
   feature. Also unblocks `--features nanos-tpm` on macOS via
   `libc::syscall` boundary casts + `target_os = "linux"` gate on
   real dispatch. See
   `docs/design/wasmos-node-userspace-tpm.md`.

Below: prior 2026-09-22 snapshot.

**As of 2026-09-22** (Phase 6.22 + Phase 6.24 arcs COMPLETE —
every wasmos-side blocker for ducklink's Path B migration is
shipped. Phase 6.24 ships the CROSS-instance sync reentry
primitive that Phase 6.22's same-instance
`ReentryCapability::call_export_sync` explicitly did not cover —
ducklink's `primary_nested_exec` is a cross-instance reentry
(extension SyncInstance's callback back into core SyncInstance's
store) and needed a wasmos-supported primitive to survive the
`CoreExecution → SyncInstance` swap. Consumer-side ducklink
`lib.rs` migration is now a pure consumer-scope arc — no more
wasmos-side gaps tracked in
`~/git/ducklink/docs/path-b-closure-plan.md`).

Consolidation of where the wasmos runtime abstraction stands,
what's proven, what's known-gap, and what the next work items
are — so a future session can pick up without re-reading the
whole Phase 6 landing chain.

## Recent completions

**Phase 6.24 — cross-instance sync reentry primitive**
(2026-09-22, wasmos commits `958d5d66`, `d25b2e67`):

Closes the last wasmos-side gap for ducklink's Path B closure.
Phase 6.22's `ReentryCapability::call_export_sync` is explicitly
same-instance only ("Reentry across instances is a separate
future primitive" per its docstring). Ducklink's flow is
cross-instance: extension SyncInstance's host handler needs to
dispatch a nested export on the core SyncInstance, which
`ReentryCapability` cannot reach.

- **`958d5d66` — Phase 6.24 design doc**. Sibling to Phase 6.22.
  Documents the three ducklink-side layers (host drives core;
  core's callback-dispatch enters extension; extension's
  nested-exec wants back into core), the four alternatives
  considered (safe cross-instance-ctx API; sync_export_bridge
  extension; ducklink restructure; Path B partial), and the
  choice: a small unsafe adapter-internal primitive matching the
  raw-pointer pattern ducklink's `primary_nested_exec` already
  uses today.
- **`d25b2e67` — Phase 6.24 implementation + tests**. Ships
  `SyncCrossInstanceHandle` + `SyncInstance::cross_instance_reentry_handle`
  in the v48 adapter. Adds `InstanceImpl::as_any_mut` (default
  None; v48 override returns Some(self)) as the adapter-internal
  downcast seam. Handle is `Copy + Send + Sync` so consumers can
  stash it in TLS + RAII guards without ceremony. Dispatch is via
  the existing `sync_export_bridge::call_export_with_resources`
  — the primitive makes reaching it from a `SyncInstance` a
  supported wasmos operation rather than a consumer-side
  raw-pointer stunt. Round-trip test with two SyncInstances (one
  as source, one as target with a sync host handler that calls
  through the primitive) verifies end-to-end.

**Discovery during implementation:** cross-instance dispatch
works under the DEFAULT config
(`allow_host_callback_reentry = false`) too, unlike Phase 6.22's
same-instance reentry which requires the config knob. wasmtime's
`may_enter` gate tracks per-instance; when target's host handler
fires, target is entered but source is not, so may_enter on source
has no reason to reject. **Consumers using Phase 6.24 don't have
to trade away `wasm_component_model_async` / concurrency support
/ streams / futures / component-model threading.** This is a
genuinely stronger guarantee than the same-instance primitive.
Both tests (with knob on and off) lock the parity.

**Consumer path:** ducklink's `primary_nested_exec` rewires from
raw `*mut Store<CoreStoreState>` + `*const Instance` pointers
onto a stashed `SyncCrossInstanceHandle`. The unsafe pattern
stays (the primitive doesn't erase the invariants — target
quiescent, single-thread pin, no aliasing borrows) but the raw
wasmtime types disappear from consumer signatures, unblocking
Slice 3 of the path-b-closure-plan.md arc.

**Follow-up primitives** (same session):

- **`9a7c61ea` — `SyncInstance::resource_drop`**. Wasmos-native
  drop primitive: takes `(store_id, handle_id)`, consumes the
  entry from the store's `AdapterHostState` resource table,
  calls `ResourceAny::resource_drop` internally. Consumers
  holding `Value::Resource` as the canonical handle shape can
  drop resources without naming `wasmtime::component::ResourceAny`
  themselves.
- **`daeaed79` — `SyncCrossInstanceHandle::call_export_via_store`**.
  Wasmos-native dispatch variant that reaches through the
  source's `AdapterHostState` resource table instead of a
  caller-owned `ExportResourceTable`. Accepts `Value::Resource`
  in args directly. Consumer surface has no
  `wasmtime::component::ResourceAny` even on the cross-instance
  dispatch path. New internal helper `instance::invoke_func_sync`
  (sync sibling of `invoke_func`) does the marshalling; uses
  `Func::call` instead of `call_async` — safe under async-support
  stores for cross-instance dispatch because target's `may_enter`
  gate has no already-entered state to reject.

**Consequence for ducklink Slice 3:** all three partial-retirement
gaps flagged at design time are closed before Slice 3 execution
begins. Consumer surface will have ZERO
`wasmtime::component::ResourceAny` references after Slice 3
lands, and Phase 6's Cargo dep drop becomes a pure
remove-the-imports mechanical change.

**Ducklink Slice 3 landed 2026-09-22** (ducklink `ad3156a`
followed by `a79c6f6` cleanup): CoreExecution flipped to
wasmos-native `sync_inst: SyncInstance`. All 8+ ducklink-host
resource-holding state types (ConnectionEntry, StreamEntry,
PreparedEntry, AppenderEntry, SiblingSlot, DriverCoreState,
`current_connection`, PrimaryReentry) carry the wasmos-native
`CoreResourceHandle` (two-`u64` struct) instead of
`wasmtime::component::ResourceAny`. Escape-hatch bridge dispatch
retired on the CoreExecution path; `primary_nested_exec` uses
`SyncCrossInstanceHandle::call_export_via_store` for cross-instance
sync reentry; `resource_drop_handle` uses
`SyncInstance::resource_drop`. All Phase 6.24 wasmos-side
follow-up primitives proven end-to-end against real ducklink
workload.

**Follow-up regression fix — `SyncInstance::call_export_reentrant`**
(wasmos `88d45bc1`, 2026-09-22): landed after tegmentum-health-
terminology reported a production panic ("Cannot start a runtime
from within a runtime") when embedding ducklink's SyncInstance
inside its own tokio-driven pipeline. `SyncInstance::call_export`
uses `block_on` on a private tokio runtime; nested block_on from
a different runtime's executor thread traps unconditionally.
The new `call_export_reentrant` dispatches synchronously via
wasmtime's `Func::call` (same `invoke_func_sync` path
`call_export_via_store` uses), bypassing tokio entirely. Safe
from any sync context including within another runtime.
Ducklink's Slice 3 CoreExecution dispatch (`39ac622`) routed
through this primitive; `DriverConnection::exec/query` propagate
automatically. External consumers embedding wasmos SyncInstance
inside their own tokio pipeline are unblocked.

**Ducklink CliHarness + standalone-shell migrations**
(2026-09-22, ducklink `4f56c37` + `1ac637c`): both migrated to
the wasmos-native SyncInstance path. Retire the wasmtime
Linker + Store<HostState> shape plus the escape-hatch dispatch
helpers (`wire_cli_bridged_host_imports` + `dispatch_cli_run`).
HostState drops its `wasi` + `wasi_http` + `table` fields and
the `WasiView` + `WasiHttpView` impls — wasmos's
`AdapterHostState` provides those blanket. CLI stdio capture
flips to wasmos-native `WasiEnvironment.capture_stdout` /
`capture_stderr`.

**Ducklink Path B FULLY CLOSED** (ducklink `0960423`,
2026-09-22): ducklink-host has no direct `wasmtime`,
`wasmtime-wasi`, or `wasmtime-wasi-http` Cargo dependencies.
Verified via `cargo tree -p ducklink-host --depth 1 |
grep wasmtime` (prints only `wasmos-runtime-wasmtime-v48`, the
wasmos adapter). The two prior blockers landed as:

1. DotcmdInstance ✅ migrated to wasmos-native SyncInstance
   (ducklink `bc39d9f`) with documented degradation for pylon
   dot-cmds that import `compose:dynlink/linker` — such
   components are skipped by `DotcmdRegistry::load_one` with a
   graceful `anyhow::bail!`.
2. ExtensionManager Engine cascade encapsulated (ducklink
   `0960423`): `build_engine()` relocated to ducklink-runtime;
   ducklink-host reaches wasmtime-shaped types through
   `ducklink_runtime::{EngineHandle, ComponentHandle, wasi::*}`
   re-exports. Full ExtensionManager migration off wasmtime
   types remains a future arc but is no longer prerequisite
   for the Cargo drop.

**ExtensionManager migration arc — deeper type-level closure**
(wasmos `c7fdc6c2` + ducklink follow-up arc, 2026-09-22):
after ducklink Path B's Cargo-dep-level closure, a follow-up
arc retires the wasmtime types INSIDE `ducklink-runtime`'s
ExtensionManager as well — the wasmtime-typed internals the
earlier closure only encapsulated behind re-exports. The
wasmos-side gap the arc needed closed as:

- **`c7fdc6c2` — `RuntimeConfig::sync_dispatch`**. Opt-in flag
  routing sync `Func::call` on engines wrapped via
  `SyncRuntime::from_engine`. Fixes an `InstancePre::asyncness`
  taint the wrapper otherwise inherits from the externally-
  supplied engine — without the flag, sync dispatch on
  `from_engine`-wrapped engines panics with wasmtime's fiber-
  context requirement. This is now the canonical way for
  consumers to opt into sync `Func::call` on externally
  supplied engines, and enables `SyncInstance::call_export_reentrant`
  on such engines.

  **Fragile-but-not-broken observation:** ducklink's
  `datalink_dynlink_wasmos::install_host_imports` currently
  runs inside `futures::executor::block_on` with a
  `tokio::sync::Mutex` reached from the async host body. This
  works because tokio's `Mutex` doesn't require the tokio
  reactor to be running — only the runtime primitives that
  actually schedule I/O do. A genuinely reactor-bound async
  host body (one awaiting on tokio-driven I/O, timers,
  channels, etc.) would deadlock under `block_on` and would
  need a proper sync-adapter shim. Called out here so future
  authors don't copy the pattern into places where the
  invariant no longer holds.

**Consumers of `SyncInstance::call_export_reentrant`**:
ducklink `CoreExecution` (via `39ac622`, already noted above)
and now also ducklink's ExtensionManager extension-load path
(via `d9f72e5d`) — the latter pairs the reentrant call with
`RuntimeConfig::sync_dispatch` so the sync path stays intact
on `from_engine`-wrapped engines. See ducklink's
`docs/path-b-closure-plan.md` "Follow-up (2026-09-22)"
section for the full ExtensionManager arc (six steps +
Option B macro retirement + wasmos gap #2 + ducklink flip).

**sync_dispatch — finishing the story**
(2026-09-22, wasmos commits `dd8c05ad` + `ed37c974`):

`c7fdc6c2` shipped `RuntimeConfig::sync_dispatch` as an
opt-in flag flipping the wasmtime `Config::async_support(false)`
knob + swapping the v48 linker's async `func_new_async` wires
to sync `func_new`. That half of the story was correct but
INCOMPLETE at the `SyncInstance` facade level, and carried a
latent bug in host resource-type discriminant assignment that
only surfaced once a real consumer (ducklink's extension load
path) exercised multi-interface WIT `use`. These two landings
finish the story.

- **`dd8c05ad` — sync wasi bindings + no-executor host
  dispatch.** Under `sync_dispatch`, `WasmtimeInstance` now
  carries `command_sync: Option<sync::Command>` /
  `proxy_sync: Option<sync::Proxy>`, populated at instantiate
  iff the flag is on. `call_wasi_command` routes through the
  sync `wasmtime_wasi::p2::bindings::sync::Command` binding —
  no `.await`, no outer `tokio.block_on`.
  `SyncInstance::{call_export, call_wasi_command}` drive the
  inner future with `.now_or_never()` so no executor is
  entered on the current thread. `host_imports.rs`'s
  sync-dispatch `func_new` + resource-drop wires now use a new
  `poll_sync_handler` (`now_or_never` + loud panic on Pending)
  instead of the prior `futures::executor::block_on`. The
  contract sharpens: **sync_dispatch REQUIRES `register_sync`
  handlers** (guaranteed Ready-on-first-poll via
  `SyncHostCallAdapter`); a genuinely-async handler that
  returns Pending panics loudly rather than deadlocking a host
  callback inside a nested executor.
  `WasmtimeV48Runtime::is_sync_dispatch()` exposes the config
  so `SyncRuntime::instantiate` can propagate it to
  `SyncInstance`.

- **`ed37c974` — dedupe host resource types across interfaces
  (WIT `use` semantics).** `wire_host_imports` now keeps a
  per-instantiate `Vec<(ResourceType, u32)>` mapping
  guest-side `ResourceType` → host discriminant. On each
  resource registration, if the same guest `ResourceType` has
  been seen already (WIT `use runtime.{cast-callback};` in
  one interface referring to a resource defined in another),
  the SAME discriminant is reused. Prior behavior minted a
  fresh discriminant per registration, producing DIFFERENT
  `host_dynamic` types for what is semantically ONE guest
  type, and wasmtime's instantiate-time type check rejected
  the second interface with "matching implementation was not
  found in the linker". Root cause of the 8 ducklink-host
  tests that exercised custom cast / logical-type / macro /
  replacement-scan registration.

**Retraction of the "fragile-but-not-broken" observation
above.** The observation noted that
`datalink_dynlink_wasmos::install_host_imports` ran inside
`futures::executor::block_on` with a `tokio::sync::Mutex`
reached from the async host body, and warned that a
genuinely-reactor-bound async host body would deadlock. That
observation is now OBSOLETE: `dd8c05ad` retired
`futures::executor::block_on` in the sync-dispatch
`func_new` / resource-drop wires in favour of
`poll_sync_handler` (`now_or_never`). The sharpened contract
is stated in `dd8c05ad`'s bullet above — sync_dispatch
requires `register_sync` handlers, and a Pending-returning
handler panics loudly rather than silently deadlocking under
a nested executor. Ducklink's compose:dynlink host body
composes cleanly with this contract because
`SyncHostCallAdapter` guarantees Ready-on-first-poll for its
wrapped handler body regardless of the internal `.await`
surface (the wrapper drives the inner future to completion
on the caller's thread via `now_or_never`).

**Consumer alignment.** `datalink-dynlink-wasmos` landed
`0032272` migrating `DynLinkBridge` from `HostCall` (async) to
`SyncHostCall` to align with this contract; its
`tests/sync_dispatch_contract.rs` (added in `03aee3b4`)
demonstrates Ready-on-first-poll via `now_or_never` +
`Waker::noop`. Registration flips from
`HostImports::register` to `HostImports::register_sync` in
`install_host_imports`, matching the "sync_dispatch requires
`register_sync` handlers" invariant `dd8c05ad` sharpened.

**Prior "blocker #3" retired**: an earlier revision of this
page (368a9357) named `wasmtime::Cache::from_file` as a wasmos
gap. That was wrong — wasmos has exposed
`RuntimeConfig::compile_cache` (a `CompileCacheConfig` with
`directory: PathBuf` + optional size cap) since the initial
config landing, wired to `wasmtime::Cache` in the v48 adapter
at `runtime/wasmtime/v48/src/runtime.rs:467-495`. Ducklink's
`39a5525` routes all four wasmos-native SyncRuntime
construction sites through a shared helper that populates
`compile_cache = ~/.cache/ducklink/compile-cache`, restoring
the disk cache Slice 3 accidentally regressed. Cold builds
still cost ~7s; warm hits are milliseconds. No wasmos
follow-up needed.

**No further wasmos-side work outstanding for ducklink Path B
closure.** Every wasmos primitive ducklink needed is shipped
and proven end-to-end.

**Phase 6.22 + companions — ducklink Path B unblock arc**
(2026-09-17 to 2026-09-21, wasmos commits `bedff545`,
`187e3cd7`, `9ded78d4`, `a98bc76b`, `993db508`, `0097cdf2`,
`4ffbc7e3`, `024a3b4a`, `78addf1e`):

Closes every wasmos-side blocker the ducklink migration recipe
had listed. Ducklink can now retire its escape-hatch
`primary_nested_exec` + sync_export_bridge dispatch using purely
wasmos-native primitives.

- **`bedff545` — `SyncStoreState<T>` wrapper**. Public
  store-data wrapper that owns wasmtime-wasi `WasiCtx` +
  `WasiHttpCtx` + `wasmtime::component::ResourceTable`
  internally and implements `WasiView`/`WasiHttpView` on the
  consumer's behalf. Retires the `impl WasiView for MyState`
  boilerplate from consumer code. Adopted by icd-9, icd-10,
  ducklink-host.
- **`187e3cd7` + `9ded78d4` — `WasiEnvironment` builders**.
  `inherit_env()` snapshots `std::env::vars()` into
  `WasiEnvironment.env`; symmetric `inherit_stdin` /
  `inherit_stdout` / `inherit_stderr` sugar.
- **`a98bc76b` — `SyncRuntime` + `SyncInstance` facade**.
  Behind the `sync-facade` Cargo feature on
  `wasmos-runtime-wasmtime-v48`. Owns a private
  `tokio::runtime::Runtime` and `block_on`s each async
  `Runtime`/`Instance` method — lets mid-migration consumers
  reach the wasmos-native path from sync code without
  absorbing the async cascade.
- **`993db508` — Phase 6.22 design doc**. Async-safe
  host-callback reentry via `ReentryCapability<'a>` primitive
  on `HostCallContext`, replacing the raw `*mut Store` + TLS
  pattern in ducklink's `unsafe fn primary_nested_exec`.
- **`0097cdf2` — Phase 6.22 API + adapter**. Ships
  `ReentryCapability<'a>` + `ReentryCapabilityImpl<'a>` in
  `wasmos-runtime-api`; v48 adapter's
  `WasmtimeReentryCapability` reborrows `StoreContextMut` +
  retains the current instance handle. `resolve_export` and
  `invoke_func` broadened to `impl AsContextMut<Data = AdapterHostState>`.
- **`4ffbc7e3` — Phase 6.22 tests + constraint finding**.
  Two api-crate unit tests locking `CapabilityUnavailable` +
  wrapper composition. Integration test discovers wasmtime's
  async component-model rejects nested calls with
  `CannotEnterComponent` when `concurrency_support` is on
  (the default under `wasm_component_model_async(true)`) —
  motivates the config knob.
- **`024a3b4a` — Phase 6.22 config knob**.
  `RuntimeConfig::allow_host_callback_reentry: bool`. When
  true, v48 configures wasmtime with
  `wasm_component_model_async(false)` +
  `concurrency_support(false)` + `wasm_component_model_error_context(false)` +
  `wasm_threads(false)` + `shared_memory(false)` (the whole
  `requires_concurrency` feature set). Trades streams /
  futures / threading / shared-memory for the ability to
  reenter the same component instance from a host handler.
  `WASMOS_HOST_CALLBACK_REENTRY` advertised iff config is on;
  the threading capabilities dropped from `default_capabilities`
  when it is (capability model stays truthful, ADR §12).
  Two integration tests lock both paths.
- **`78addf1e` — `WasiEnvironment::enable_http` opt-in flag**.
  Consumers whose guests don't import wasi:http can pass
  `enable_http: false` (or `.without_http()`) to skip the
  linker's wasi:http installation. Closes recipe items 4/6
  and the declarative side of the wasi:http hook.

**Consumer adoption** (recipe-tracked): icd-10, icd-9, and
ducklink-host's `driver_exec.rs` + `handler.rs` all migrated to
the wasmos-native path or `SyncStoreState<T>` split-table
pattern. ducklink-host's `lib.rs` (16k lines, DuckDB core
machinery + `primary_nested_exec`) remains a consumer-side
migration wedge — no longer wasmos-side blocked.

**Follow-up polish arc — API forwards-compat + typed dispatch
adoption** (2026-09-21, wasmos commits `678c8da4`, `849eb763`,
`eb703c86`, `fae8b5ad`, `93130e39`; consumer commits ducklink
`1161813` / `f7758b2` / `01f7a3b`, icd-10 `10419a8` /
`5527c29`, icd-9 `789ad1b` / `d91c669`, tvm-wasm `0f33051`):

Closes the "consumer adoption of `#[host_iface(sync)]`" gap the
Phase 6.22 arc left open, plus forwards-compat + doc polish.

- **`678c8da4` — RuntimeConfig builder methods**
  (`.with_optimization`, `.with_async_support`,
  `.with_default_limits`, `.with_required_capabilities`,
  `.with_profiling`, `.with_allocation_strategy`,
  `.with_epoch_tick_period`, `.with_host_callback_reentry`).
  Insulates consumers from future field additions — tvm-wasm's
  full-struct-literal init broke on the Phase 6.22
  `allow_host_callback_reentry` field landing; adopting the
  builder pattern (`Default::default().with_*(...)`) fixes that
  forward. `#[non_exhaustive]` was considered but rejected (it
  blocks even `..Default::default()`).
- **`849eb763` — ExecutionContext + CompileOptions builders**.
  Rounds out coverage: `ExecutionContext::with_limits` /
  `.with_http_allowlist` / `.with_socket_allowlist`;
  `CompileOptions::with_cache_hint` / `.with_async_override`.
  Same forwards-compat rationale.
- **`0f33051` — tvm-wasm adopts the RuntimeConfig builders**.
  Retires the full-struct-literal init in
  `imported_region_runtime_config` +
  `pooling_imported_region_runtime_config`. Immune to future
  wasmos field additions.
- **`eb703c86` — WasiEnvironment::with_ip_name_lookup sugar**.
  Standalone DNS-without-network builder (previously only
  reachable via `with_network` which also grants network).
- **`fae8b5ad` — nested-container doc correction**.
  `#[host_iface(sync)]` docs claimed
  `Option<Vec<T>>` / `Vec<Vec<T>>` / etc. were out of scope, but
  the Custom fallback + `WitBridge` blanket impls
  (`Vec<T: WitBridge>`, `Option<T: WitBridge>`,
  `Result<T: WitBridge, E: WitBridge>`) already composed them.
  Verified by retiring ~30 lines of manual
  `Value::Result(Value::List(...))` construction across three
  consumers (ducklink `f7758b2`, icd-10 `5527c29`, icd-9
  `d91c669`) in favor of typed
  `Result<Vec<Vec<String>>, String>` returns.
- **Consumer `#[host_iface(sync)]` adoption** (ducklink
  `1161813`, icd-10 `10419a8`, icd-9 `789ad1b`): retires the
  hand-written `SyncHostCall::call { match method { ... } }`
  dispatch + inherent-impl split in all three ducklink-family
  consumers. `#[derive(HostResourceType)]` on the marker types
  (`DriverConnection`, `GuestConnHandle`) binds the WIT
  (interface, name) pair; typed args (`Resource<T>`, `String`)
  and typed returns (`Result<Resource<T>, String>`,
  `Result<u64, String>`, `Result<Vec<Vec<String>>, String>`)
  replace ~350 lines of manual `Value` marshalling with ~225
  lines of typed signatures reading like the WIT surface.
- **`93130e39` — Phase 6.22 girder cross-check**. Answers
  Open Question §1 in `phase-6-22-async-safe-reentry.md`:
  girder's actor model precludes host-callback reentry into
  the same instance (actor turns bounded, guest `call` goes
  through the runtime mailbox). Ducklink's
  `primary_nested_exec` remains the sole Phase 6.22 workload
  driver; per ADR §7 that suffices.
- **ducklink `01f7a3b` — `CoreResourceHandle` newtype**.
  Adds a `pub(crate) struct CoreResourceHandle(ResourceAny)`
  wrapper in `ducklink-host/src/lib.rs` + three convenience
  methods on `CoreExecution`
  (`call_database_returning_handle` / `execute_on_handle` /
  `call_export_on_handle`). Retires
  `use wasmtime::component::ResourceAny;` from four consumer
  files: `replicate.rs`, `ui_server.rs`, `httpd.rs`,
  `quack_server.rs`. Zero direct wasmtime type references in
  those files after the landing. Lib.rs's ~31 internal call
  sites of the underlying helpers keep the raw ResourceAny
  signature — legitimate ducklink-host-internal use.

**Phase 6.9 D2 Sessions 15a + 15b — final wit-bindgen linker retirement**
(4 commits across 4 repos, 2026-09-01):

Closed the last downstream consumer + deleted the deprecated
`add_*_to_linker` family entirely.

- **Session 15a** (sqlink `474d4582`): sqlink-host migrates off
  `tvm_wasmtime::add_to_linker` at 8 sites (2 production +
  main.rs + 6 tests). Cross-major-version constraint (sqlink
  pins wasmtime 46.0.1 while tvm-wasm main is on 48) blocked
  direct use of tvm-wasm's `wasmos_bindings` upstream, so
  sqlink ships a local `host/src/wasmos_tvm.rs` (~630 lines)
  mirroring the wasmos install pattern against sqlink's
  tvm-wasm 6f3bae38 pin + wasmos v46 async_bridge. Design
  note: `#[host_iface]` MVP rejects generic impl blocks, so
  the local structs hold a fn-pointer extractor monomorphised
  at construction — same runtime shape as tvm-wasm's own
  `HostAsMutExtractor<T>`. Wasmos rev bump 66d58e86 → d01a5d68
  picks up Session 14 wire compatibility fixes. Documents the
  cross-version-workaround pattern for future readers.
- **Session 15b wasmos fix** (wasmos `1c9df66d`): v46 + v48
  `async_bridge` populate `consumer_state` from
  `store.data_mut()` per call — mirror of `sync_bridge_resource`'s
  Phase 6.2.h.5 behavior. Any consumer using
  `ctx.consumer_state::<S>().as_mut()` now works through the
  async bridge. Sync-wrapped handlers (SyncHostCallAdapter)
  don't await inside `call`, so the store borrow lives entirely
  within the future body. Companion e2e test on v48
  (`async_bridge_consumer_state.rs`, 2 tests); v46 covered by
  sqlink integration suite.
- **Session 15b tvm-wasm retirement** (tvm-wasm `30c5e6d`): the
  5 `add_*_to_linker` fns DELETED from `linker.rs`. Anchor
  docstring stays with the retired-entry → wasmos-install-path
  migration table. Internal reference tests migrated to the
  wasmos install path (`component_host`, `shared_host`,
  `end_to_end_guest`; last gained `exports: { default: async }`
  + async engine + tokio + `call_async`). `bindings.rs` STAYS
  (docstring refreshed at follow-up polish pass): its Host
  trait definitions and record types are consumed by the trait
  impls on `TvmHost` / `SharedTvmHost` / `ConcurrentTvmHost` /
  `PerActorTvmHost` and by external consumers with custom
  hosts (sqlink's `wasmos_tvm.rs` uses `bindings::tvm::memory::*`
  directly).
- **Session 15b girder plumbing** (girder `e817365`):
  workspace-level `[patch."https://github.com/tegmentum/wasmos.git"]`
  redirects tvm-wasmtime's git wasmos deps to girder's
  locally-pinned sibling checkout, avoiding two copies of
  wasmos-runtime-api causing CoreImports type mismatches.

**Phase 6.9 D2 Sessions 7-14 — the D2 core arc**
(cross-repo, 2026-09-01):

Two follow-up sessions extended the wit-bindgen deprecation +
started downstream migrations, then closed the three
originally-identified retirement gates.

- **Session 7** (tvm-wasm `a24f91c`): `#[deprecated]` applied
  to all 4 wit-bindgen raw entry points
  (`add_raw_imports*` / `add_raw_shared*`). Migration path
  documented in each deprecation note.
- **Session 8** (tvm-wasm `1049488` + `072adf7`): 3-way perf
  bench refresh (`wasmos_overhead.rs`) comparing wasmtime-native
  vs wasmos-shared vs wasmos-per-actor. All 30 comparisons
  statistically significant. Key finding: per-actor cuts shared
  overhead by 27-57% (SharedTvmHost::lock measures ~350-500ns
  absolute); per-actor still lags native 4-13× on small calls,
  2× at 16KB. **Deletion assessment recorded**:
  `raw_linker.rs` RETAINED as measured perf-hot escape hatch —
  the wit-bindgen entries stay pending either a wasmos-side
  register_static Vec<CoreValue>-skip landing or an explicit
  "perf-hot raw-tvm not wasmos scope" decision.
- **Sessions 9-11** — TvmBuilder finishers: `for_wasmos()`
  (raw side, Phase 6.9.d Session 1), `for_wasmos_component()`
  + `for_wasmos_full()` (Session 11 — component-model + combined
  one-shot). `bindings.rs` retirement stance documented (later
  refreshed at Session 15b + follow-up polish).
- **Session 12** (tvm-wasm `c272ecb`): `PerActorTvmHost`
  wasmos peer (`TvmManagerHostBudget` / `TvmBytesHostBudget` /
  `TvmDiagnosticsHostBudget` + `install_tvm_imports_per_actor_budget`
  composite). Closes bindings.rs retirement gate 2. +3 tests
  including budget-overrun + budget-release.
- **Session 13** (tvm-wasm `1ae1c71`): `ConcurrentTvmHost`
  wasmos peer + `install_tvm_imports_concurrent`. Closes gate 1.
  +2 tests.
- **Session 14** (girder `af5def0`): girder-wasmtime `line 871`
  migration off `add_per_actor_to_linker`. Threads `&Component`
  through `linker_opts` + 3 spawn sites; uses
  `install_tvm_imports_per_actor_budget` + v48 async_bridge.
  All 48 girder-runtime integration tests green including the
  T1 tvm suite. Closes gate 3.
- **Session 14 wire fixes** (wasmos `75ec81e4`): (a)
  `ArgShape::Bytes` classifier accepts `Value::List<Value::U8>`
  alongside `Value::Bytes` — wasmtime's async_bridge marshals
  WIT `list<u8>` as List<U8>; (b) `WitBridge<Result<(), E>>::to_value`
  collapses `Value::Unit` to `None` — wasmtime rejects
  `Some(Value::Unit)` for WIT `result<_, E>` returns. Both
  needed for tvm-wasm host_iface structs to dispatch cleanly
  through the async_bridge.

**Phase 6.9 D2 Sessions 2-6 — mirror types + host_iface + memory backend**
(2026-09-01):

Landed the core wasmos-native install path for the
`tvm:memory@0.1.0` interfaces + memory backend. See
`phase-6-9-tvm-wasm-recon.md` §"D2 arc COMPLETELY WRAPPED"
for the full per-session breakdown.

**Phase 6.9.d — Girder consumer pickup + per-actor gap closure**
(6 sessions across 3 repos, 2026-09-01):

Closes the last raw-tvm wit-bindgen consumer in girder. Both
`SharedRawTvmActorInstance` and `RawTvmActorInstance` now install
through the wasmos `core_import_bridge` composite. Cross-repo
session chain:

- **Session 1** (tvm-wasm `dc087a7`): `TvmBuilder::for_wasmos()`
  finisher — returns a `wasmos_runtime_api::CoreImports` composite
  (no wasmtime types on the caller side). Closes the Category C
  seam from the Phase 6.9.a Session 3 audit.
- **Session 2** (wasmos `33d222cc`): new `core_import_bridge`
  module on v48 — `install_core_imports<S>` is the core-wasm
  sibling of `sync_bridge` / `async_bridge`. Extracts
  dynamic-dispatch registration from `runtime.rs` into a
  standalone consumer-installable bridge.
- **Session 3** (girder `2b60576`): `SharedRawTvmActorInstance::
  spawn` migrated to `raw_linker_wasmos::add_raw_shared` +
  `install_core_imports`.
- **Session 4** (wasmos `aad7b75c`): `CoreImportContext::
  consumer_state<T>()` slot — the core-import sibling of the
  Phase 6.2.h.5 `HostCallContext::consumer_state` pattern. v48 +
  edge adapters populate the slot with `caller.data_mut()` per
  call. Companion 2-test e2e suite (mutation round-trip +
  wrong-type None). WAMR inherits the default `None` (documented
  — no wasmtime-style Store<T> equivalent).
- **Session 5** (tvm-wasm `719c823` + follow-up `ae5501f`):
  per-actor variant on `raw_linker_wasmos`. New enum
  `TvmHostSource { Shared(SharedTvmHost), PerActor(Arc<dyn
  TvmHostExtractor>) }` unifies both concurrency models via a
  deref-through `TvmHostGuard`; all 26 handlers uniformly say
  `let mut g = self.host.lock(ctx)?; let host = &mut *g;`. New
  public API: `add_raw_imports_per_actor(imports)` (T=TvmHost) +
  `add_raw_imports_per_actor_projected::<T: AsMut<TvmHost>>()`
  (arbitrary store data — girder's `RawTvmState` shape). 2-test
  e2e (round-trip + wrong-store diagnostic). All 5 existing
  shared-path tests still green.
- **Session 6** (girder `9f10148` + revert follow-up `d744973`):
  `RawTvmActorInstance::spawn` migrated to `add_raw_imports_per_
  actor_projected::<RawTvmState>` + `install_core_imports`.
  Retires the last wit-bindgen raw-tvm dispatcher in
  girder-wasmtime. 48 girder-runtime integration tests green
  including `s6b_raw_tvm_round_trips_via_raw_imports`.

Consumer count now: **ducklink, sqlink, girder** all install
through the wasmos abstraction in production. See the ducklink
Arc 1 sqlink production-wiring commits below and the "Migrated"
list further down.

**Arc 1 — Sqlink production wiring** (5 sessions + fix,
2026-09-01):

Sqlink is the second-after-ducklink consumer running the wasmos
install path in production by default. Session commits: S1 wasmos
`ed042933` (new `wasmos-runtime-wasmtime-v46` adapter, bridges-
only, wasmtime 46.0.1 pin — matches sqlink's async pin); S2
wasmos `66d58e86` (`async_bridge` module on v46 + v48); S3 sqlink
`e1822ef0` (new `wasmos_install_flow` module + wiring layer +
compile-check test); S4 sqlink `3f80a99f` (feature-gated cutover
in `compose_provider.rs` — `wasmos-install-path` Cargo feature
OFF=wit-bindgen / ON=wasmos v46 async bridge for the 5
sqlite:extension interfaces); S4-followup sqlink `89abaadb` (5
interface names in `wasmos_imports.rs` missing @1.0.0 +
snake→kebab, caught by first parity-test run — same class as
ducklink Phase 6.2.h.8); S5 sqlink `3b1d1b6a` (default = wasmos,
`--no-default-features` reverts to wit-bindgen). Parity: 150+
tests green under both flavors. Perf bench deferred (handlers
all do async I/O; <2μs bridge overhead is negligible).

**Ducklink Phase 6.2.o — wit-bindgen wrapper deletion**
(1 session, 2026-09-01, ducklink `ae0e8914`): the
`duckdb_extension_bindings` wit-bindgen wrapper DELETED
entirely. 62 From-converter blocks retired; convert_extension_*
helpers take mirrors directly; `register_scalar_ex` /
`register_arrow_table` no longer roundtrip through wit-bindgen.
Net −630 lines. 44/44 lib tests still green. Ducklink production
+ test now BOTH name ONLY the Phase 6.2.m mirrors on
`crate::extension`. The ducklink Phase 6.2 arc is architecturally
complete.

**Arc 2 + Arc 3 — Behavior tests + wit-bindgen wrapper gated**
(1 session, 2026-09-01, ducklink `a2f75a09` + `2f5058ce`):

Arc 2 (behavior integration tests): extends the Phase 6.2.h.8
`wasmos_native_load_pintest_a_end_to_end` pattern with 4 more
end-to-end load tests exercising the wasmos install path:
`pintest_b` (independent shape verification), `typetest` (full
Duckvalue + Logicaltype surface across every arm the Phase 6.2.m
mirrors cover), `atbash` (real production extension, not authored
with tests in mind), and a re-entrant load test (same artifact
loaded twice on the same engine, guards against cross-load state
leakage). Test count 41 → 45.

Arc 3 Sessions 3-5 (`5df5f02a`, `00c5ea76`, `67184990`) —
further test-surface retirement. Migrated the last 11 test-only
inherent method signatures off wit-bindgen record args:
`register_logical_type` / `register_macro` (catalog) → primitives;
`register_replacement_scan` / `register_copy_handler` (files) →
primitives; `register_coordinate_system` → primitives;
`register_secret_type` → `Vec<(String, bool)>` params;
`register_option` (settings) → pre-rendered wire strings;
`register_table_macro` / `register_enum` → dropped `BindgenVec`
wrappers; `register_arrow_table` → mirror `Columndef`;
`register_storage` → mirror `Extopts`; `register_scalar_ex` →
mirror `Funcarg` / `Logicaltype` / `Funcopts` (new mirror added)
plus `bool` for null-handling; `register_call` (pragma) → plain
u32 handles (Resource<> args carried opaque reps that could be
inlined; the unused arguments / returns / options args were
dropped entirely). Also migrated `convert_extension_logicaltype`
+ `all_ext_logicaltypes` + all four `use extension_runtime::
Logicaltype as L` blocks to the mirror. Wit-bindgen refs on
ducklink-runtime/src/extension.rs dropped 258 → 220.

**End state (natural completion, not intermediate):** the
remaining ~220 wit-bindgen refs are all inside the 60
`#[cfg(test)] impl From<extension_types::X> for Mirror` /
reverse converter blocks. Those bridge wit-bindgen ↔ mirror
types and are exercised by handful of test paths that route
through the wit-bindgen shapes (`convert_extension_funcargs`,
`convert_extension_columndefs`, etc.). Deleting them would
require deleting the test surfaces that use them AND lose the
COMPILE-TIME contract validation the wit-bindgen wrapper
provides between the mirrors and the WIT declaration during
test builds. The current `#[cfg(test)]` gate captures the
desired production invariant (production = zero wit-bindgen)
while retaining that test-time compile-check as a safety net
against mirror-vs-WIT drift.

Arc 3 Session 2 (`8fc409f2`) — further test-surface retirement:
retired the file_lock host round-trip test + 2 test-only inherent
impl blocks + 1 helper fn (`neutral_nestedresult_to_wit`) + 3
wit-bindgen imports (file_lock, nested_exec, types_ext). Net −68
lines; 44/44 lib tests still green (1 fully-redundant test
deleted). Wit-bindgen imports on ducklink-runtime shrank from 15 →
11. Fully deleting the base wrapper still requires migrating or
retiring ~11 remaining test-only inherent impl blocks (each
constructing a distinct per-interface wit-bindgen record type
like `catalog::LogicalType`, `catalog::MacroDef`, `files::
CopyHandler`, `secret::SecretParam`, etc.) — each requires its
own mirror or test rewrite. Genuinely multi-session per-interface
scope with diminishing returns per commit; deferred as bounded
follow-up work.

Arc 3 Session 1 (wit-bindgen wrapper gated `#[cfg(test)]`):
verifies at the compiler level that ducklink's production dispatch
names ZERO wit-bindgen SPI wrapper code. Gated:
* `pub mod duckdb_extension_bindings` in ducklink-runtime/src/lib.rs
* The interface-alias `use` blocks (all 15 aliases moved into a
  single `#[cfg(test)] use` block)
* 60 `impl From<extension_types::X> for Mirror` / reverse converter
  blocks on `crate::extension`
* The top-level `use ducklink_runtime::duckdb_extension_bindings`
  in ducklink-host/src/lib.rs

Also migrated 3 production signatures + 5 caller sites to accept
the mirror `Invokeinfo` instead of `extension_runtime::Invokeinfo`,
and the dispatch_bench example to name the mirror path.

**cargo build** on ducklink-runtime + ducklink-host + the
dispatch_bench example ALL compiles clean without the wit-bindgen
wrapper. 45/45 lib tests still green. Fully retiring the wrapper
(deleting the bindgen! macro invocation) is now a bounded refactor
rather than an unknown-scope investigation.

**Phase 6.9.d Session 2 (wasmos side)** — `core_import_bridge` on
the v48 adapter (2026-09-01, wasmos `33d222cc`). New module
`wasmos_runtime_wasmtime_v48::core_import_bridge` exposing:

    pub fn install_core_imports<S>(
        linker: &mut wasmtime::Linker<S>,
        module: &wasmtime::Module,
        imports: &wasmos_runtime_api::CoreImports,
    ) -> RuntimeResult<()>

The core-wasm sibling of `async_bridge` / `sync_bridge`. Unlocks
the consumer flow that Session 1 opened up on tvm-wasm:
`TvmBuilder::for_wasmos()` returns a `CoreImports` composite;
this bridge lets consumers who own their own wasmtime Linker
install that composite into `wasmtime::Linker<S>` without going
through the full `WasmtimeV48Runtime`. Extracts the dynamic-
dispatch registration logic that was inline in `runtime.rs`'s
`iter()` loop into a standalone bridge. End-to-end test at
`tests/core_import_bridge_basic.rs` — instantiates a WAT module,
installs one `CoreImportFn` handler, invokes the guest export,
verifies round-trip. Test passes; 23/23 v48 lib tests still
green.

Scope: dynamic dispatch only. `iter_static` / monomorphized path
follow-up when needed.

**Phase 6.9.d Session 3 (girder consumer wiring)** — surfaced an
integration gap during scoping: girder's `RawTvmActorInstance`
(girder-wasmtime/src/lib.rs:1655) uses a PER-ACTOR `TvmHost` (via
`AsMut<TvmHost>` on `RawTvmState`), whereas the wasmos
`raw_linker_wasmos::add_raw_imports` + `TvmBuilder::for_wasmos()`
assume a SharedTvmHost. Migrating the per-actor call site
naively would collapse per-actor isolation into shared — a
behaviour change, not a refactor. Two upstream paths open the
proper migration: (a) add a per-actor variant of the wasmos raw
linker in tvm-wasm, or (b) extend `TvmBuilder::for_wasmos()` with
an opt-in `with_wasmos_per_actor_host` builder. Session 3 will
land the chosen approach + wire the specific call site.

**Phase 6.9.d Session 1 (tvm-wasm side)** — `TvmBuilder::for_wasmos()`
finisher landed (2026-09-01, tvm-wasm `dc087a7`). Closes the
Category C site from Phase 6.9.a Session 3's consumer audit —
`TvmBuilder::build()` used to be the sole call site returning
wasmtime types (`(Engine, Store, Linker)`) that couldn't migrate
without a builder API change. The new finisher returns a
`wasmos_runtime_api::CoreImports` composite — zero wasmtime types
on the caller side; consumers pass the composite to their chosen
wasmos adapter (or a wasmtime engine via a future core-imports
install path) without naming Engine / Store / Linker themselves.

Regression-guard test `builder_for_wasmos_produces_core_imports`
in tests/ergonomics.rs verifies the composite is non-empty. Full
ergonomics suite: 8/8 green.

Deferred customisation — the fluent builder's `with_backing` /
`with_allocator` / `with_multi_memory` toggles are IGNORED on
`for_wasmos()` today (SharedTvmHost construction is internal). A
follow-up `with_wasmos_backing` / `with_wasmos_allocator` threads
those through when a consumer needs it.

**Girder pickup (Phase 6.9.d Session 2)** is a consumer-side arc:
girder-wasmtime uses lower-level tvm_wasmtime primitives
(SharedTvmHost, PerActorTvmHost) directly, plus exposes many
wasmtime types on its own public API (GirderEngine, TurnActorInstance,
etc.). Migrating requires a coordinated girder-side session
similar to sqlink Arc 1 — likely a new `girder-wasmos` composite
that mirrors the girder-wasmtime surface but returns wasmos types.
Scope: substantial multi-session commitment; deferred as separate
work.

**Ducklink Phase 6.2.o — wit-bindgen wrapper DELETED entirely**
(2026-09-01, ducklink `ae0e8914`). Follow-up to the adjacent-
optional-work batch. The base wrapper `duckdb_extension_bindings`
that Phase 6.2.n Arc 3 gated with `#[cfg(test)]` is now GONE from
the build graph. 62 test-only From converter blocks retired; the
convert_extension_* helpers migrated to take Phase 6.2.m mirrors
directly; `register_scalar_ex` / `register_arrow_table` inherent
methods no longer roundtrip through wit-bindgen types. Net −630
lines. 44/44 lib tests still green; all e2e wasmos_native_load_*
tests still pass. **Ducklink Phase 6.2 arc is now architecturally
complete**: production + test both name only the Phase 6.2.m
mirrors on `crate::extension`; the wit-bindgen wrapper is deleted
entirely.

**Sqlink Phase 6.2.n Arc 1 Session 6** (2026-09-01, sqlink
`f5824ffa`) — runtime unit test for `install_wasmos_sqlink_
imports` no-op path. Complements the integration tests
(`reentrant_net_provider`) with an isolated diagnostic that
surfaces regressions in the wiring layer itself. Passes under
both feature flavors.

**Arc 1 COMPLETE — 5 sessions + interface-name fix, 2026-09-01**.
Sqlink migration wired end-to-end AND defaulted on. Session
commits below (Sessions 1-4 mechanics summarised in the earlier
Arc 1 entry that follows):

* S1 (wasmos `ed042933`), S2 (wasmos `66d58e86`), S3 (sqlink
  `e1822ef0`), S4 (sqlink `3f80a99f`) — see below.
* **S4 follow-up bug** (sqlink `89abaadb`) — the first parity-test
  run under the new `wasmos-install-path` feature surfaced 5
  interface-name bugs in `wasmos_imports.rs`:
  `sqlite:extension/compression` (missing @1.0.0),
  `.../dns` (missing @1.0.0), `.../wal_frames` (missing @1.0.0
  AND snake→kebab), `.../http` (missing @1.0.0), `.../s3_base`
  (missing @1.0.0 AND snake→kebab). Same class as ducklink Phase
  6.2.h.8 — wasmtime Linker matches iface names verbatim; the
  bug was latent because nothing exercised the wasmos install
  path until Arc 1 wired it up.
* **S5** (sqlink `3b1d1b6a`) — **flip `wasmos-install-path` to
  default**. Consumers get the wasmos v46 async-bridge dispatch
  path by default; `--no-default-features` reverts to the legacy
  wit-bindgen `add_to_linker` calls for A/B comparison or
  emergency rollback.

**Parity confirmed at the full test-suite level** (150+ tests
across 25 test binaries green under both flavors — verified in
sessions 4 + 5). Perf bench deferred: sqlink's 5 handlers all
do async I/O work (compression forwards to zstd endpoint;
dns/http hit network), where the async bridge's <2μs per-call
overhead is negligible. If a specific downstream sees perf
regression on the wasmos path, the opt-out via
`--no-default-features` is available and a targeted bench would
be a bounded follow-up.

**Sqlink is now the second consumer (after ducklink) whose
ADR-0029 Phase 6.2 arc runs the wasmos install path in
production by default.**

**Arc 1 COMPLETE — 4 sessions, 2026-09-01**:
* S1 (wasmos `ed042933`): new wasmos-runtime-wasmtime-v46 adapter
  (bridges-only fork of v48; wasmtime 46.0.1 pin matches sqlink).
* S2 (wasmos `66d58e86`): async_bridge module on BOTH v46 + v48
  (install_stateless_host_call async twin + install_host_imports
  bulk convenience).
* S3 (sqlink `e1822ef0`): new wasmos_install_flow module +
  install_wasmos_sqlink_imports<S> wiring layer + compile-check
  test against sqlink's ProviderState.
* S4 (sqlink `3f80a99f`): feature-gated cutover in
  compose_provider.rs. `wasmos-install-path` Cargo feature: OFF
  (default) uses the existing 5 wit-bindgen add_to_linker calls;
  ON drives the same 5 handlers through the wasmos v46 async
  bridge. Verified `cargo build -p sqlink-host` + `--features
  wasmos-install-path` + `--tests` all clean.

Sqlink's ADR-0029 Phase 6.2 arc is now on the same architectural
footing as ducklink's — the wasmos install path is available in
production, gated behind an explicit opt-in for the cutover
window. The wasmos-native handlers in `wasmos_imports.rs` are
byte-identical mirrors of the wit-bindgen impls in `lib.rs`, so
the two paths dispatch to the same host-side implementations.
Follow-ups (behavior parity tests, per-env perf comparison,
feature-default flip) are consumer-owned.

**Arc 1 Sessions 2 + 3 landed** (2026-09-01, wasmos `66d58e86` +
sqlink `e1822ef0`).

Session 2 (wasmos): new `async_bridge` module on BOTH v46 and v48
adapters. `install_stateless_host_call<S>(engine, linker,
component, iface_name, handler: Arc<dyn HostCall>)` mirrors the
sync bridge but wires through `LinkerInstance::func_new_async`
and `.await`s the handler's async `.call`. Plus
`install_host_imports(engine, linker, component, imports:
&HostImports)` — bulk convenience iterating a HostImports set
into a Linker. Session 2 scope: no resources (mirror of Session
1's sync constraint). 12/12 (v46) + 23/23 (v48) tests green.

Session 3 (sqlink): new `sqlink-host/src/wasmos_install_flow.rs`
module exposing `install_wasmos_sqlink_imports<S>(engine, linker,
component, dns_policy, http_policy, s3_granted)` — the wiring
layer that takes sqlink's existing `install_sqlink_imports`
HostImports composite and installs every handler into a sqlink-
owned `wasmtime::component::Linker<S>` via the async bridge.
Coexists with the existing wit-bindgen `add_to_linker` calls in
`compose_provider.rs` (Session 3 doesn't swap paths — that's
Session 4). Bumped wasmos-runtime-api pin ea572b3 → 66d58e86
and pulled in the new wasmos-runtime-wasmtime-v46 adapter. A
compile-check test verifies the whole install chain type-checks
against sqlink's `ProviderState`. `cargo build -p sqlink-host
--tests` green.

**Arc 1 Session 1 landed** (2026-09-01, wasmos `ed042933`) — new
`wasmos-runtime-wasmtime-v46` adapter crate. Fork of the v48
adapter pinned to wasmtime 46.0.1 / wasmtime-wasi 46.0.1 /
wasmtime-wasi-http 46.0.1 (sqlink's coupled pin). Ships
**bridges-only** in this first session: `sync_bridge`,
`sync_bridge_resource`, `sync_export_bridge` (verbatim port from
v48 — zero source-level API changes needed for the wasmtime
Component/Linker/Val/Resource/etc. surface across 46 → 48). Plus
a minimal `error.rs`. Deferred: the full `WasmtimeV46Runtime`
impl (host_state / runtime / instance / core_import_ctx /
preemption / shared_memory / compiled / host_imports / value.rs)
— sqlink's actual wasmtime 46 pipeline retains its own
Engine/Store/Linker, so the bridges alone are enough. cargo
build + 12/12 bridge lib tests green; workspace build clean.

Follow-up documented: sqlink's `#[host_iface]` handlers are async
by default, so wiring them into sqlink's async wasmtime engine
needs an `async_bridge` sibling (`func_new_async` instead of
`func_new`). Neither v48 nor v46 ship that today. Sqlink can
either mark handlers `#[host_iface(sync)]` case-by-case, or the
async bridges land as a coordinated wasmos-side follow-up.

**Phase 6.2.m — Mirror the base wrapper's SPI types COMPLETE for
production surface** (6 sessions, 2026-09-01, ducklink `ff69d377`,
`7d653148`, `9217adf4`, `a803c0ea`, `5ba3c59f`, `0a5d2a40`): the
base wrapper
`duckdb_extension_bindings` still supplies the WIT-generated
workhorse types (Duckvalue, Columndef, Duckerror, Logicaltype,
Colvec, Column, Resultset, ...). Phase 6.2.m adds plain Rust
mirrors on `ducklink_runtime::extension` — same field / variant
names as the wit-bindgen types so match + construction sites port
verbatim, paired with bidirectional From converters so the wasmos-
native handlers in `extension_wasmos.rs` keep working (they use the
wit-bindgen types in `#[host_iface]`-generated signatures).

* **Session 1** (`ff69d377`, +439 sites): Duckerror (5 arms).
  Establishes the same-shape / same-name pattern that keeps
  consumer edits at zero.
* **Session 2** (`7d653148`, +222 sites): Duckvalue (25 arms) +
  its 6 record payloads (Decimalvalue, Hugeintvalue, Uhugeintvalue,
  Intervalvalue, Uuidvalue, Complexvalue) + Resultset / Rowbatch
  aliases.
* **Session 3** (`9217adf4`, +137 sites): Logicaltype (24 arms) +
  Decimalshape + Columndef.
* **Session 4** (`a803c0ea`, +56 sites): Colvec + Column (27 arms)
  + DuckInt128 / DuckUint128 / NestedColumn / MapColumn /
  ArrayColumn. Bridge converters for column-types' re-declared
  value records.
* **Session 5** (`5ba3c59f`, +59 sites): Configerror, Loglevel,
  Logfield, Invokeinfo, Capabilitykind, Funcarg, Extopts,
  Loadresult.
* **Session 6** (`0a5d2a40`, +27 sites): Funcflags + ConnEvents.
  Hand-rolled `pub struct T(u32)` with associated `const` flag
  items + `.contains()` / `.empty()` / `BitOr` — matching the
  wit-bindgen bitflags API without pulling in the `bitflags`
  crate for two 5-flag / 2-flag types.

**Cumulative:** 29 mirror types on `ducklink_runtime::extension`;
~940 callsites migrated across ducklink-runtime + ducklink-host +
export_marshal; 41/41 lib tests still green throughout. The
mirror is wire-compatible with the WIT types by construction, and
same-shape / same-name migration held with zero external consumer
edits.

**Residual test-only wit-bindgen SPI references** — deliberately
retained rather than mirrored: `extension_runtime::Capability`
variant, whose arms carry `Resource<T>` payloads (Resource comes
from `wasmtime::component`, so a mirror carrying Resource<T>
would bring wasmtime types onto the mirror path — the opposite of
what ADR-0029 wants). Only used inside `#[cfg(test)] mod tests`
in ducklink-host as a `TestExtensionHost` fixture that implements
the wit-bindgen `extension_runtime::Host` trait directly.
Production compile of ducklink-runtime + ducklink-host names ZERO
wit-bindgen SPI record/enum types on the public API surface.

**Phase 6.2.l.2 — Retire test-only Host trait impls COMPLETE**
(4 sessions, 2026-09-01): the wit-bindgen `impl extension_xxx::
Host for ExtensionStoreState` blocks in ducklink-runtime's
`extension.rs` were legacy — the linker didn't touch them post
6.2.h — but they survived as test-only scaffolding for a handful
of unit tests. Across four sessions, all 38 Host trait impl
blocks retired from the production build:

* **Session 1** (`3ef04cd9`, −130 lines): 7 pure-Unsupported-stub
  impls (types marker + index / files_reg / collation / lifecycle
  / encoding / compression). Fully redundant with wasmos-side
  `_returns_unsupported` tests.
* **Session 2** (`fdd8c408`, −110 lines): 6 substantive impls
  migrated to `#[cfg(test)] impl ExtensionStoreState` inherent
  methods (storage / coordinate_system / arrow_ext / settings /
  macro_ext / runtime_ext); 4 deleted outright (parser,
  optimizer, table_stream, log_storage — DEPRECATED per docstring
  or no test caller).
* **Session 3** (`ce414868`, −142 lines): 4 substantive impls
  migrated (catalog / files / secret / types_ext); 3 deleted
  outright (config / logging / query — no test caller). Retired
  4 helper fns + 1 test that covered redundant converter arms.
* **Session 4** (`9d50c07b`, −504 lines — largest single pass):
  4 more migrated (HostPragmaRegistry::register_call,
  nested_exec, file_lock::Host, file_lock::HostLockHandle); 10
  deleted outright (extension_runtime::Host + all 5 HostXxxCallback
  + 4 HostXxxRegistry other than PragmaRegistry). Retired
  `unsupported_runtime_error`, `convert_extension_extopts`, and
  three `log_*_registration` helpers.

**Net across the arc: −886 lines.** 41/41 lib tests still green
(was 44 pre-arc — 3 redundant tests deleted). Production compile
of ducklink-runtime has ZERO `impl extension_xxx::Host for
ExtensionStoreState` blocks — 14 test-only `impl
ExtensionStoreState` blocks remain, all `#[cfg(test)]` gated,
hosting the migrated bodies with pub(crate) inherent methods that
the tests call as `state.method(args)` instead of
`extension_xxx::Host::method(&mut state, args)`.

All that remains for the "retire the base wrapper" arc is
Phase 6.2.m — the multi-session mass consumer migration off
`extension_types::*` record types (`Duckvalue`, `Columndef`,
`Duckerror`, `Logicaltype`, `Colvec`, `Column`, `Resultset`).
Hundreds of consumer callsites across ducklink-host + ducklink-
runtime internals + native-extension/ducklink + external
extension consumers.

**Phase 6.2.l + 6.2.l' — Finish direct-continuation cleanups COMPLETE**

**Phase 6.2.l + 6.2.l' — Finish direct-continuation cleanups COMPLETE**
(1 session, 2026-09-01, ducklink `f727fb44`): closes out the
ducklink wit-bindgen wrapper retirement arc.

- **Phase 6.2.l** deletes the 27 commented-out
  `extension_xxx::add_to_linker(...)?` lines that had accumulated as
  attribution history in `add_extension_interfaces_to_linker` over
  Phase 6.2.h.2 through 6.2.h.7. All that survives is the wasi setup;
  migration history moves to git blame + this doc.
- **Phase 6.2.l'** retires the last per-world wit-bindgen wrapper,
  `duckdb_extension_storage_bindings`. It existed SOLELY because
  wit-bindgen emits one Rust enum per bindings module for the same
  WIT type — the storage world's `Duckvalue` was structurally
  identical to the base `extension_types::Duckvalue` but distinct as
  a Rust type, forcing a bridge (`storage_duckvalue_to_ext`) at
  every scan-filter marshal site. Replaced with plain Rust mirror
  structs on `crate::extension::storage_scan` — `ScanRequest`,
  `ScanFilter`, `CompareOp`, with `ScanFilter::value` typed as
  `extension_types::Duckvalue` directly so `storage_scan_open`
  marshals through the shared `duckvalue_to_value` with no bridge.

Consumer impact: zero. Every callsite still names types by the same
path (`ducklink_runtime::extension::storage_scan::*`); the mirrors
match field shape so construction unchanged. Net −93 lines. 44/44
lib tests still green. `ducklink-runtime` + `ducklink-host` compile
clean.

Only the base `duckdb_extension_bindings` wrapper remains. It
still supplies the workhorse types (`Duckvalue`, `Columndef`,
`Duckerror`, `Logicaltype`, `Colvec`, `Column`, ...),
`extension_runtime::Resultset`, and every interface Host trait. Its
dispatch surface (Host trait impls + `add_to_linker`) is dead from
the linker's perspective post 6.2.h — but the record types
underpin hundreds of consumer callsites, so retiring the base
wrapper is a separate multi-session scope. Ducklink-runtime's
wit-bindgen surface has otherwise collapsed from 16 wrappers to 1.

**Phase 6.2.k — Retire 6 remaining wit-bindgen wrappers COMPLETE**
(1 session, 2026-09-01, ducklink `e494893e`): post-6.2.j sweep
that retires the last SPI record/enum re-exports from ducklink-
runtime's public API. The types `IndexHit`, `CopyFromBindResult`,
`SecretKv`, `TableOpenResult`, `FilterOp`, `TableFilter`,
`FileInfo`, `LogEntry` used to re-export the wit-bindgen-
generated records from six per-world binding wrappers
(`duckdb_extension_index_bindings`,
`duckdb_extension_copy_bindings`,
`duckdb_extension_secret_bindings`,
`duckdb_extension_table_stream_bindings`,
`duckdb_extension_file_write_bindings`,
`duckdb_extension_log_storage_bindings`), keeping those wrappers
alive purely for type generation. Phase 6.2.k replaces each with
a plain Rust mirror struct on `crate::extension` — same field
names + types, wire-compatible with the WIT record shapes, so
`export_marshal` decoders build them directly from `Value`
payloads with no downstream lift/lower.

Zero external code change: `ducklink-host`'s 3 callsites still
reference `ducklink_runtime::extension::{IndexHit,TableFilter,
TableOpenResult}` by the same path; the mirror types have
identical field shape so trait-forwarding just works.
`native-extension/ducklink` maintains its own copies and is
unaffected. 44/44 lib tests still green; both `ducklink-runtime`
+ `ducklink-host` compile clean.

Two wrappers retained: `duckdb_extension_bindings` (base world —
provides `extension_types::{Duckvalue,Columndef,Duckerror,
Logicaltype,...}`, `extension_runtime::Resultset`, and every
host-import Host trait) and `duckdb_extension_storage_bindings`
(backs the `storage_scan` public API for components driving
pushdown scans). Retiring those requires migrating downstream
code off wit-bindgen for the base extension types themselves —
a separate scope.

**Phase 6.2.j — Ducklink wit-bindgen cleanup pass COMPLETE**
(1 session, 2026-09-01, ducklink `e0ffedd1`): post-migration
sweep after Phase 6.2.h/i wired every extension host-import and
guest-export through the wasmos bridges. Net diff **−720 lines**
across 4 files (134 insertions, 821 deletions). What retired:
- `ExtensionInstance`'s 16 lazy-build binding fields + their
  `fn xxx_bindings(&mut self)` helpers — dispatch no longer
  touches a typed wit-bindgen struct.
- 8 dead-converter blocks (~140 lines): `map_extension_trap`,
  `storage_types` mod, storage/index `duckvalue`/`logicaltype`/
  `columndef`/`duckerror` converters.
- 9 fully-unused per-world bindings wrapper modules — `files`,
  `storage_write`, `aggregate_incr`, `conn`, `index_write`,
  `settings`, `parser`, `optimizer`, `arrow_ext`. Their export
  types are now marshalled via `export_marshal` +
  `sync_export_bridge`, and no downstream crate imported them
  (the `native-extension/ducklink` mirror maintains its own
  copies).
- 3 test blocks that exercised the deleted converters +
  `convert_storage_extopts` + 5 unused `export_marshal`
  helpers (`lift_unit`, `string_list_to_value`,
  `compare_op_to_value`, `scan_filter_to_value`,
  `scan_request_to_value`).
- 15 `ctx` → `_ctx` renames, unused `HashMap` import, unused
  `mut mark_null`.

44/44 lib tests pass (was 47/47; the 3 deleted tests
exercised the removed converters). Seven per-world bindings
modules survive — each still contributes at least one type
re-export at `extension.rs`'s module boundary (`IndexHit`,
`CopyFromBindResult`, `SecretKv`, `TableOpenResult`/`FilterOp`,
`FileInfo`, `LogEntry`) or backs a public API (`storage_scan`).
Retire in the pass that migrates those consumers off
wit-bindgen record types.

**Phase 6.2.i — Guest-export migration COMPLETE: 68/68**
(2 extended sessions, 2026-08-31): full Option A guest-export
migration done. ZERO wit-bindgen `.call_XXX(...)` invocations
remain in ducklink-runtime's `extension.rs`. Every callsite
dispatches through `sync_export_bridge::call_export` with
wasmos Value marshalling. Session 2 (this update) built the
comprehensive `crate::export_marshal` module — full Duckvalue
(25 arms both directions), Logicaltype (25 arms), Columndef,
ScanRequest/ScanFilter/CompareOp, and finally Colvec + Column
(27 arms) — then bulk-migrated the remaining 56 callsites in
6 sub-slices grouped by dispatcher module:
copy-dispatch (6), storage-write CRUD (7 including
create_table), storage-dispatch (7 more), table-stream (4),
aggregate-incr (4), secret-dispatch (1), parser + optimizer
(2 — deprecated but still callable), plus the 5 Colvec-
carrying callback-dispatch methods (scalar_batch,
scalar_batch_col, aggregate, aggregate_col, cast) as the
final slice. `bindings: DuckdbExtension` field in
ExtensionInstance can retire in a follow-up cleanup —
nothing dispatches through it anymore; leaving alive so
downstream call sites can still reach type re-exports
(FileInfo, TableOpenResult, CopyFromBindResult, LogEntry,
IndexHit, FilterOp, TableFilter, ParseOutcome, etc.).

47/47 ducklink-runtime lib tests pass through the migrated
paths, including the Phase 6.2.h.8 end-to-end pintest_a
load test which now exercises the migrated call_load path.

Ducklink commit sequence: `d24bdef` (i.3), `57e02ac` (i.4),
`2022269` (i.5), `1440069` (i.6), `6b6f013` + `5448b88` +
`19ace0b` + `5b7c04e` (i.7 sub-slices).

**Phase 6.2.i — Guest-export migration arc, 12/68 migrated**
(1 extended session, 2026-08-31): first significant progress on
the Option A grand finale.
- **i.1** design brief covers the 68-callsite scope + phased
  plan.
- **i.2** lands
  `wasmos_runtime_wasmtime_v48::sync_export_bridge::call_export<S>`
  — sync companion of the resource-aware import bridge but in
  the reverse direction (dispatches guest exports from consumer
  Rust via wasmos Value marshalling).
- **i.3** migrates `call_load` — first callsite. Introduces
  shared helpers `duckerror_from_value` (Value::Variant →
  extension_types::Duckerror across 5 canonical arms) +
  `export_result_to_duckerror` (unpacks the single-element
  Vec<Value> a call_export returns when the method returns
  `result<T, duckerror>`).
- **i.4** migrates guest.{shutdown, reconfigure}.
- **i.5** migrates 4 simple-signature dispatches: conn-dispatch.
  on-connection-{opened,closed}, settings-dispatch.
  on-setting-set, log-storage-dispatch.write-log-entry (the last
  introduces the record-marshalling pattern with WIT canonical
  field names, e.g. `ts-micros` not `ts_micros`).
- **i.6** migrates 5 more: arrow-ext.call-arrow-{open,close}
  and index-dispatch.index-{create,build,drop} — retires the
  per-bindings-module Duckerror converters (e.g.
  `index_duckerror_to_ext`) since the wire duckerror is
  WIT-canonical and `duckerror_from_value` decodes directly.

`bindings: DuckdbExtension` field retained; 56 sites remain
on wit-bindgen (mostly Duckvalue-carrying dispatchers:
callback-dispatch, storage-write, copy, aggregate-incr,
index-write, files, table-stream). All 47 ducklink-runtime
lib tests still pass through migrated paths. Coordinated:
wasmos `5010d1d`, datalink `5b06098`, ducklink through
`1440069`.

**Phase 6.2.h.8 — E2E @5.0.0 load test + versioned interface
names** (1 session, 2026-08-31): first end-to-end proof that a
REAL @5.0.0 component loads cleanly through the wasmos-migrated
production flow. Loads `pintest_a.wasm` (imports
`duckdb:extension/{types, runtime, column-types}@5.0.0` —
Runtime is the multi-resource beast Phase 6.2.h.7 enabled)
through `load_component` end-to-end. Surfaced + fixed a real
bug: `install_wasmos_migrated_interfaces` was registering
interfaces UNVERSIONED (`duckdb:extension/xxx`) but guests
import `@5.0.0`-versioned; wasmtime's Linker matches verbatim,
so the missing version tag meant no wasmos handler fired
(surfaced as "resource implementation is missing" for Runtime's
resource types). Batch-fixed via sed across all 27 interface
strings. Also updated the pre-existing stale
`major_5_rejects_frozen_4_0_0_components` test — the @4.x
artifacts were rebuilt to @5.0.0 long ago, so the test was
asserting a state that no longer existed. Renamed +
rewritten as `major_5_accepts_post_rebuild_artifacts`. Full
lib-test suite green: **47/47 passing**. Ducklink `b1bf974`.

**Phase 6.2.h.7 — Runtime migrated; 27/27 complete** (1 session,
2026-08-31): FINAL interface migration under the Phase 6.2.h
consumer-migration arc. `duckdb:extension/runtime` (10 resource
types + `get-capability`'s 5-arm Resource-carrying variant) now
wires through `RuntimeHost::bridged()` via `install_host_call`.
Enabled by a new multi-resource classification on
`sync_bridge_resource`: `BridgeCtx` records `resource_name` per
mint in a `name_map` (encoded in `handle_id`'s high 32 bits) so
`lower_value` resolves the correct wasmtime discriminant per
`Value::Resource`. Every wit-bindgen `extension_xxx::add_to_linker`
call in `add_extension_interfaces_to_linker` is now commented out
with phase-attribution — **ducklink's entire extension SPI runs
through the wasmos abstraction in production**. Wasmos `e2b2422`,
ducklink `aae678a`, datalink `e86e981`.

**Phase 6.2.h.6 — 18 stateful interfaces migrated in one pass**
(1 session, 2026-08-31): jumps ducklink production coverage from
8/27 to 26/27 extension SPI interfaces on the wasmos-native
install path. Only `duckdb:extension/runtime` remains on
wit-bindgen (10 resource types including `get-capability`'s
multi-arm variant with 5 `Resource<T>` payloads — needs the
bridge's per-return-type discriminant classification, Phase
6.2.h.7). Ducklink `6d4c508`.

Enabled by a `StateSource` enum refactor on the wasmos-native
handler types: every state-touching XxxHost now holds
`state: StateSource` with two variants — `Shared(Arc<Mutex<>>)`
for the wasmos-adapter path + stateful integration tests, and
`FromCtx` for the consumer-migration bridge that pulls state
from `HostCallContext::consumer_state`. `StateHold::hold(ctx)`
resolves either variant into `&mut ExtensionStoreState` via
Deref+DerefMut, so every handler body reads unchanged
(`let mut g = self.state.hold(ctx)?;` replaces
`let mut g = self.state.lock().expect(...)`). Constructors
gain a `bridged()` sibling to `new(shared)`. One type per
interface, dual mode. `BridgedFileLockHost` (from Phase 6.2.h.5)
retired as redundant — superseded by
`FileLockHost::bridged()`.

Migrated in this session: config, logging, catalog, files,
storage, query, nested-exec, secret, settings, macro-ext,
types-ext, runtime-ext, coordinate-system, arrow-ext, parser,
optimizer, table-stream, log-storage. All 18 wit-bindgen
`extension_xxx::add_to_linker` calls removed from
`add_extension_interfaces_to_linker` with in-place phase-
attribution comments. 45/46 lib tests pass (sole pre-existing
failure unchanged).

**Phase 6.2.h.5 — Ctx-carried consumer state; FileLock migrated**
(1 session, 2026-08-31): closes the state-coherence gap that
deferred FileLock in Phase 6.2.h.4 Session 2. Adds
`HostCallContext::consumer_state<T: 'static>()` — typed slot on
the ctx (default `None` — backward-compatible) that the
resource-aware bridge populates per-call with `store.data_mut()`.
A bridged wasmos-native handler pulls `&mut S` (the store's
actual data) from ctx instead of holding its own `Arc<Mutex<...>>`
clone. On the ducklink side, new `BridgedFileLockHost` — stateless
sibling of `FileLockHost`, four methods (acquire-exclusive,
try-acquire-exclusive, `[method]lock-handle.release`, `[resource-
drop]lock-handle`) delegating to `state.acquire_exclusive_lock` /
`state.release_lock_handle` via `ctx.consumer_state::<
ExtensionStoreState>()`. `install_wasmos_migrated_interfaces`
now uses both bridges (stateless + resource-aware). 8/27
extension SPI interfaces on the wasmos path in production.
Wasmos `93320c8`, ducklink `962aaec`, datalink `279f674`.

**Phase 6.2.h.2 — Lifecycle wired in ducklink production**
(1 session, 2026-08-31): first interface swap under the Phase
6.2.h consumer-migration plan. Ducklink's
`load_component_with_dynlink` now calls
`install_wasmos_migrated_interfaces(engine, linker,
component)` after `base_linker(engine)`; the migrated set is
one interface for Session 2 —
`duckdb:extension/lifecycle` — routed to
`extension_wasmos::LifecycleHost` via the wasmos-native
`SyncHostCall` dispatch through the Phase 6.2.h.1
`sync_bridge`. The wit-bindgen
`extension_lifecycle::add_to_linker` call is REMOVED from
`add_extension_interfaces_to_linker` (registering it in both
places would collide — wasmtime rejects duplicate
registrations). Non-blocking for components that don't import
lifecycle: the bridge no-ops for that case, matching
`wire_host_imports` policy. Ducklink pins bumped (wasmos
`5802f73` → `8937810`, datalink `927148a` → `019a0a5`) so the
Session-2 bridge is on the wire. Full lib-test suite green
(45/46 passing; the sole pre-existing failure is a stale
`aba.wasm` @4.0.0 artifact that predates this arc).

**Phase 6.2.h.1 — Sync-bridge for consumer wasmtime linkers**
(1 session, 2026-08-31): closed the wasmos side of the third
outstanding item from Phase 6.2.d.2 — the shape of a
consumer-migration path that swaps individual ducklink
interfaces from wit-bindgen `add_to_linker` calls to
wasmos-native `SyncHostCall` dispatch. Added
`wasmos_runtime_wasmtime_v48::sync_bridge::install_stateless_
host_call<S>(engine, linker, component, iface, handler)` — a
sync `func_new`-based bridge for consumers whose wasmtime
engine is SYNC and whose store data type is their OWN (not
`AdapterHostState`), like ducklink's production loader. No
resources yet (Session-N follow-up); any Resource<T> at wire
time returns a clean error pointing at the resource-aware
bridge. 6 unit tests green on the marshaller. The bridge is
an intentional public wasmtime-type escape hatch, allowlisted
in the ADR-0029 §27 API-scan test with a documented ADR
reference. Design brief at
`docs/design/runtime-abstraction/phase-6-2-h-production-load-wiring.md`
covers architectural trade-offs (Options A/B/C), the resource-
marshalling challenge, and the Session-2 plan (swap Lifecycle
in ducklink production).

**Phase 6.2.g — Ducklink stateful integration test harness**
(1 session, 2026-08-31): closed the second outstanding item
from the Phase 6.2.d.2 closeout — the shared test fixture that
had blocked stateful integration tests on the wasmos-native
mirror. Extracted `NoopServices` + `test_state` from
`ducklink-runtime/src/extension.rs`'s private tests block into
`crate::extension_test_support` (`pub(crate)`, cfg(test)),
alongside new stateful helpers: `shared_test_state() ->
SharedExtensionState`, `StatefulStubShared` +
`StatefulStubCtx` (round-trips `Value::Resource` through an
internal `(store_id, handle_id) → rep` map — the ducklink
analog of the same pattern wasmos's `host_iface_resource.rs`
already used inside the api crate). Landed 5 new stateful
integration tests inside `extension_wasmos::tests`:
file-lock acquire+release, file-lock acquire+on_resource_drop,
file-lock idempotent drop-of-unknown-rep, scalar-callback
constructor+drop clears CallbackRegistry, parser-register
pushes to `pending_parsers`. Three new pub inspection
accessors on `ExtensionStoreState`
(`active_lock_handle_count`, `contains_lock_handle`,
`callback_registry_handle`, `pending_parser_count`) let the
tests assert on capture-buffer + registry state without
exposing the private fields. Coordinated rev-alignment landed
same day: datalink main (`927148a`) + ducklink main pull the
new wasmos rev `5802f73` carrying `HostCall::on_resource_drop`.

**Phase 6.2.f — Wasmos-side destructor-registration API**
(1 session, 2026-08-31): closed the sole outstanding gap from
the Phase 6.2.d.2 ducklink migration. Added
`HostCall::on_resource_drop(ctx, resource_name, rep) ->
RuntimeResult<()>` (default no-op) + sync sibling; the
`#[host_iface]` macro auto-routes any
`#[method("[resource-drop]xxx")]` fn to the new hook keyed on
resource name (unknown resources silently no-op); both v48 and
edge adapters' `.resource_async(...)` closures wire into it.
Backwards-compatible — pre-6.2.f impls compile unchanged.
Ducklink's Phase 6.2.d.2 drop handlers (LockHandle, 5
XxxCallback, 4 XxxRegistry) start firing without any
consumer-side change. Tests: 6 new drop-dispatch cases in
`runtime/api/tests/host_iface_resource.rs` (4 async + 2 sync)
covering per-resource routing, unknown-resource no-op,
call/drop routing isolation, and sync-sibling parity. Guest-
driven adapter-level end-to-end drop-fire coverage deferred to
the same stateful-integration fixture blocked out of Phase
6.2.d.2.

Four arcs landed since the marshalling-arc closure:

**Phase 6.9.a — tvm-wasm raw-path portability** (4 sessions,
2026-08-31): `tvm-wasm/crates/tvm-wasmtime/src/raw_linker_wasmos.rs`
lands alongside the existing wasmtime-native `raw_linker.rs` —
26 `CoreImportFn` structs mirroring `add_raw_imports*` +
`add_raw_shared*` aliases delegating to them (Session 2 finding:
the wasmos abstraction unified the two batches). Cross-instance
integration test proves shared-host semantics through the alias.
Consumer audit reclassified 17 call sites (13 wasmtime-native
tests + 5 benchmarks + 1 TvmBuilder site — none are raw-path
migration targets themselves). Phase 6.9.b head-to-head bench
lands as `benches/wasmos_overhead.rs`: **~700-900ns constant
per-call overhead on the wasmos path across all payload sizes**
(Arc<dyn> + Vec<CoreValue> boxing + tokio block_on +
SharedTvmHost::lock + Caller::get_export lookup). Perf-critical
hot loops stay on `raw_linker`; portable/cross-adapter code uses
`raw_linker_wasmos`. See `phase-6-9-tvm-wasm-recon.md` §Sessions
1-4 for detail + `tvm-wasm/docs/wasmos-overhead.md` for the
numbers table.

Two Phase 6.13 arcs also landed 2026-08-31 (CoreImportContext
extension for guest-exports-memory host imports + WAMR real
Instance access via TLS-guarded wamrx safe API); the raw-path
arc consumed them. See `project_runtime_abstraction_adr_0029`
memory for the compressed history.

Two arcs from the 2026-08-30 sprint:

**Phase 6.8 (a/b/c/d) — CM host lifting** (10 sessions, 2026-08-30):
`wasm-cm` gained a wasmos-backed provider (`hosts/wasmos`) that
delegates its ADR-014 `ComponentRuntime` trait to
`wasmos_runtime_api::Runtime`, plus a runtime-independent CM
host-imports crate (`hosts/wasmos-cm`) that replaces
`wasmtime::component::bindgen!` with `#[host_iface]` +
`WitBridge` derives across both `wasmcm:host/component-runtime`
(5 methods) and `wasmcm:host/core-engine` (33 methods).
Three-way differential parity harness (wasmtime-native vs
wasmcm-portable vs wasmos-backed) on CI — **16/16 M4 fixtures
agreed bit-exactly**.

**Phase 6.12 — WitBridgeCtx** (6 sessions, 2026-08-30):
Introduced `WitBridgeCtx` as the ctx-aware sibling / supertrait
of `WitBridge`, letting `Resource<T>` marshal transitively
inside variant payloads / record fields / container types. All
four derives (`WitEnum`/`WitRecord`/`WitVariant`/`WitFlags`)
emit both `WitBridge` and `WitBridgeCtx` forwarders; container
ctx impls (Option/Vec/tuples/Result/HashMap/BTreeMap) with
`T: WitBridgeCtx` bounds coexist with the WitBridge counterparts.
`#[host_iface]` classifier's `Custom`/`VecOfCustom`/`OptionCustom`
paths route through WitBridgeCtx (strict superset — every
WitBridge type satisfies via forwarder). All three CM-host
modeling gaps closed; WIT tuple wire shapes reshaped to real
Rust tuples.

## Executive summary

The wasmos runtime abstraction is **complete on the wasmos
side** — every WIT type shape a consumer needs has a
`wasmos-runtime-api` primitive AND a `#[host_iface]` /
`WitBridge` macro path that eliminates the marshalling
ceremony.

Three complete arcs form the current surface:

1. **Core execution** (Tier 1) — `Runtime` + `Instance` +
   `Value` + host imports + resources + capabilities +
   `ExportHandle` (lookup-once/call-many). The runtime-
   independent contract consumers program against.
2. **Ergonomics** (Tier 2) — `#[host_iface]` proc-macro + the
   `WitBridge` unified trait with blanket impls for every
   common Rust structural type and four derives (WitEnum,
   WitRecord, WitVariant, WitFlags) for consumer-defined WIT
   types. The marshalling arc closed 2026-08-30.
3. **Girder-shape** (Tier 3) — core-module direct-call +
   host-fn imports + shared-memory imports + composite check +
   migration guide + runnable example. Serves girder-runtime's
   TVM path.

`wasmos-runtime-api` + adapters (v48 + edge) + selector +
conformance + differential serve the full compile →
instantiate → invoke lifecycle. Proven end-to-end against a
real consumer workload (datalink-dynlink v0.2.0 via ducklink's
compose_dynlink_dlopen test) and mirrored in wasmos's own
conformance suite:

- **55 conformance checks** across both adapters
- **178 api-crate tests** covering the WitBridge trait,
  derives, host_iface integration
- **24 macro-crate unit tests** covering classifier +
  kebab-case conversions

All green on every push per the runtime-abstraction CI job.

Every remaining task is either (a) publish-related (blocked on
operator credentials), (b) consumer-side migration on peer-team
schedule, or (c) speculative (WAMR adapter for cross-runtime
validation).

## Consumer quickstart

```rust
use std::sync::Arc;
use wasmos_runtime_api::{
    host_iface, ExecutionContext, HostCallContext, HostImports, RuntimeConfig,
    RuntimeResult, WitEnum, WitRecord,
};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

#[derive(Debug, WitEnum)]
enum Loglevel { Debug, Info, Warn, Error }

#[derive(WitRecord)]
struct Logfield { key: String, level: Loglevel }

struct LoggingHost;
#[host_iface]
impl LoggingHost {
    async fn log(&self, _: &mut HostCallContext<'_>, f: Logfield) -> RuntimeResult<()> {
        println!("{}: {:?}", f.key, f.level);
        Ok(())
    }
}

# async fn demo(component: wasmos_runtime_api::CompiledComponent)
# -> wasmos_runtime_api::RuntimeResult<()> {
let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default())?;
let imports = HostImports::new().register("app:host/logging", Arc::new(LoggingHost));
let ctx = ExecutionContext::new().with_host_imports(imports);
let _instance = runtime.instantiate(&component, ctx).await?;
# Ok(()) }
```

No `wasmtime::` type in consumer code; the adapter picks up the
translation.

**Runnable form** at `runtime/api/examples/quickstart.rs` —
`cargo run -p wasmos-runtime-api --example quickstart` prints
dispatch results against a stub ctx (no adapter needed). CI-gated
so any drift between this snippet and what actually compiles
regresses on the same PR that broke it. For the full
adapter-plus-real-component path, see
`runtime/wasmtime/v48/examples/girder_shape.rs` (Phase 6.5.d).

## What's landed — three-tier view

### Tier 1: Core execution primitives

These form the runtime-independent contract. Consumers program
against these; adapters (wasmtime v48 / edge / future WAMR)
implement them.

| Primitive | Since | Purpose |
|---|---|---|
| `Runtime` trait (compile / instantiate / WASI env) | 1a-2b | Core execution contract |
| `CompiledComponent` / `CompiledModule` | 1a, 2a | Opaque compiled artefacts |
| `Instance` + `call_export` + `call_wasi_command` | 2b | Component invocation |
| `Instance::get_export` + `call_export_handle` + `ExportHandle` | post-6.7.e | Lookup-once/call-many; wasm-cm D1 provider pattern (ADR-014). Trait default fallback synthesises a name-carrying handle so pre-existing adapters don't break; v48 + edge override with real `wasmtime::component::Func` handles for the perf win. |
| `Value` enum (26 variants) | 1c, 4-preflight, 5.2, 5.3, 6.2.b | Portable canonical-ABI values |
| `Value::Resource` id-mediated indirection | 5.2 | Cross-store safe opaque handles |
| `Value::Bytes(Bytes)` | 6.2.b | Zero-copy byte-payload path |
| `ExecutionContext` + `WasiEnvironment` | 2b | Per-instance runtime config |
| `HostImports` + `HostCall` | 4-unblocker | Register host-provided WIT interfaces |
| `HostCallContext::new_host_resource` + `resource_rep` | 6.2.b.2, 6.2.b.3 | Mint / recover host-owned resource handles |
| Auto-registered resource types on HostImports | 6.2.b | Adapter handles resource TYPE declaration |
| `imported_instance_names()` | 6.1a | Component-metadata introspection |
| `RuntimeCapabilities` + `RuntimeMetadata` | 1a, 8a-e | Capability negotiation |
| `ResourceLimiter` enforcement (memory + table bounds) | 6.1 | Guest resource enforcement |
| Epoch interruption for execution deadlines | 6.2 | Long-running guest bound |
| Pooling allocator + profiling + cache | 8b-d | Advanced wasmtime knobs |
| `WasiEnvironment::with_stdout_capture` / `_stderr_capture` | 6.2.b.4 | Test-side output capture |
| Preview3-adjacent Val flavours (Map, Future, Stream, ErrorContext) | 5.3 | Zero unmodelled `Val` variants |

### Tier 2: Ergonomics layer

The macros + traits that let consumers write natural Rust
signatures instead of hand-marshalling `Vec<Value>`. Everything
here is optional — Tier 1 works without any of it — but for
non-trivial consumers it dramatically reduces per-method
boilerplate.

#### 2a. Trait + macros + classifier

| Primitive | Since | Purpose |
|---|---|---|
| `HostCallBuilder` + `method_handler!` macro | 6.4 | Per-method registration without a big `match` |
| `#[host_iface]` proc-macro | 6.6 | Generate `impl HostCall` from an inherent-impl block; dispatch by kebab-cased fn name + `#[method("...")]` override |
| `#[host_iface]` typed returns | 6.7.a | `RuntimeResult<T>` for T ∈ Tier-2b types — auto-wrap |
| `#[host_iface]` typed args | 6.7.b | Per-position lift from `Vec<Value>` with arity + variant-mismatch errors naming method/index |
| `#[host_iface]` one-level containers in the classifier | 6.7.c | Direct-classifier support for `Option<T>`, `Vec<u8>` (→ Bytes), `Vec<primitive>` (→ List) alongside the Tier-2b blanket path |
| `#[host_iface]` Custom fallback → `<T as WitBridge>::…` | 6.7.d.1 | Classifier's unknown-type case delegates to WitBridge (serde-per-field-bound pattern) |
| `HostResourceType` trait + `#[derive]` + `HostCallContext::new_typed_resource<T>` | 6.7.e | `Resource<T>` as `#[host_iface]` arg / return; ctx-mediated lift/lower |
| `WitBridge` unified trait + `WitEnum` / `WitRecord` / `WitVariant` / `WitFlags` marker supertraits | 6.7.d.2 | The base bridge (`from_value`/`to_value`); the four marker supertraits carry no methods, they're bounds consumers can use to accept only-enum / only-record / … shapes |

#### 2b. WitBridge coverage — Rust type → Value variant

The marshalling arc is closed as of 2026-08-30. Every common
Rust structural type has a `WitBridge` impl, either via a
blanket or via one of the four derives. Coverage table:

| Rust type | Value variant | Path | Since |
|---|---|---|---|
| `bool`, `i8`-`i64`, `u8`-`u64`, `f32`, `f64`, `char`, `String` | primitive `Value` variants | blanket | 6.7.d.2 |
| `Value` | identity | blanket | 6.7.d.2 |
| `()` | `Value::Unit` | blanket | post-6.7.e |
| `Option<T>` where `T: WitBridge` | `Value::Option` | blanket | 6.7.d.2.b |
| `Vec<T>` where `T: WitBridge` | `Value::List` | blanket | 6.7.d.2.b |
| `Bytes` | `Value::Bytes` | blanket | 6.7.d.2.b |
| `(A, B, …)` arities 2-6 | `Value::Tuple` | blanket | post-6.7.e |
| `Result<T, E>` | `Value::Result` (`Ok(None)`/`Err(None)` via `Value::Unit`) | blanket | post-6.7.e |
| `HashMap<K, V>` | `Value::Map` | blanket | post-6.7.e |
| `BTreeMap<K, V>` | `Value::Map` (sorted wire) | blanket | post-6.7.e |
| Rust unit-variant enum | `Value::Enum(String)` | `#[derive(WitEnum)]` | 6.7.d.1 |
| Rust named-field struct | `Value::Record` | `#[derive(WitRecord)]` | 6.7.d.2 |
| Rust payloaded-case enum | `Value::Variant` | `#[derive(WitVariant)]` | 6.7.d.3 |
| Rust all-bool-field struct | `Value::Flags(Vec<String>)` | `#[derive(WitFlags)]` | post-6.7.e |
| `Resource<T>` (via marker `T: HostResourceType`) | `Value::Resource` | ctx-mediated in `#[host_iface]` | 6.7.e |

Naming convention across all four derives: Rust
`PascalCase` variants → WIT `kebab-case`; Rust `snake_case`
fields → WIT `kebab-case`; per-variant/field override via a
family of `#[wit_variant("...")]` / `#[wit_field("...")]` /
`#[wit_case("...")]` / `#[wit_flag("...")]` attributes.

`Value` variants without a Rust structural counterpart — and
therefore without a blanket or derive — remain accessible via
manual `WitBridge` impl or `Vec<Value>` passthrough:
`FixedLengthList`, `ErrorContext`, `Future`, `Stream`. None
blocks a known consumer.

### Tier 3: Core-module + shared-memory surface (girder-shape)

These serve the girder-runtime TVM path (core Wasm modules with
shared memory, host-fn imports, and TypedFunc-shaped direct
calls). Distinct code path from the component-model tier.

| Primitive | Since | Purpose |
|---|---|---|
| `CoreValue` + `ModuleInstance::call_function` | 6.5 | Core-module TypedFunc-style direct call |
| `CoreImports` + `CoreImportFn` | 6.5.a | Core-module host-provided fn imports |
| `SharedMemoryImports` + `SharedMemory::read` / `::write` | 6.5.b | Shared-memory into core-module linker + host byte access |
| Shared memory via `SharedMemoryDescriptor` | 8e | wasm:threads primitives |
| Girder-shape composite conformance check | 6.5.c | Proves 6.5 + 6.5.a + 6.5.b compose in one instantiation |
| Girder migration guide | 6.5.c | `phase-6-5-girder-migration-guide.md` — wasmtime→wasmos primitive mapping |
| Runnable `girder_shape` example on v48 + edge | 6.5.d | Executable public-API surface check (CI-gated) |

## Architectural infrastructure

- **`wasmos-runtime-api`** — zero wasmtime dep; api_scan
  mechanically enforces the invariant.
- **`wasmos-runtime-api-macros`** — proc-macro companion for the
  Tier 2 derives + `#[host_iface]`. Zero wasmtime dep.
- **`wasmos-runtime-wasmtime-v48`** — LTS adapter (wasmtime
  48.0.1).
- **`wasmos-runtime-wasmtime-edge`** — edge adapter (currently
  pinned to v48 too; bumps first when wasmtime 49 ships).
- **`wasmos-runtime-select`** — feature-gated
  one-adapter-at-a-time selector.
- **`wasmos-runtime-conformance`** — **55 checks** across
  metadata, capabilities, compilation, instantiation,
  invocation, limits, shared-memory. Runs against every adapter.
- **`wasmos-runtime-differential`** — asserts LTS + edge agree
  check-by-check. Post-Session-5 landing (2026-08-30) also
  carries a `DiffMode::IntersectionOnly` mode for comparing
  adapters with deliberately different capability sets
  (wasmtime vs WAMR), where a `Skipped` outcome on either
  side is agreement-by-inapplicability rather than a
  disagreement. Gated behind a `wamr` cargo feature, the
  `tests/v48_vs_wamr.rs` integration test uses this mode
  to assert v48 + WAMR agree on every check they both ran
  (15 compared, 40 inapplicable-to-one-side, zero
  disagreements).
- **`wasmos-runtime-dep-check`** — CI enforcement of the
  runtime-abstraction dep graph + a parametric `no <runtime>
  type in a pub API` scan across every publish-candidate crate.
  The pub-API scanner is now adapter-agnostic
  (`api_scan::scan_pub_leaks(crate_src, &[&"wamr_rust_sdk"])`);
  the pre-existing `scan_pub_wasmtime_types` is a thin
  backward-compat wrapper. Enables per-adapter forbidden-prefix
  lists — the WAMR MVP flagged this as its one dep-check
  follow-up (Phase 6.11 recon).
- **`wasmos-runtime-cli`** — operator binary (`info` / `run` /
  `conform`).
- **`wasmos-runtime-perf`** — cross-adapter perf harness
  binary (`just perf-report`). Not published; internal
  diagnostic. Post-Phase-6.9 landing.
- **`wasmos-runtime-wamr`** — WAMR (Bytecode Alliance
  micro-runtime) adapter, first non-wasmtime adapter under
  ADR-0029 §7.1. **Sessions 1 + 2 + 3 + 4 + 5 landed**
  (2026-08-30) — see
  `phase-6-11-wamr-adapter-recon.md` for each session's
  scope. Session 5's cross-runtime differential surfaced +
  fixed 5 conformance-suite + adapter bugs the
  wasmtime-only inventory had missed. Session 4 landed
  shared-memory allocate + host-side read/write via a
  bootstrap-module pattern + wamrx's safe
  `Instance::get_memory` API — no unsafe, no FFI — and
  introduced a new well-known capability
  `WASMOS_SHARED_MEMORY_IMPORTS` for the wire-as-guest-
  import half (WAMR can't provide it — WAMR's C API has
  no `register_memory`; wasmtime adapters do).
  Session 1: `WamrRuntime` + `Runtime` trait impl where every
  capability-gated method returns `CapabilityUnavailable`;
  intersection capability set is `wasmos:async` only. Session
  2: real `wamrx` wiring (safe wasmi-labs bindings; NOT
  `wamr-rust-sdk` as the recon named — that crate isn't
  published) behind the off-by-default `wamr-sdk` cargo
  feature. With `wamr-sdk` on, the adapter compiles + runs
  real core-Wasm guests via a dedicated OS worker thread that
  owns the `wamrx::Engine` (because wamrx types are `!Send`);
  declares `wasm:core-wasm` + `wasm:reference-types` +
  `wasm:bulk-memory` alongside `wasmos:async`. Session 3:
  `CoreImports` binding via `wamrx::Linker::define_func` +
  wasmparser-driven per-import signature discovery +
  `Handle::block_on` async-to-sync bridge for the WAMR
  worker's import trampolines (multi-threaded tokio runtime
  required; see the ADAPTER_GUIDE "sync adapter behind
  async trait" section). Session 4 (shared memory) is
  BLOCKED on wamrx API surface — wamrx exposes no
  shared-memory create/lookup/read/write; see the recon.

## End-to-end verification

Four layers of proof:

1. **API-crate tests** — 178 pass, including the WitBridge
   derives (WitEnum + WitRecord + WitVariant + HostResourceType)
   and their `#[host_iface]` integration. Run under
   `cargo test -p wasmos-runtime-api`.
2. **Macro-crate unit tests** — 24 pass, including the
   classifier for return + arg shapes and the kebab-case
   conversions.
3. **Adapter conformance (55 checks)** — cargo-component
   fixture drives real guests through the abstraction; both
   adapters must pass. `just conform-runtime-abstraction`.
4. **Cross-repo integration** — datalink-dynlink-wasmos v0.1.0
   + ducklink's `compose_dynlink_dlopen` test drives a real
   dlopen guest end-to-end. `just conform-runtime-abstraction-e2e`.

## CI

**Wasmos side** — `.github/workflows/ci.yml` `runtime-abstraction`
job:

- builds the Phase 3b cargo-component fixture,
- runs both adapters' conformance suites,
- runs the differential harness,
- runs the girder-shape example on both adapters (Phase 6.5.d).

Runs on every push / PR. The general `test` job also runs
`cargo test --workspace` but skips fixture-backed checks; the
dedicated job catches fixture-only regressions.

**Wasm-cm side** (Phase 6.8.d, 2026-08-30) —
`.github/workflows/differential.yml` runs `cargo test -p
wasmcm-differential` on every push + PR, exercising the
three-way parity sweep (wasmtime-native oracle vs
wasmcm-portable vs wasmos-backed). Belt-and-suspenders shell
step guards against accidental `wasmos-backed` feature disable
by failing when the `full three-way agreed` count drops below 3.
Path deps to the sibling wasmos repo resolve via a co-checkout
step (prefers same-named branch, falls back to `main`) — dance
dissolves once wasmos publishes to crates.io.

## Consumer migration status

### Migrated

- **`datalink-contract`** (Phase 6.1b) — uses
  `CompiledComponent::imported_instance_names()`. `cargo tree |
  grep -c wasmtime` = 0.
- **`datalink-dynlink-wasmos` v0.1.0** (Phase 6.2.c) — full
  compose:dynlink/linker host machinery on wasmos-runtime-api.
  Ships on datalink main alongside `datalink-dynlink` v0.1.x
  (D2 coexistence). `cargo tree | grep -c wasmtime` = 0.
- **Ducklink's dlopen test path (`DynState`)** (Phase 6.2.d.1) —
  the `compose_dynlink_test_support::DynState` migrated via
  datalink-dynlink-wasmos.
- **`wasm-cm`** (Phase 6.8, 10 sessions across a/b/c/d) — D1
  wasmos-backed provider (`hosts/wasmos`) + runtime-independent
  CM host-imports crate (`hosts/wasmos-cm`) replacing
  `wasmtime::component::bindgen!` with `#[host_iface]` +
  WitBridge derives across both `wasmcm:host/*` interfaces.
  Three-way differential parity 16/16 fixtures agreed. CI on
  push + PR. Wire-compatible with bindgen!-hosted equivalents
  after Phase 6.12 Session 3d tuple polish. See
  `phase-6-8-wasm-cm-recon.md`, `hosts/wasmos-cm/README.md`,
  `hosts/wasmos-cm/MIGRATION.md`.
- **`tvm-wasm` raw path** (Phase 6.9.a, 4 sessions, 2026-08-31;
  extended by Phase 6.9.d Sessions 1 + 5, 2026-09-01) — new
  `tvm-wasmtime::raw_linker_wasmos` module lands alongside the
  existing wasmtime-native `raw_linker` (both paths coexist). 26
  handlers cover both concurrency models via the
  `TvmHostSource { Shared, PerActor }` enum + deref-through
  `TvmHostGuard` (Session 5). Public API:
  `add_raw_imports(imports, SharedTvmHost)` + `add_raw_shared`
  alias (shared model);
  `add_raw_imports_per_actor(imports)` (T=TvmHost) +
  `add_raw_imports_per_actor_projected::<T: AsMut<TvmHost>>()`
  (arbitrary store data — girder's `RawTvmState` shape). Also
  `TvmBuilder::for_wasmos()` finisher returning a `CoreImports`
  composite (Session 1). Cross-instance shared-host test + 2-test
  per-actor e2e suite green on the v48 adapter. Phase 6.9.b bench
  measured ~700-900ns constant per-call overhead on the shared
  wasmos path (Arc<dyn> vtable + Vec<CoreValue> boxing + tokio
  block_on + SharedTvmHost::lock + Caller::get_export); per-actor
  removes the SharedTvmHost lock. Perf-critical hot loops can
  stay on `raw_linker`; portable / cross-adapter code uses
  `raw_linker_wasmos`. The remaining ~570 wasmtime hits
  (`add_shared_to_linker`, `add_concurrent_to_linker`,
  imported-region setup, `RuntimeMemoryRegion<Store<T>>` impl) are
  tvm-wasm's own D2 in-place refactor scope — unblocked by
  Session 4's `CoreImportContext::consumer_state`. See
  `phase-6-9-tvm-wasm-recon.md` +
  `tvm-wasm/docs/wasmos-overhead.md`.

- **`girder-wasmtime` raw-tvm actors** (Phase 6.9.d Sessions 3 +
  6, 2026-09-01) — both actor variants install through the
  wasmos abstraction. `SharedRawTvmActorInstance::spawn` uses
  `raw_linker_wasmos::add_raw_shared(CoreImports::new(),
  store.data().tvm.clone())` +
  `wasmos_runtime_wasmtime_v48::core_import_bridge::
  install_core_imports`. `RawTvmActorInstance::spawn` uses the
  per-actor projected variant against `RawTvmState:
  AsMut<TvmHost>`. Retires girder-wasmtime's last two
  `tvm_wasmtime::add_raw_imports` / `add_raw_shared` (wit-bindgen)
  call sites. 48 girder-runtime integration tests green.

- **`sqlink-host` production wiring** (Phase 6.9.d Arc 1, 5
  sessions + fix, 2026-09-01) — production dispatch defaults to
  the wasmos install path (`--no-default-features` reverts to
  wit-bindgen). Second consumer after ducklink running wasmos in
  production. New `wasmos-runtime-wasmtime-v46` adapter (wasmtime
  46.0.1 pin, matches sqlink's async pin) + `async_bridge` module
  on v46 + v48. 150+ tests green under both flavors. See "Arc 1
  — Sqlink production wiring" above.

- **`sqlink-host` tvm:memory imports** (Phase 6.9 D2 Session 15a,
  2026-09-01, sqlink `474d4582`) — last downstream migration off
  `tvm_wasmtime::add_to_linker`. 8 sites migrated (2 production
  + main.rs + 6 tests). Ships a **local** `host/src/wasmos_tvm.rs`
  module (~630 lines) mirroring `tvm_wasmtime::wasmos_bindings`
  against sqlink's own tvm-wasm pin. The workaround is necessary
  because sqlink pins wasmtime 46.0.1 (for its
  component-model-async requirement) while tvm-wasm main is on
  wasmtime 48 — cross-major cargo resolution rejects tvm-wasm's
  own wasmos deps at that rev boundary. The local module uses
  fn-pointer extractors (monomorphised at construction against a
  concrete state type) instead of the generic
  `TvmManagerHost<T>` shape because the `#[host_iface]` MVP
  forbids generic impl blocks. **Cross-version-workaround pattern**
  future consumers on non-current tvm-wasm revs can copy — the
  wire interface is stable and the extractor discipline is 3
  structs + one install fn. `host/src/wasmos_tvm.rs` docstring
  fully documents the shape.
- **Ducklink's `ExtensionStoreState`** (Phase 6.2.d.2, 15
  sub-sessions, 2026-08-31) — full migration COMPLETE. Every
  wit-bindgen `impl <trait> for ExtensionStoreState` block in
  ducklink-runtime's extension SPI has a wasmos-native mirror
  in `crate::extension_wasmos`. 27 interfaces registered
  through `install_extension_imports_stateful(imports,
  state)`; ~175 handlers total, including:
  - 27 top-level interfaces (types, encoding, compression,
    files-reg, index, collation, lifecycle, parser, optimizer,
    settings, coordinate_system, storage, log_storage, query,
    config, logging, nested_exec, secret, macro_ext,
    types_ext, files, arrow_ext, table_stream, runtime_ext,
    catalog, file_lock, runtime).
  - Runtime interface's 27 methods across 11 sub-traits (main
    Host + MacroRegistry + 5 XxxCallback resources + 4
    XxxRegistry resources).
  - file_lock's 4 methods (acquire + try_acquire on the main
    trait; release + drop on HostLockHandle).

  Established the `SharedExtensionState = Arc<Mutex<
  ExtensionStoreState>>` pattern (Phase 6.2.d.2-c) for
  state-touching interfaces. Proved the WIT resource-method
  mangling override pattern
  (`#[method("[method]xxx-registry.register-...")]` /
  `#[method("[constructor]xxx-callback")]` /
  `#[method("[resource-drop]xxx-...")]`) at scale over 25
  handlers spanning Phase 6.2.d.2-p / -q / -n. Shared mirror
  types define the wasmos-native surface for every WIT record
  / variant / enum / flags the extension SPI uses
  (LogicalType 23-arm WitVariant, Funcarg, Funcopts,
  Funcflags, DecimalShape, Columndef, DetectionMode,
  Configerror, Loglevel, Logfield, ExecResult, SecretParam,
  ReplacementScan, CopyHandler, CastKind, CastSpec, MacroDef,
  CatalogLogicalType, NullHandling, Duckerror, Capability
  with 5 Resource<T> payloads via `#[wit_ctx]`, +
  Capabilitykind).

  Enabled by a coordinated rev-alignment step landed same day
  on datalink (`7582f1d`) + ducklink (`7a1fa9e9`) — all 7
  wasmos + datalink git-rev pins across the two repos unified.

  **Wasmos-side destructor gap CLOSED (Phase 6.2.f,
  2026-08-31).** The `[resource-drop]xxx` handlers that Phase
  6.2.d.2 registered are now live end-to-end.
  `HostCall::on_resource_drop(ctx, resource_name, rep)` +
  its sync sibling default no-op on the trait so pre-6.2.f
  impls compile unchanged. The `#[host_iface]` macro auto-
  routes `#[method("[resource-drop]xxx")]` fns to the new
  hook keyed on resource name; unknown resources on an
  interface silently no-op (matches the trait default). Both
  v48 and edge adapters' `.resource_async(...)` closures
  invoke `on_resource_drop` with a proper HostCallContext.
  Consumers keep the exact drop-handler shape they wrote for
  Phase 6.2.d.2 — no consumer-side changes needed on
  ducklink or elsewhere; the handlers just start firing.
  Tests: 6 new drop-dispatch tests in
  `runtime/api/tests/host_iface_resource.rs` (4 async + 2
  sync) covering scalar/table dispatch, unknown-resource
  no-op, call/drop routing isolation, and sync-sibling
  parity.

  **Stateful integration test harness LANDED (Phase 6.2.g,
  2026-08-31).** The `ExtensionStoreState` fixture lives at
  `ducklink-runtime/src/extension_test_support.rs`;
  `extension_wasmos::tests` carries the first 5 stateful
  integration tests (file-lock lifecycle × 3 + scalar-callback
  lifecycle + parser-register capture). Adding more per-
  interface tests is now a mechanical extension of the same
  pattern.

  15-session arc — commits: `b85c1426`, `28bdeab9`,
  `6751b736`, `d8f482d9`, `d11d9ab0`, `49710144`, `1bc91ff4`,
  `f0133993`, `11e4143b`, `3f3c4930`, `3ddfddcc`, `694ef654`,
  `6c836723`, `85e788c0`, `63d2973b`, `65dcbb05` on ducklink
  main. See `phase-6-2-d-2-recon.md` §Refresh 2026-08-31.

- **`sqlink-host`** (Phase 6.2.e, 6 sessions, 2026-08-31) —
  full migration COMPLETE. New `crate::wasmos_imports` module
  covers all 6 wit-bindgen Host interfaces (compression, dns,
  wal_frames, http, s3_base, extension_loader). Composite
  `install_sqlink_imports(imports, dns_policy, http_policy,
  s3_granted)` registers all six. Established the design-tier
  ladder for state capture:
    - Stateless (compression, wal_frames, extension_loader)
    - `Arc<Option<Policy>>` for read-only Clone-shaped policy
      fields (dns, http)
    - Copy field capture (s3_granted: bool for s3_base) —
      simplest possible
    - No `Arc<Mutex<State>>` wraps needed (unlike Phase 6.2.d.2's
      SharedExtensionState) because sqlink's ProviderState
      never mutates the relevant fields after construction.
  Additive alongside the existing wit-bindgen path; wiring the
  wasmos install path into sqlink's actual load flow is Phase
  6.2.e-b follow-up work. Coordination sidestep: only pulled
  wasmos-runtime-api (no datalink coupling, no wasmtime
  version force), so sqlink's 46.0.1 + component-model-async
  pin and its `d1e5984`/`9a150a4` datalink pins stayed intact
  — no rev-alignment needed for the whole arc. Commits:
  compression `981c878c`, dns `ba930b31`, wal_frames
  `e1cf2bea`, http `4ddc97c6`, s3_base `d62df513`,
  extension_loader `c612a4a7`.

### Migrated — additional peer-side landings (formerly "awaiting")

Docs-refresh 2026-09-02: these entries were mis-parked under
"Not migrated — awaiting consumer-team schedule" while their
own bodies (or a peer-side commit not yet propagated to this
doc) already flagged them as landed. Moved here for accuracy.
The full "Migrated" list above remains the primary index; these
lines are the reclassifier's audit trail.

- **Ducklink's `DotcmdState`** (Phase 6.2.d.3) — LANDED
  2026-08-31 on ducklink main (`0d04ae7b`). Single-interface
  migration (`duckdb:dotcmd/spi` with 2 methods: query, edit)
  via `crate::dotcmd_wasmos::SpiHost` +
  `install_spi_imports(imports, core, current_connection)`.
  Cleaner than ExtensionStoreState — DotcmdState's fields are
  already `Arc<Mutex<...>>`-shaped so the handler captures the
  two shared handles individually (no wrap-the-whole-state
  pattern needed). Additive alongside the existing wit-bindgen
  path. Behavior tests deferred to Phase 6.2.d.3-b pending a
  live `CoreExecution` fixture.
- **`tvm-wasm` D2 in-place rewrite** — LANDED 2026-09-01 as the
  14-session D2 arc (tvm-wasmtime commits `dc087a7` →
  `572c951`). Ends with all downstream consumers of
  `tvm_wasmtime::add_*_to_linker` migrated (ducklink + sqlink +
  girder, 3 tvm variants). Zero `add_*_to_linker` sites remain
  across the ecosystem. See `phase-6-9-tvm-wasm-recon.md`
  "Final tally" section for the session-by-session breakdown.
  D2 slice 4 (2026-09-02, tvm-wasm `572c951`) added typed
  per-actor variants of all 26 handlers +
  `add_raw_imports_per_actor_projected_typed<T>` entry point.

### Not migrated — unblocked, awaiting consumer-team schedule

- **`girder-runtime` — SIR + imported_tvm actor paths only.**
  The D1 wholesale-adoption arc (Phase 6.5.e Sessions A-F,
  2026-09-02) migrated every component-actor flavor (Turn /
  TurnWasi / Loop / Tvm / Control) end-to-end to the wasmos-
  native path — zero `wasmtime::component::bindgen!` blocks
  remain on the actor path. See "Recently landed" below for
  the full arc summary.

  The remaining wasmtime footprint (~110 `wasmtime::` refs in
  `girder-wasmtime/src/lib.rs`) is exclusively in SIR + raw-tvm
  + imported-tvm + shared_raw_tvm actor paths that use
  `Store<T>` + `wasmtime::Linker` directly. Their migration is
  a separate arc gated on wasmos-side design questions each
  path surfaces (SIR needs a core-module memory-sharing story
  wasmos doesn't model; imported_tvm needs an alternate
  memory-import primitive; raw-tvm variants already migrated
  at Phase 6.9.d Sessions 3 + 6 for host-import registration
  but still hold their own wasmtime store data). Non-blocking
  today.

### Not yet actively considered

- **`wasm-continuity`** (~79 wasmtime hits, 16 files) —
  Phase 0 inventory + recon landed at
  `inventory-wasm-continuity.md` +
  `phase-6-10-wasm-continuity-recon.md`. Distinctive twist:
  uses wasmtime's cooperative-preemption API
  (`PreemptibleRunner`, `UpdateDeadline::YieldCustom`) —
  the only peer-repo inventory to show advanced-runtime
  feature usage wasmos doesn't model. **D1 (bridge) chosen
  2026-08-30** over the recon's D3 recommendation:
  `-preemption-wasmtime` leaves a wasmtime API exposed
  which is exactly what ADR-0029 exists to eliminate.
  **Sessions 1 + 2 + 3 + 4 all LANDED** (2026-08-30) —
  D1 arc complete. Session 1: API surface +
  `WASMOS_COOPERATIVE_PREEMPTION` capability +
  conformance-check shape. Session 2: wasmtime v48 + edge
  adapter impls end-to-end. Session 3: three positive-path
  conformance checks + two new component fixtures — v48 +
  edge now at 59/59 (100% of the suite, 0 skipped).
  Session 4 (peer-side): the wasm-continuity team's
  `wasm-continuity-preemption-wasmos` crate landed
  alongside their existing `-preemption-wasmtime`.
  Consumers now pick per-workload: wasmtime-native for
  tightest coupling, wasmos-bridged for runtime-swappable
  substrate integration. See the recon's
  "Execution status" section for detail. The historical
  `wasmtime = "47"` pin has been bumped to `48.0.x` on the
  wasm-continuity side as part of the ecosystem-wide
  upgrade — no co-existence blocker remains.

## Known gaps

**None blocking any known consumer.**

Component-model consumers: every primitive
datalink-dynlink-wasmos needed is landed; every macro layer that
would reduce ducklink migration cost is landed. The Phase 6.2.b.3
bug class (round-trip parallel-map broken by per-lift handle_id
changes) has both a fix and standing coverage.

Core-module consumers (girder-shape): all three primitive gaps
that blocked girder migration closed at Phase 6.5.a-b, with a
composite conformance check + migration guide + runnable example
at Phase 6.5.c-d.

Nice-to-have (not blocking, no consumer asking):

- **Stdin capture** — analog of stdout capture (6.2.b.4). Some
  consumer flows may want to feed stdin bytes to guests
  programmatically.
- ~~**WitRecord nested containers**~~ — **not actually a gap**
  (verified 2026-09-02). WitRecord fields with deeply-nested
  containers (`Option<Vec<T>>`, `Vec<Option<T>>`, `Vec<Vec<T>>`)
  compose cleanly through the derive's field-by-field
  WitBridge delegation — the composition is entirely at the
  WitBridge trait level, not the derive-macro level.
  Companion test at
  `runtime/api/tests/wit_record_deeply_nested.rs`. Only
  restriction remaining: `#[host_iface]` classifier on
  argument shapes rejects nested containers directly on
  argument slots (a separate restriction, and a different
  code path).
- ~~**Sync `HostCall` variant**~~ — LANDED 2026-08-31. See
  "Recently landed" below.

## Non-wasmtime adapters

- **WAMR adapter** — LANDED 2026-08-30 as `wasmos-runtime-wamr`.
  See the crate entry under "Runtime crates" for the shape +
  `phase-6-11-wamr-adapter-recon.md` for the design + per-
  session execution notes. Execution surfaced four real recon
  corrections; the cross-runtime differential harness surfaced
  + fixed 5 conformance-suite / adapter bugs the wasmtime-only
  inventory had missed. Session 6 (polish) has no known work.
- **Browser adapter** — a browser adapter (compile to wasm +
  shim) would validate the abstraction at a very different
  runtime surface. Speculative — no recon yet.

### Cross-adapter performance snapshot (roadmap §D2 Slice 3)

`runtime/perf/` runs three focused workloads on every adapter
that supports core-Wasm, on top of the conformance-suite pass
timing. Numbers below are means from a local Apple Silicon
release build (`WASMOS_PERF_RUNS=5`, 2026-09-26); the actual
numbers are machine-dependent — treat the DIRECTIONAL ratios
as the load-bearing information.

| Workload | v48 (LTS) | edge | wamr | Ratio wamr/v48 |
|---|---|---|---|---|
| compute (5M i32.add loop) | ~4.5ms | ~4.5ms | ~45ms | ~10x |
| marshal (10K host→guest calls) | ~3.6ms | ~3.6ms | ~55ms | ~15x |
| startup (10 instantiate+call+drop) | ~0.07ms | ~0.07ms | ~0.9ms | ~13x |

Reading the table:

- **Compute-heavy** — v48 (cranelift) and edge (cranelift) are
  effectively tied; both JIT the hot loop to native. WAMR's
  interpreter runs the same loop ~10x slower — this is the
  interpret-vs-JIT dispatch cost on pure arithmetic, no memory
  or host boundary crossings.
- **Marshal-heavy** — same ~10-15x gap. Per-call cost on WAMR is
  dominated by the C-level `wasm_runtime_call_wasm_a` setup, not
  the trivial i32.add body. Consumers with tight host↔guest
  chatter pay outsized cost on WAMR.
- **Startup-cost** — ~13x gap on instance-lifecycle work. The
  wasmtime adapters amortise LinkerBuilder / linker wiring; WAMR
  parses + wires each instance fresh. For workloads that reuse
  one instance across many calls, this cost is a one-time hit
  (WAMR still wins on binary size + boot-latency in situations
  where instance-count = 1).

**wamr-cm** appears in the perf table as `n/a` on all three core-
Wasm workloads: it's Component-Model only. The CM-shaped mirror
(D2 Slice 2b, 2026-09-26) adds three component-shaped workloads
(`compute-cm`, `marshal-cm`, `startup-cm`) that wamr-cm CAN run:

| Workload | v48 (LTS) | edge | wamr-cm | Winner |
|---|---|---|---|---|
| compute-cm | ~5.2ms | ~4.6ms | ~46ms | edge (wamr-cm ~9x slower) |
| marshal-cm | ~12.3ms | ~10.4ms | ~65ms | edge (wamr-cm ~6x slower) |
| startup-cm | ~0.82ms | ~0.83ms | ~0.33ms | **wamr-cm (~2.5x faster)** |

`startup-cm` is the interesting finding: wamr-cm's per-instance
setup for component-model workloads is materially faster than
either wasmtime adapter. wasmtime's LinkerBuilder machinery
amortises across many instances but pays a hefty fixed cost
per-instance; wamr-cm's simpler wamrx-based instance construction
wins when the workload creates many short-lived instances. The
compute + marshal costs are dominated by wamr's interpreter loop
+ per-call marshalling and are the expected ~5-10x slower.

**How to run:**

```bash
# LTS + edge only (fast, no C toolchain):
cargo run --release -p wasmos-runtime-perf

# + WAMR core-Wasm (needs scripts/wamr-env.sh sourced):
source scripts/wamr-env.sh
cargo run --release -p wasmos-runtime-perf --features wamr

# + WAMR-CM (same toolchain gate; wamr-cm now shows real numbers
# on the `-cm` workload variants added by D2 Slice 2b):
cargo run --release -p wasmos-runtime-perf --features wamr-cm
```

The output includes a "Winners (smallest mean per workload)"
line naming the best adapter for each shape and the runner-up's
%-delta — the same guidance a consumer-adapter-choice section
in a downstream README would land on.

## Publishing

Six publish-candidate crates are prep-complete for crates.io
(license, repository, keywords, categories, rust-version, publish
flag on). `cargo publish -p wasmos-runtime-api --dry-run`
succeeds. Actual publish waits on operator credentials + namespace
ownership resolution.

Publish order (dep-driven; see `publish-to-crates-io.md` for
detail):

1. `wasmos-runtime-api-macros` — leaf, syn/quote/proc-macro2
   only.
2. `wasmos-runtime-api` — depends on `-api-macros` for the
   `#[host_iface]` + `WitEnum` / `WitRecord` / `WitVariant` /
   `HostResourceType` re-exports.
3. `wasmos-runtime-conformance` — depends on `-api`.
4. `wasmos-runtime-wasmtime-v48` — depends on `-api`.
5. `wasmos-runtime-wasmtime-edge` — depends on `-api`.
6. `wasmos-runtime-select` — depends on `-api` +
   `-wasmtime-{v48,edge}`.

Optional 7: `wasmos-runtime-differential` (test-crate; publishing
is a low-value convenience).

## The three coordination breaks + the mitigation

The Phase 6 workstream hit the same class of bug three times:
divergent git-rev pins between wasmos and consumers resolving to
different `wasmos-runtime-api` crate identities in the same dep
graph.

- **Phase 6.1b `[patch]` cascade** — silently broke wasmos main
  until surfaced during Phase 6.2.b work.
- **Phase 6.2.b.2 dep mismatch** — datalink-contract vs ducklink
  git-dep revs diverged.
- **Phase 6.2.d.1 dep mismatch** — datalink-dynlink-wasmos vs
  ducklink-host git-dep revs diverged.

**Root cause:** git-dep-with-rev-pin is fragile across a
multi-repo graph. Two consumers pinning different revs to the
same underlying crate get two crate identities — types don't
unify.

**Long-term fix:** publish `wasmos-runtime-api` to crates.io.
Consumers switch from `git = "...", rev = "..."` to
`version = "0.1"`. Cargo's version resolver ensures a single
crate identity. Prep done; publish is one command.

**Short-term mitigation:** `cargo check --workspace` on wasmos
MUST follow any migration touching the `[patch]` block target.
Documented in the ADR discipline note.

## Recipes

- `just conform-runtime-abstraction` — build fixture + local
  conformance + differential.
- `just conform-runtime-abstraction-e2e` — cross-repo end-to-end
  (needs sibling checkouts of ducklink +
  webassembly-component-orchestration).
- `just conform-runtime-abstraction-all` — the load-bearing
  recipe; workspace check + local conformance + e2e.
- `just girder-shape-example` — runnable composite girder-shape
  example on both LTS + edge adapters (Phase 6.5.d).
- `just publish-check` — dev-time pre-publish sanity: `cargo
  package --no-verify` on the leaf crate + metadata scan on the
  other 5 publish-candidate crates. Catches missing publish
  fields + accidental `publish = false` before the operator's
  actual `cargo publish`.
- `just quickstart-example` — adapter-free consumer quickstart
  (mirrors this doc's snippet); regresses on drift.
- `just doc` — rustdoc for the 7 ADR-0029 runtime crates with
  the workspace `broken_intra_doc_links = "deny"` gate. Catches
  `[SomeType]` intra-doc links that silently rot.
- `just doc-open` — same, then opens the api crate's rustdoc
  index in the local browser.
- `just doc-md-check` — markdown link-check for the
  runtime-abstraction design docs + ADR-0029. Verifies every
  inline `[text]` `(path.md)` reference resolves to a real
  file. CI-gated.
- `just perf-report` — cross-adapter perf harness. Runs the
  conformance suite through both wasmtime adapters N times
  (default 5, override via `WASMOS_PERF_RUNS`), prints
  mean/min/max + LTS-vs-edge delta + per-module comparison.
  Release build; ~10-20s per run × N × 2 adapters. Not
  CI-gated; manual trigger before merging changes touching
  marshalling / WitBridge / import machinery.
- `cargo run --release -p wasmos-runtime-perf --features wamr`
  — same harness with the WAMR adapter added as a third row.
  Reports a WAMR-vs-v48 cross-runtime comparison section
  (both a total-time note that flags the partial-capability
  caveat, and a per-module table restricted to modules WAMR
  actually ran). Adds ~30s of WAMR C-library build time on
  the first build. Manual trigger; typically after a change
  to the WAMR adapter or to the `CoreImports` / `SharedMemory`
  path that affects both adapter families.

## Ready-to-execute next sessions

Grouped by category. Within each, ordered by bounded-ness first.

### Blocked on operator

- **Publish the runtime crates to crates.io** — six
  `cargo publish -p ...` commands in dep order (see
  `publish-to-crates-io.md`). Requires operator credentials +
  namespace-ownership decision. Unblocks version-pinning for
  every consumer. Dev + CI gates all in place
  (`publish-check`, `quickstart-example`, `doc`, `doc-md-check`).

### Consumer-side migrations (peer-team schedules)

Every migration below has a landed recon + concrete plan; each
runs on its respective team's schedule. Zero wasmos-side work
remaining for any of them.

- **Ducklink Phases 6.2.d.2 + 6.2.d.3 + 6.2.e** — LANDED
  2026-08-31 on ducklink + sqlink main. Reclassified to
  migrated; the whole Phase 6.2 arc is architecturally
  complete through 6.2.o (wit-bindgen wrapper deleted at
  ducklink `ae0e8914`). Entry retained here for one refresh
  cycle so readers who bookmarked this section see the
  redirect. See `phase-6-2-d-2-recon.md` §Refresh + the
  "Migrated" list above (ExtensionStoreState, DotcmdState,
  sqlink-host Phase 6.2.e rows) for the current status.
- **Girder D1 wholesale-adoption arc (Phase 6.5.e A-F)** —
  LANDED 2026-09-02 (7 girder-side sessions + supporting
  wasmos primitive work). Reclassified to migrated; entry
  retained here for one refresh cycle. Every component-actor
  flavor (Turn / TurnWasi / Loop / Tvm / Control) runs on the
  wasmos-native `Runtime::instantiate` +
  `Instance::call_export` path; all four `bindgen!` blocks
  retired. See "Recently landed" below for the arc summary.
- **tvm-wasm D2 in-place rewrite** — LANDED 2026-09-01 (see
  "Recently landed"). Reclassified to migrated; entry retained
  here for one refresh cycle as a breadcrumb.
- **wasm-cm D1 wasmos-backed provider** — LANDED 2026-08-30
  (Phase 6.8.a-d, 10 sessions, all peer-side). Reclassified to
  migrated; entry retained here for one refresh cycle so
  readers who bookmarked this section see the redirect. See
  `phase-6-8-wasm-cm-recon.md` for the execution detail and the
  "Migrated" list below (Phase 6.8 row) for the current status.
- **wasm-continuity** — team picked **D1 (bridge)** on
  2026-08-30. **Full D1 arc LANDED same day** — Sessions
  1-3 on the wasmos side + Session 4 (peer-side
  `wasm-continuity-preemption-wasmos` crate) all shipped.
  See `phase-6-10-wasm-continuity-recon.md` "Execution
  status" section for detail.

### Session-sized wasmos pickups (no blockers)

- **Runtime metadata additions** — e.g.
  `Runtime::supported_wit_shapes()`, `RuntimeMetadata::features()`.
  Additive; no concrete driver yet.
- **Optional WitBridge shapes** — `ErrorContext`, `Future`,
  `Stream`. Manual `impl WitBridge` today; land blankets if / when
  a workload asks (recon discipline: don't speculate).
  `FixedLengthList` landed 2026-09-02 (see "Recently landed").
- **Host-imports typed adapter wiring (slice 4 of the typed-args
  arc)** — teach v48 `async_bridge` / `sync_bridge` to route
  directly to typed handlers, skipping the `Vec<Value>` build
  entirely. Mirror of what CoreImports slice 2 (d3fd84d7) did.
  Waits on a wasi-heavy workload that pushes the sync host-call
  path.
- **Async-fiber cost investigation** — Session 8 bench + D2 slice 4
  bench identified wasmtime's per-host-call fiber suspension in
  async-support engines as the residual 3-20× wasmos-vs-wasmtime-
  native gap. Would need v48-adapter-side design (route sync-only
  handlers through a non-fiber path). Speculative until a
  consumer surfaces a concrete need.

### Recently landed (this arc)

Compressed history — full detail lives in the recon docs
referenced by each bullet.

- **Girder D1 wholesale-adoption arc — Phase 6.5.e A-F**
  (7 girder-side sessions + 5 wasmos primitives, 2026-09-02) —
  every component-actor flavor (Turn / TurnWasi / Loop / Tvm /
  Control) migrated end-to-end off `wasmtime::component::
  bindgen!` onto the wasmos-native path. All four bindgen
  blocks retired; girder-runtime and girder-wasmtime hold
  zero component-actor bindgen output. Wasmos-side primitives
  landed to unblock the arc (each was a real gap identified by
  the migration):
  - **Session A** (wasmos `74f8541d`):
    `ExecutionContext::consumer_state` slot on the api layer +
    plumbing through v48 + edge `AdapterHostState`. Lets a
    wasmos-native handler pull `&mut T` via
    `ctx.consumer_state::<T>()` — matches the sqlink-pattern
    external-Linker flow so `#[host_iface]` handlers work
    unchanged across both install paths.
  - **Session B** (wasmos `85b38e67`): `EpochCallback` +
    engine-wide ticker + `RuntimeConfig::epoch_tick_period`.
    Fills the middle between wasm-continuity's cooperative
    preemption and the one-shot `execution_deadline` timer —
    periodic callback-with-decision inspecting consumer state.
    Motivating workload: girder's per-turn fairness reduction
    model (§7.4/§8.4).
  - **Session C** (wasmos `991b57ae`): edge adapter mirror of
    Session B.
  - **Session D-support** (wasmos `58a9b648`): v48
    `RuntimeError::Internal` wrapper now uses `format!("{:#}")`
    to preserve the anyhow-style source chain, so
    epoch-deadline-callback trap messages survive the wasmos
    error wrapping.
  - **Session F+ follow-up** (wasmos `fa017ef8`): first-class
    `Instance::memory_limit_tripped()` signal on api + v48 +
    edge. Consumers read the flag after a `call_export`
    returns Err — replaces girder's earlier fragile rust_oom
    backtrace pattern-match with a language-agnostic signal.
  Girder-side commits (chronological): `b58d962` (Session 1
  host-imports for `girder:host/ctl`) → `3e06949` (Session 2
  host-imports for `girder:actor/host` — turn/loop/tvm
  atomically via bindgen `with:` clause sharing) → `c68657b`
  (Session 4 ControlActorInstance guest-side + `bind_control`
  retired) → `ad1c313` (Session D TurnActorInstance +
  TvmTurnActorInstance skeleton wasmos-native) → `6105a0c`
  (Session E LoopActorInstance + TvmTurnActorInstance) →
  `5e6ddff` (Session F bindgen retirement + wit_message
  retarget onto mirror Message) → `fbcabf5` (follow-ups —
  HostState wasi cleanup + two-cache collapse + first-class
  memory-limit signal consumption). tvm-wasm side: `a8a10e6`
  (RuntimeConfig::epoch_tick_period field addition).
  End state: 82 girder tests green, zero component-actor
  bindgen output, memory-exhaustion classification works for
  all guest languages (not just Rust).

- **D2 typed-args arc + polish pass** (7 sessions across 2 repos,
  2026-09-01 / 2026-09-02) — closed the largest remaining wasmos-
  vs-wasmtime-native dispatch gaps identified at the Session 8
  bench (`tvm-wasm/benches/wasmos_overhead.rs`). Landed as
  layered slices:
  - **Slice 1** (wasmos `50ee5d4e`) — `CoreImports::register_typed`
    + `TypedCoreImportFn`, `TypedCoreArgs`, `TypedCoreRet` on
    `runtime/api`. i32/i64/f32/f64/`()`/tuples arity 2-6.
  - **Slice 2** (wasmos `d3fd84d7`) — v48 `core_import_bridge` +
    edge `runtime.rs` wired the typed path through
    `linker.func_new` (sync), skipping `Vec<CoreValue>` boxing +
    `Pin<Box<Future>>` construction the dynamic path carries.
  - **Slice 3 host-imports** (wasmos `4361c45e`) —
    `SyncHostCallBuilder::method_typed` + `TypedHostArgs` /
    `TypedHostRet` (bool/i8-i64/u8-u64/f32-f64/char/String/Bytes/
    `()`/`Option<T>`/tuples 2-6) +
    `SyncTypedMethodHandler` + `SyncTypedMethodEntry`.
  - **Slice 4 consumer** (tvm-wasm `572c951`) — typed variants of
    all 26 `raw_linker_wasmos` handlers +
    `add_raw_imports_per_actor_projected_typed<T>` entry + 4-way
    bench. Delta on per-actor path: 4-63% faster on 8/10
    workloads; two very-short-body cases regress under async-
    support engine (fiber cost dominates). Assessed
    `raw_linker.rs` deletion → **KEEP** (async-fiber gap
    fundamental, outside wasmos scope).
  - **Polish** (wasmos `c96aab43` + `05496079` + `b2401d1d`,
    2026-09-02):
    - Async `HostCallBuilder::method_typed` +
      `typed_method_handler!` macro + `AsyncTypedMethodEntry`.
    - `WitBridge` / `WitBridgeCtx` for `[T; N]` against
      `Value::FixedLengthList` (WIT `list<T, N>` grammar).
    - `BuiltSyncHostCall` + `BuiltHostCall` unknown-method
      diagnostic lists BOTH untyped + typed registrations.
    - v46 `core_import_bridge` + `core_import_ctx` (verbatim
      port of v48; unblocks any future v46 CoreImports
      consumer).
  Test coverage: 40+ new tests across api + v46 + v48 + tvm-wasm;
  full sweep green.
- **Phase 6.9.d — Girder consumer pickup + per-actor gap
  closure** (6 sessions across 3 repos, 2026-09-01) —
  `TvmBuilder::for_wasmos()` (tvm-wasm `dc087a7`) +
  `core_import_bridge` module on v48 (wasmos `33d222cc`) +
  `SharedRawTvmActorInstance` migration (girder `2b60576`) +
  `CoreImportContext::consumer_state` slot (wasmos `aad7b75c`)
  + `TvmHostSource { Shared, PerActor }` enum on
  `raw_linker_wasmos` with `add_raw_imports_per_actor_projected
  ::<T>` entry (tvm-wasm `719c823` + `ae5501f`) +
  `RawTvmActorInstance` migration (girder `9f10148` + revert
  `d744973`). Both girder raw-tvm variants now on wasmos.
  Consumer count 2 → 3 (ducklink + sqlink + girder).
- **Arc 1 — Sqlink production wiring** (5 sessions + fix,
  2026-09-01) — new `wasmos-runtime-wasmtime-v46` adapter
  (wasmtime 46.0.1 pin) + `async_bridge` module on v46 + v48 +
  sqlink production dispatch defaulted to wasmos install path.
  See "Recent completions" above.
- **Ducklink Phase 6.2.o — wit-bindgen wrapper deletion**
  (1 session, 2026-09-01, ducklink `ae0e8914`) — the
  `duckdb_extension_bindings` wrapper DELETED entirely. −630
  lines net. Ducklink Phase 6.2 arc architecturally complete.
- **Phase 6.9.a — tvm-wasm raw-path portability** (4 sessions,
  2026-08-31) — `tvm-wasmtime::raw_linker_wasmos` module with
  all 26 handlers + `add_raw_shared*` aliases; cross-instance
  shared-host test; Phase 6.9.b bench measured ~700-900ns
  constant overhead per call. See
  `phase-6-9-tvm-wasm-recon.md` §Sessions 1-4 +
  `tvm-wasm/docs/wasmos-overhead.md`.
- **`SyncHostCall` sibling** (1 session, 2026-08-31) — new
  sync trait pair `SyncHostCall` + `SyncMethodHandler` +
  `sync_method_handler!` macro + `SyncHostCallBuilder` +
  `HostImports::register_sync` in `runtime/api`. Consumers
  whose Host impls are naturally sync (ducklink's shape) write
  `impl SyncHostCall` instead of `async fn call { sync_body }`;
  registration wraps in `SyncHostCallAdapter` so the adapter
  surface (v48 / edge / WAMR) is unchanged. Sync body runs on
  the poll thread — no tokio bridging (test verifies caller
  thread id). 6-test companion suite covers dispatch, unknown-
  method error, silent-override, register_sync integration,
  async+sync coexistence in one `HostImports`, and the
  poll-thread contract.
- **`#[host_iface(sync)]` attribute variant** (same-session
  follow-on, 2026-08-31) — the `#[host_iface]` macro gains
  a `sync` mode: `#[host_iface(sync)]` emits `impl SyncHostCall`
  (no `#[async_trait]`, no `.await` in dispatch) instead of
  `impl HostCall`. Same classifier + arg-lifting + auto-
  kebab-case + `#[method("...")]` override support as the
  async variant. Wrong-flavour fns carrying `#[method]` now
  error with a mode-aware message. Consumer surface: swap
  the attribute, drop the `async` keyword on each fn, keep
  everything else. 6-test integration suite at
  `runtime/api/tests/host_iface_sync.rs`.
- **Phase 6.13 — CoreImportContext + register_static + WAMR
  Instance access** (4 sessions, 2026-08-31) —
  `CoreImportCtxImpl` + `with_guest_memory{_mut}` zero-copy
  variants + `CoreImports::register_static<F>` monomorphized
  dispatch + WAMR real Instance access via TLS + wamrx safe
  Memory API. Prereqs for Phase 6.9.a; landed in the same
  merge arc. See `project_runtime_abstraction_adr_0029` memory.
- **Phase 6.12 — `WitBridgeCtx`** (6 sessions, 2026-08-30) —
  ctx-aware sibling of `WitBridge` (Sessions 1-2), consumer-
  side sibling shapes on wasm-cm (Session 3), trait-hierarchy
  restructure removing the blanket in favor of explicit
  forwarders (Session 3b), consumer merge + classifier extension
  (Session 3c), WIT tuple wire-shape polish (Session 3d).
  Resource<T> now marshals transitively inside variant
  payloads / record fields / Option / Vec / tuple / Result /
  HashMap / BTreeMap. All three CM-host modeling gaps closed
  + wire-compatible with bindgen!-hosted equivalents. See
  `phase-6-8-wasm-cm-recon.md` §"Wasmos-side follow-ups" #3.
- **Phase 6.8 — wasm-cm CM host lifting** (10 sessions,
  2026-08-30) — 6.8.a wasmos-backed provider skeleton
  (`hosts/wasmos`, 3 sessions), 6.8.b CM host bindgen!
  replacement (`hosts/wasmos-cm`, 4 sessions), 6.8.c three-way
  differential harness (2 sessions), 6.8.d CI integration
  (1 session, fresh workflow — wasm-cm previously had no CI).
  Two coordinated wasmos-side macro extensions along the way:
  `Vec<T: WitBridge>` + `Option<T: WitBridge>` /
  `Option<Resource<T>>` in `#[host_iface]`. See
  `phase-6-8-wasm-cm-recon.md`.
- **WAMR adapter** (Sessions 1-5, 2026-08-30) — first
  non-wasmtime adapter under ADR-0029 §7.1. See
  `phase-6-11-wamr-adapter-recon.md`.
- **Cross-adapter differential + intersection-only mode**
  (2026-08-30) — `DiffMode::IntersectionOnly` +
  `tests/v48_vs_wamr.rs`. Surfaced 5 conformance-suite/adapter
  bugs.
- **Cross-adapter perf harness** — LANDED as `just
  perf-report`; extended 2026-08-30 with a `wamr` feature +
  cross-runtime WAMR-vs-v48 delta section. See Recipes.
- **dep-check pub-API scanner generalisation** (2026-08-30) —
  parametric `scan_pub_leaks(crate_src, forbidden_prefixes)`
  in `runtime/dep-check/src/api_scan.rs`.
- **`ADAPTER_GUIDE.md` sync-adapter + partial-capability
  sections** — WAMR-recon follow-ups.
- **Every peer-repo recon** — ducklink, wasm-cm, tvm-wasm,
  wasm-continuity, WAMR. See related-docs list below.

## Session-boundary hygiene

Any session extending this workstream must:

1. **Read this doc first** before starting.
2. **Verify current wasmos main + peer repo main tips** —
   commits land quickly; the SHAs here go stale.
3. **After any wasmos-side change that could cascade via
   `[patch]`:** `cargo check --workspace` on wasmos AND `just
   conform-runtime-abstraction` AND (if sibling checkouts
   present) `just conform-runtime-abstraction-e2e`.
4. **When a new abstraction primitive lands:** bump
   datalink-dynlink-wasmos's wasmos rev, push, then bump
   ducklink's revs, push. Skipping any of these creates the
   divergent-rev bug class.

## Related docs

- `coordination-messages/` — drafted messages to each peer-repo
  team + the operator, ready-to-send once you're ready to
  coordinate the migration handoffs + crates.io publish.
- `ADR-0029-runtime-abstraction-wasmtime-versioning.md` — the
  authoritative design + phase log.
- `phase-6-1-component-metadata-introspection.md` — 6.1a design.
- `phase-6-2-datalink-dynlink-disposition.md` — Phase 6.2
  disposition.
- `phase-6-2-b-2-fresh-host-resource.md` — 6.2.b.2 design +
  F1 pick.
- `phase-6-2-d-ducklink-migration.md` — original ducklink
  migration scoping.
- `phase-6-2-d-2-recon.md` — ducklink `ExtensionStoreState`
  per-interface migration mapping.
- `phase-6-8-wasm-cm-recon.md` — wasm-cm migration recon:
  the ADR-014 provider-taxonomy question (bridge vs merge vs
  coexist) + per-crate mapping under D1.
- `phase-6-9-tvm-wasm-recon.md` — tvm-wasm migration recon:
  the wasmtime-shaped-public-API question + perf concern on
  the `raw_linker.rs` hot path + D1-D4 dispositions with D2
  (in-place rewrite) recommended.
- `phase-6-10-wasm-continuity-recon.md` — wasm-continuity
  recon: the cooperative-preemption-API-gap question + a
  designed wasmos preemption primitive + D1-D4 dispositions
  with D3 (defer — keep `-preemption-wasmtime` wasmtime-
  native) recommended.
- `phase-6-11-wamr-adapter-recon.md` — WAMR adapter recon:
  the three fundamental gaps (no CM, no async, smaller Val
  taxonomy) + scoped 4-6 session core-only MVP + validation
  the adapter would buy for the abstraction's
  runtime-independence claim.
- `inventory-wasm-continuity.md` — Phase 0 wasmtime-coupling
  inventory (79 hits, 16 files, 5 crates) — the first peer-
  repo inventory to show cooperative-preemption API usage.
- `phase-6-5-girder-migration-guide.md` — wasmtime → wasmos
  primitive mapping playbook for the girder consumer refactor.
- `publish-to-crates-io.md` — publish order + operator steps.
- Phase 0 inventory docs (`inventory-*.md`) — per-repo wasmtime
  coupling maps.
