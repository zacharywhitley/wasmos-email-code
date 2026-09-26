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

## Slice plan

- **Slice 0 (this doc).** Recon + slice list.

- **Slice 1 — `WamrCmHostCallCtx` reaches into `InstanceResources`.**
  Extend the wamr-cm dispatch-time construction of the ctx to
  carry:
    - A mutable reference (or an `Arc<Mutex<...>>` / equivalent)
      to the enclosing `RuntimeInstance`'s resource table.
    - The current instance's `InstanceOwner` (needed for
      ownership stamps).
    - A lookup table from `(interface_name, resource_name)` →
      `ResourceId`. wasmcm-runtime's IR walker already resolves
      `TypeIdx` for interface resources at compile time; this
      slice exposes the mapping so wamr-cm can consult it.
  Test: a unit test that calls
  `WamrCmHostCallCtx::new_host_resource("test:iface/x", "foo",
  0x42)` inside a fake wamr-cm dispatch and gets back a
  `Value::Resource` whose subsequent `resource_rep` round-trips.

- **Slice 2 — `wasi:io/error@0.2.x`.** Smallest resource-carrying
  WASI interface. WIT:
    ```wit
    interface error {
        resource error;
        to-debug-string: func(err: borrow<error>) -> string;
    }
    ```
  Add a wasmos-native `WasiIoErrorHost` handler. `to-debug-string`
  looks up the rep from the borrowed handle and formats a debug
  string (Slice 2 body: return a canned string; a future slice
  wires it to `std::io::Error` when we have somewhere to stash
  the source). Register via `default_wasi_import_for`.

- **Slice 3 — `wasi:io/streams@0.2.x` skeleton.** WIT is large but
  most method surfaces are stubbable. Prioritise:
    - `output-stream.check-write` — returns u64 (bytes writable).
    - `output-stream.write` — takes a `list<u8>`, returns
      `result<_, stream-error>`.
    - `output-stream.blocking-write-and-flush` — blocking variant.
    - `output-stream.blocking-flush` — flush.
    - `output-stream.subscribe` — returns a `pollable` (io/poll's
      resource; can trap for Slice 3 as consumers with poll needs
      are rare in the smoke path).
  Rest of the surface (read-side, splice, etc.) traps with a
  clear "wasi:io/streams.X: not yet implemented" per the
  Slice-3a pattern.

- **Slice 4 — `wasi:cli/{stdin,stdout,stderr}@0.2.x`.** Each
  interface exports one func: `get-<stream>: func() -> <type>`.
  `WasiEnvironment` already carries `capture_stdout`,
  `capture_stderr`, `stdio_sink`, `inherit_stdin`, `inherit_stdout`,
  `inherit_stderr` flags — the Slice 4 handlers translate these
  into concrete output-stream resources whose backing state is
  either a `Vec<u8>` (capture), a real `std::io::Stdout` handle
  (inherit), or `/dev/null` (drop).

- **Slice 5 — vtpm-wasm end-to-end.** With stdio real, the
  vtpm-wasm smoke should reach the first export call — UNLESS the
  cross-module `CoreFunc/Sdk` gap (see friction-ledger entry
  filed 2026-09-26 evening) is still open. If it is, that gap's
  arc opens first; this slice is its consumer.

- **Slice 6+ — `wasi:filesystem/*`, `wasi:sockets/*`, `wasi:http/*`,
  `wasi:io/poll`.** Land as consumer workloads exercise them. Each
  interface is 1-3 days of dispatcher work + smallish surface.
  Order-of-attack heuristic: whichever unblocks the highest-value
  consumer smoke first.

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

- Slice 1: 1-2 days (careful — the ctx has to survive the mpsc
  hop; wamr-cm's SDK wire-shape complicates borrowing).
- Slice 2: half a day (small).
- Slice 3: 2-3 days (io/streams is the biggest single interface).
- Slice 4: 1-2 days (three thin wrappers over Slice 3).
- Slice 5: 1 day (mostly running the smoke and closing
  whatever last mile shows up).
- Slice 6+: sized per-interface, opens on workload demand.

Rough total (Slices 1-5): 1-2 weeks with focused effort.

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
