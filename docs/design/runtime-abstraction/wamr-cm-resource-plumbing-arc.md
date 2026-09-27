# wamr-cm resource-plumbing arc — roadmap §A1b enabler (2026-09-26 → open)

**Scope:** `roadmap-post-second-adapter.md` §A1b. Every WASI
preview2 interface beyond the six wasmos-native handlers already
landed (`wasi:cli/environment`, `cli/exit`, `clocks/{wall,
monotonic}-clock`, `random/{random,insecure}`) needs to return or
consume Component-Model resource handles. wamr-cm's
`WamrCmHostCallCtx::new_host_resource` currently returns
`CapabilityUnavailable` (see `runtime/wamr-cm/src/host_ctx.rs`) —
that gate must fall before the stdio / io / filesystem tranche can
land.

Also on the same critical path: the friction-ledger entry
"wamr-cm-host doesn't wire cross-module CoreFunc imports" filed
2026-09-26 evening. That gap surfaces immediately after the WASI
import wall closes (see A1a Slice 3 landing at commit `476a87643`),
because real cargo-component-produced components rely on the
wasi-preview1 adapter's exports being wired as one core module's
import of another core module's export.

This arc's Slice 0 (this doc) captures the design surface. Slices
land in order small-to-large, one interface at a time, driven by
whichever consumer workload asks first.

## Landed prerequisites

- **A1a Slice 3a (2026-09-26, `476a87643`)** — version-agnostic
  WASI dispatch + auto-injection + trap-on-invocation stubs. Guests
  now clear the MissingImport wall so an interface only fails when
  the guest CALLS an unimplemented method, not at instantiation.
- **A1b Slices 1-3 (2026-09-26)** — six native preview2 handlers
  shipped: cli/environment, cli/exit, clocks/wall-clock,
  clocks/monotonic-clock, random/random, random/insecure. All of
  these have flat scalar / list signatures — no resources. That was
  deliberate: they served as the shape proof-of-concept while the
  resource path stayed deferred.

## The gap

wasmcm-runtime already has resource-table machinery:

- `wasmcm-runtime`'s `InstanceResources::new_own(id, rep_value)`
  mints an owning `ResourceHandle` stamped with the instance's
  `InstanceOwner`. Used by the canon `resource.new T` trampoline
  and the M6 lift path.
- `InstanceResources::rep(id, handle)` recovers the `u64` rep
  supplied at `new_own` time. Used by the canon `resource.rep T`
  trampoline.
- Interfaces declare their resources at the WIT level; each
  materialises as a `ResourceId` in the runtime's resource
  registry, keyed by the interface + WIT resource name.

The wasmos-runtime-api's `HostCallCtxImpl` trait already sketches
the shape:

```rust
fn new_host_resource(
    &mut self,
    interface: &str,
    resource_name: &str,
    rep: u32,
) -> RuntimeResult<Value>;

fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32>;
```

What's missing is the wamr-cm-side wire: the dispatcher's
`WamrCmHostCallCtx` currently returns `CapabilityUnavailable` on
both methods. It has no reference to the enclosing
`RuntimeInstance`'s `InstanceResources`, and no plumbing to look
up a `ResourceId` from `(interface, resource_name)`.

### Deeper obstacle surfaced by 2026-09-26 recon dive

Dug in on the actual code shape and found the plumbing needs
upstream API additions to `wasmcm-runtime`, not just changes on
the wamr-cm side. Sequence of blockers:

1. **`HostCallbackDispatch` closure signature is opaque.**
   ```rust
   pub type HostCallbackDispatch = Arc<
       dyn Fn(u32, &[ComponentValue]) -> Result<Vec<ComponentValue>, RuntimeError>
           + Send + Sync,
   >;
   ```
   The closure has NO handle back into the enclosing
   `RuntimeInstance`. When the callee's guest fires an imported
   func → the closure runs synchronously → the closure needs to
   mint a resource. The path to `RuntimeInstance` isn't there.

2. **`InstanceResources` is `pub(crate)`.** The registry field
   (`Arc<nospin::Mutex<CanonResourceRegistry>>`) is a natural
   capture target for the dispatch closure — clone before
   returning, capture, use inside the closure — but it's not
   exposed at wasmcm-runtime's public boundary. Neither is
   `SharedResourceRegistry`.

3. **`RuntimeInstance` has no public `new_own`.** `drop_resource`,
   `resource_rep`, `transfer_own_to`, and the borrow-lifecycle
   helpers are all `pub`, but there's no way to MINT a fresh
   host-owned handle from outside the crate. wasmtime's
   `HostCallCtxAdapter` reaches this through wasmtime's
   `ResourceDynamic::new_own(rep, discriminant)` /
   `AdapterHostState::register_resource` — the equivalent
   wasmcm-runtime API doesn't exist yet.

4. **No `(interface, resource_name) → TypeIdx` lookup at the
   public boundary.** The wasmtime adapter stashes this map in
   its store-side `host_resource_types: BTreeMap<(String,String),
   Discriminant>` populated at `wire_host_imports` time. On
   wasmcm-runtime the equivalent (walk the component's IR for
   the resource type declarations under each imported instance)
   isn't exposed either.

## Slice 1 revised (upstream-first)

The prior draft of Slice 1 assumed wasmcm-runtime already had
the surface a HostCallCtx impl could hook into. It doesn't. So
Slice 1 splits into two sub-slices:

- **Slice 1a — wasmcm-runtime public host-resource surface.**
  Add on `RuntimeInstance`:
    - `pub fn new_own_resource(&mut self, type_idx: TypeIdx, rep: u64) -> Result<ResourceHandle, RuntimeError>`
      — mirror of the crate-private `InstanceResources::new_own`,
      resolving TypeIdx through the same session-14 map.
    - `pub fn resource_type_idx(&self, interface: &str, resource: &str) -> Result<TypeIdx, RuntimeError>`
      — walks the component's declared imports to find the
      resource-typed export named `resource` under the instance
      import `interface`.
  Alternatively, a facade: expose `pub struct HostResourceMinter`
  as an Arc-clone-friendly handle carrying the shared registry
  + type_idx_to_id map, with methods `new_own` and `rep` taking
  either TypeIdx or (interface, resource) names. Preferred design
  because it survives dispatch-closure capture without borrowing
  &mut RuntimeInstance.

- **Slice 1b — wamr-cm carries HostResourceMinter through the
  SDK.** wamr-cm's `Cmd::Instantiate` receives back not just an
  `InstanceHandle` but also a `HostResourceMinter` clone. The
  dispatch closure captures it in an `Arc<Mutex<...>>` (or the
  minter's own `Clone` provides). `WamrCmHostCallCtx` gains a
  minter field. `new_host_resource` becomes a straight forward
  to the minter; `resource_rep` similarly.

## Slice plan

- **Slice 0 (this doc).** Recon + slice list.

- **Slice 1a — wasmcm-runtime public host-resource surface.**
  **LANDED 2026-09-26**: `HostResourceMinter` public type in
  `wasm-cm/crates/wasmcm-runtime/src/instance_state.rs` +
  `RuntimeInstance::host_resource_minter()` accessor.
  Arc-clone-friendly (both fields — the SharedResourceRegistry
  and the type_idx_to_id map — are `Arc`s). Methods:
  `new_own(TypeIdx, u64) -> Result<ResourceHandle>` and
  `rep(TypeIdx, ResourceHandle) -> Result<u64>`. 4 integration
  tests: minter/instance rep-agreement, minter round-trip,
  outlives-source-instance (Arc-liveness), unknown-TypeIdx
  rejection.
  **Deferred to a Slice 1a follow-on:** public
  `(interface, resource_name) → TypeIdx` lookup. wamr-cm can
  build this map at instantiate-time by walking
  `wc.imported_instance_names` + method-list; the wasmcm-runtime
  side doesn't need to grow a walker helper YET. Add when a
  workload finds the wamr-cm map's ownership discipline
  awkward.

- **Slice 1b — wamr-cm carries HostResourceMinter through the
  SDK.** **LANDED 2026-09-26**: the SDK's `Cmd::Instantiate`
  handler now creates a fresh `MinterSlot`
  (`Arc<Mutex<Option<HostResourceMinter>>>`), builds the import
  map with each dispatch closure capturing a slot clone, then
  after `instantiate_with_imports` returns installs
  `inst.host_resource_minter()` into the slot. The dispatch
  closure snapshots the current minter at guest-call time to
  build `WamrCmHostCallCtx::with_minter(m)` (falling back to
  `WamrCmHostCallCtx::stateless()` for the empty-imports fast
  path).

- **Slice 1c — end-to-end wiring of the ctx trait methods.**
  **LANDED 2026-09-26** in two parts.
  **Part 1 (wasmcm-runtime):**
  `RuntimeInstance::resolve_imported_resource_type_idx(iface,
  res)` → `Option<TypeIdx>` walks `types_by_idx` for entries
  resolving to `ResourceSlot::Imported { source_import,
  source_name }` that match the caller's names.
  `RuntimeInstance::imported_resource_types()` →
  `Vec<(String, String, TypeIdx)>` enumerates every imported
  resource once, dedupes multi-alias imports of the same host
  resource, and hands consumers a BTreeMap-ready enumeration.
  **Part 2 (wamr-cm):** a `ResourceCtx` bundle
  (`HostResourceMinter` + `Arc<BTreeMap<(String,String),TypeIdx>>`
  + `store_id: u64`) replaces the raw `MinterSlot` in the SDK.
  `Cmd::Instantiate` builds the name→TypeIdx map from
  `inst.imported_resource_types()` once at instantiate-time and
  stashes the bundle in the slot; each dispatch closure clones
  the bundle at guest-call time to build
  `WamrCmHostCallCtx::with_resources(rc)`.
  `WamrCmHostCallCtx::new_host_resource` now resolves the
  `(interface, resource)` tuple, mints via
  `minter.new_own(type_idx, rep as u64)`, and encodes the
  resulting `(TypeIdx, ResourceHandle)` pair into the
  `handle_id: u64` slot of `Value::Resource { store_id, handle_id }`
  (high 32 bits = TypeIdx, low 32 bits = handle). `resource_rep`
  decodes back, checks `store_id` matches THIS ctx's (rejecting
  cross-store handles), and queries the rep via the minter —
  clean round-trip end-to-end for scalar u32 reps.
  Not in Slice 1c: u64 reps that don't fit in u32 (the trait
  shape's `resource_rep -> RuntimeResult<u32>` caps to u32).
  A caller that needs full u64 reps can still call
  `HostResourceMinter::rep` directly on a pre-resolved TypeIdx.

- **Slice 2 — `wasi:io/error@0.2.x`.** **LANDED 2026-09-26**.
  Smallest resource-carrying WASI interface — first user of the
  Slice-1c plumbing. WIT:
    ```wit
    interface error {
        resource error;
        to-debug-string: func(err: borrow<error>) -> string;
    }
    ```
  Added `WasiIoErrorHost` in `runtime/wamr-cm/src/wasi_native.rs`
  with a `to-debug-string` body that recovers the rep via
  `HostCallContext::resource_rep` and formats
  `"wamr-cm wasi:io/error rep={rep}"`. Registered in
  `default_wasi_imports` and `default_wasi_import_for` so it
  auto-injects alongside the Slice-1/2 scalar interfaces.
  4 unit tests: interface-name canonical, to-debug-string rep
  formatting via scripted ctx, wrong-arg-count rejection,
  unknown-method rejection.
  Not in Slice 2: real `std::io::Error` payload lookup. Rep is
  returned as bare number for now; a future slice can attach a
  per-instance error table when a workload asks.

- **Slice 3 — `wasi:io/streams@0.2.x` skeleton.** **LANDED 2026-09-26**.
  Added `WasiIoStreamsHost` with a write-side skeleton in
  `runtime/wamr-cm/src/wasi_native.rs`:
    - `output-stream.check-write` — returns Ok(u64) with a 64 KiB
      ceiling from `OUTPUT_STREAM_CHECK_WRITE_CEILING`.
    - `output-stream.write` — accepts `list<u8>` OR `bytes` payload
      (marshaler-dependent), discards it, returns Ok(_).
    - `output-stream.blocking-write-and-flush` — same discard shape.
    - `output-stream.blocking-flush` / `output-stream.flush` — Ok(_).
    - `output-stream.subscribe` — traps ("not yet implemented");
      poll integration is its own arc.
    - Every other method (`read`, `skip`, `splice`, `forward`,
      `write-zeroes`, `input-stream.*`) — traps with the same clear
      "not yet implemented" tag.
  `split_method` peels the wit-bindgen `[method]<resource>.<bare>`
  prefix and falls through to bare-`resource.method` naming as
  defense-in-depth. 8 unit tests cover: check-write ceiling,
  write via Bytes + via List<U8>, blocking-flush, blocking-write-
  and-flush, subscribe trap, input-stream.read trap,
  split_method's three shapes.
  Registered in `default_wasi_imports` and
  `default_wasi_import_for` so a guest importing
  `wasi:io/streams@0.2.x` auto-receives this handler.

- **Slice 4 — `wasi:cli/{stdin,stdout,stderr}@0.2.x`.**
  **LANDED 2026-09-26**. Three thin wrappers over `wasi:io/streams`
  in `runtime/wamr-cm/src/wasi_native.rs`:
  `WasiCliStdinHost::get-stdin` mints an `input-stream` handle
  via `ctx.new_host_resource("wasi:io/streams", "input-stream",
  STDIN_REP=0)`; `WasiCliStdoutHost::get-stdout` mints an
  `output-stream` with `STDOUT_REP=1`; `WasiCliStderrHost::get-stderr`
  mints one with `STDERR_REP=2`. Subsequent write/flush calls flow
  through the Slice-3 streams handler (currently /dev/null). All
  three registered in `default_wasi_imports` and
  `default_wasi_import_for`. `HostCallCtx::new_host_resource` uses
  version-agnostic lookup — a handler calling
  `ctx.new_host_resource("wasi:io/streams", ...)` (no version)
  matches a guest that imported `wasi:io/streams@0.2.6` because
  the SDK's map building strips versions to base names at
  instantiate-time. 5 unit tests via a new `MintingCtx` that
  records the (interface, resource_name, rep) triple the handler
  asked for.
  Not in Slice 4: real stdio side-effects. `WasiEnvironment`
  already carries `capture_stdout`/`inherit_stderr`/etc flags — a
  future slice can wire those to real backing state (Vec<u8>
  capture, std::io::Stdout inherit, or drop) once a workload asks.

- **Slice 5 — vtpm-wasm end-to-end.** **COMPLETE 2026-09-26**
  (two-part landing):
  Part 1 (`4b101ffa6`): the wamr-cm-host preview1 short-circuit
  routed `wasi_snapshot_preview1.*` imports through WAMR's
  built-in libc-wasi, closing the cross-module-memory-crossing
  gap that blocked instantiation.
  Part 2 (WAMR-auto-init dedup, 2026-09-26 same evening): the
  `WASMOS_WAMR_DUMP_CALL_STACK=1` diagnostic (also landed this
  session) surfaced that `_initialize` was being called TWICE
  on the wamr-cm path — once by WAMR itself
  (`wasm_runtime_instantiate` auto-invokes it for
  WASI-importing modules; see
  `interpreter/wasm_runtime.c:1399-1402`), and again by
  `wasmcm-runtime::deferred_reactor_init`. wasi-libc's re-entry
  guard trapped the second call at offset `0x0056`.
  Fix: `wasmcm-cm-host-wamr::WamrInstance` caches the
  `_initialize` `wasm_function_inst_t` at instantiate time;
  `HostEngine::call` short-circuits with `Ok(Vec::new())` when
  the target matches. WAMR already did the work.
  **Result:** vtpm-wasm smoke on wamr-cm now runs end-to-end,
  producing the same `get-version() = 0x00000A00` /
  `was-manufactured() = false` output as the wasmtime path.
  §25 Test E (second-adapter falsification) end-to-end for a
  real cargo-component workload: DEMONSTRATED.

- **Slice 6 — trap-stub replacements landed 2026-09-26 (`?`).**
  Filled in `wasi:cli/terminal-{stdin,stdout,stderr}` (three
  `get-terminal-*: func() -> option<terminal-*>` handlers that
  return `option::none` — no terminal attached),
  `wasi:filesystem/preopens` (`get-directories: func() -> list<...>`
  returns empty list), and `wasi:io/poll` (`poll: func(list<...>) -> list<u32>`
  returns 0..N for all pollables ready). These replace the
  A1a-Slice-3a auto-inject trap-stubs for the vtpm-wasm import
  set. 9 unit tests. Registered in `default_wasi_imports` and
  `default_wasi_import_for`.

- **Slice 7 — real stdio inheritance (LANDED 2026-09-26).** Pre-
  Slice-7, `WasiIoStreamsHost` discarded every write regardless
  of `WasiEnvironment` flags. Slice 7 makes the handler
  configurable: `WasiIoStreamsHost::from_wasi_env(env)` snapshots
  three sinks (one per rep 0/1/2) — `InheritStderr`,
  `InheritStdout`, `Capture(Arc<Mutex<Vec<u8>>>)`, or `Discard` —
  from the env's `inherit_stderr` / `inherit_stdout` /
  `capture_stderr` / `capture_stdout` fields. On
  `output-stream.write`, the handler decodes the resource's rep
  via `ctx.resource_rep` and routes bytes to the matching sink;
  unknown reps discard. Inherit precedence: `.inherit_stderr()`
  wins over `capture_stderr` (matches wasmtime-wasi). Factory
  `wasi_io_streams(env)` takes an env; `default_wasi_imports` +
  `default_wasi_import_for` now pass it through. Legacy
  `wasi_io_streams_discard()` preserved for callers without an
  env (tests etc.). 5 unit tests: capture-stderr write, capture-
  stdout write, default discards silently, sandboxed env → all-
  discard sinks, inherit-wins-over-capture.

- **Slice 8 — `wasi:io/streams` read side + real stdin.**
  **LANDED 2026-09-27.** Extends `StdioSink` with
  `InputStdinPipe(Arc<WasiStdinPipe>)` + `InheritStdin`.
  `from_wasi_env` now populates stdin: pipe > inherit > discard.
  New method handlers:
  - `input-stream.read(len)` / `blocking-read(len)` — reads from
    the pipe (or returns Err(closed) for output/discard sinks).
    Empty non-closed pipe returns `Ok(empty)` (non-blocking
    semantics); closed + drained returns `Err(closed)`.
  - `input-stream.skip(len)` / `blocking-skip(len)` — routes
    through the same `dispatch_read` helper and returns the byte
    count as `Ok(u64)`.
  `dispatch_read(sink, max_bytes) -> (Vec<u8>, closed: bool)`
  helper centralizes the sink-to-bytes routing. 4 new unit tests:
  pipe read returns pushed bytes, empty-open-pipe returns
  Ok(empty), closed-pipe returns Err(closed), skip returns byte
  count. Previous `input-stream.read` trap test converted to
  assert on the new closed-return shape. Vtpm-wasm smoke still
  green.

- **Slice 10 — `wasi:io/streams.subscribe` + pollable methods.**
  **LANDED 2026-09-27.** subscribe mints a pollable via
  `ctx.new_host_resource("wasi:io/poll", "pollable", rep)`;
  `pollable.ready()` stubs to `true`, `pollable.block()` no-ops.

- **Slice 11 — `wasi:filesystem/types` skeleton.** **LANDED
  2026-09-27.** Probe ops (get-type / stat / get-flags /
  metadata-hash / sync) return canned useful values; file ops
  return `Err(error-code::not-permitted)`.

- **Slice 12 — `wasi:sockets/*` skeleton.** **LANDED 2026-09-27.**
  `instance-network` mints canned network; tcp/udp create-socket
  + ip-name-lookup.resolve-addresses return
  `Err(error-code::access-denied)`.

- **Slice 13 — `wasi:http/outgoing-handler` skeleton.** **LANDED
  2026-09-27.** `handle(req, opts)` returns
  `Err(error-code::HTTP-request-denied)`. wasi:http/types still
  trap-stub (constructors need real state).

- **Slice 14+ (remaining) — real filesystem read/write, real
  socket bind/connect, real HTTP capture (wasi:http/types),
  background-thread stdin bridge for `InheritStdin` non-blocking
  reads.** Each opens on workload demand.

## What's NOT in this arc

- **Async-safe reentry from a HostCall.** wamr-cm has no
  `Caller` equivalent; a WASI handler can't call back into the
  guest for now. `wasmtime-wasi`'s implementation uses tokio
  primitives on top of `wasmtime::AsyncFn` — replicating that on
  wamrx is a separate arc when a workload asks.

- **WASI 0.3 stream primitives.** `new_host_stream` on
  `HostCallCtxImpl` is deferred-plan Item 4 across all adapters
  (not wamr-cm-specific). Landing that is a workspace-wide arc.

- **Cross-module `ExternBinding::CoreFunc` wiring.** The friction-
  ledger entry filed 2026-09-26 evening. Independent gap in
  `wasm-cm/hosts/wamr-cm/src/host_engine_impl.rs`. This arc
  depends on it landing before Slice 5's end-to-end can pass,
  but the two arcs proceed in parallel.

## Estimated size

- Slice 1a: 1-2 days (upstream wasmcm-runtime API additions —
  design cost is bounded once the shape is decided). **LANDED
  2026-09-26.**
- Slice 1b: 1-2 days (wamr-cm side wiring; the ctx has to
  survive the mpsc hop). **LANDED 2026-09-26.**
- Slice 1c: half a day (name → TypeIdx resolver + wire trait
  methods to it). **LANDED 2026-09-26.**
- Slice 2: half a day (small). **LANDED 2026-09-26.**
- Slice 3: 2-3 days (io/streams is the biggest single interface).
  **LANDED 2026-09-26 as a write-side skeleton** — read side + poll
  subscribe remain trapped follow-ons; a real workload can grow
  those individually.
- Slice 4: 1-2 days (three thin wrappers over Slice 3).
  **LANDED 2026-09-26.**
- Slice 5: 1 day (mostly running the smoke and closing
  whatever last mile shows up). **LANDED 2026-09-26.**
- Slice 6+: sized per-interface, opens on workload demand.

Rough total (Slices 1c-5): ~1.5 weeks focused effort.

## Cross-references

- Post-second-adapter roadmap: `roadmap-post-second-adapter.md` §A1b
- Preceding arc: `wasi-on-wamr-cm-arc.md`
- Friction-ledger entries: "wamr-cm doesn't ship WASI" (partially
  closed by A1a Slice 3a); "wamr-cm-host doesn't wire cross-module
  CoreFunc imports" (dependency for Slice 5)
- Resource-table entry point in wasmcm-runtime:
  `wasm-cm/crates/wasmcm-runtime/src/table_types.rs`
  `InstanceResources::new_own`
- Current wamr-cm ctx stub:
  `runtime/wamr-cm/src/host_ctx.rs`
