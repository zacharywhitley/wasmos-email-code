# wasm-machine — follow-on work after consolidation

**Status:** LANDED 2026-09-16 (commit `76ef8db1` for A + this doc's
edits for B/C). All three items complete; the deferred wasmtime pin
divergence dissolved. Companion to `wasm-machine-consolidation.md`.

## A. Port `webmachine-execd` off raw wasmtime, onto `wasmos-runtime-api`

The consolidation excluded `wasm-machine/crates/webmachine-execd` from
its own workspace `members` because the crate carries a path dep on
`../../../../wasmtime-wit` that isn't checked out anywhere on any known
host. Rather than resolve the missing sibling repo, wasmos-side
consumers want the execd cell to reach WASM through the wasmos runtime
seam — `wasmos-runtime-api::Runtime` — the same way
`security-model-predicate-wasmos` and `security-model-interposer-wasmos`
do today. That drops `wasmtime-wit-impl` entirely and makes the crate
ADR-0029-compliant.

### Current wasmtime surface consumed

`webmachine-execd/src/backend/wasm.rs` (585 lines) touches wasmtime
in three places:

- **Engine + Component + Store + Linker** (lines 42-45):

  ```rust
  use wasmtime::component::{Component, Linker};
  use wasmtime::{Engine, Store};
  use wasmtime_wasi::WasiCtx;
  use wasmtime_wit_impl::{HostState, add_all_to_linker, add_to_linker, caps};
  ```

- **`apply_profile` (lines 212-266)** — the ONE trust-boundary function
  that maps a `CapabilityProfile` (declared per machine spec) to
  linker installs. Calls `add_all_to_linker` / `add_to_linker` for the
  full-fat and pure-computation host surfaces, plus `caps::wasi_p2`,
  `caps::wasi_p2_pure`, `caps::component`, `caps::gc`, `caps::cache`
  for the incremental capability grants.

- **`build_wasi_ctx` (line 291) + `preopen_disks` (line 321) +
  `wasi_perms` (line 355)** — WasiCtx construction from
  `Vec<DiskAttachment>` and per-attachment `DiskMode` (RO/RW).

### Mapping onto `wasmos-runtime-api`

| Current (wasmtime + wasmtime-wit-impl) | Target (wasmos-runtime-api) |
| --- | --- |
| `Engine::new(config)` | `WasmtimeV48Runtime::new(RuntimeConfig)` (or any `Arc<dyn Runtime>`) |
| `Component::from_binary(&engine, &bytes)` | `runtime.compile_component(ComponentSource::Bytes { bytes, name }, CompileOptions)` |
| `Linker::<HostState>::new(&engine)` + `add_all_to_linker(...)` + `caps::wasi_p2(...)` | `HostImports::new()` — WASI grants come from `ExecutionContext.wasi = Some(WasiEnvironment)` implicitly; custom host interfaces register via `HostImports::register(iface, Arc<dyn HostCall>)` |
| `WasiCtxBuilder{…}` → `WasiCtx` → `HostState::with_wasi(ctx)` | `WasiEnvironment` builder (`.with_args`, `.with_preopen`, `.with_stdout_capture`, `.with_stdio_sink`, etc.) |
| `Store::new(&engine, HostState::…)` | `runtime.instantiate(&component, ExecutionContext::new().with_wasi(env).with_host_imports(imports))` |
| `command::CommandPre::instantiate(&mut store, &component)` + `.wasi_cli_run().call_run(&mut store)` | `instance.call_wasi_command()` |

Every knob wasm.rs sets on WasiCtx has a matching WasiEnvironment
builder method (verified against
`runtime/api/src/wasi.rs` — args, env, inherit-stdio, preopens with
per-directory `read_only` bit, allow-network, capture-stdout, per-write
sink). The custom `HostState` sidecar the `wasmtime-wit-impl::caps::*`
callbacks currently write into becomes an
`ExecutionContext.consumer_state: Option<Box<dyn Any + Send>>` slot;
host-import handlers pull it back via
`HostCallContext::consumer_state::<T>()`.

### Task breakdown

1. **Substitute the dep** — replace
   `wasmtime-wit-impl = { path = "../../../../wasmtime-wit" }` with
   `wasmos-runtime-api = { path = "../../../../../runtime/api" }` plus
   `wasmos-runtime-wasmtime-v48 = { path = "../../../../../runtime/wasmtime/v48" }`
   as the concrete Runtime backend. Drop the `wasmtime` /
   `wasmtime-wasi` workspace deps once nothing consumes them
   directly. Note the +5 `../` from the nested `wasm-machine/crates/
   webmachine-execd/` position.

2. **Rewrite `apply_profile`** to build a `WasiEnvironment` +
   `HostImports` pair instead of installing on a wasmtime `Linker`.
   The `CapabilityProfile` → runtime-api mapping is the only trust
   boundary that changes shape; every existing feature flag has a
   direct equivalent (`wasi:sockets` grant → `env.with_network()`,
   `wasi:filesystem` preopens → `env.with_preopen(Preopen::…)`, etc.).

3. **Rewrite `WasmBackend::prepare` / `start`** to build the runtime
   from `WasmtimeV48Runtime::new(RuntimeConfig::default())`, compile
   through `runtime.compile_component`, and drive via
   `instance.call_wasi_command()`. The `InterleavedSink` +
   `Arc<Mutex<Vec<u8>>>` stdio capture stays — attach through
   `env.with_stdio_sink(Arc<dyn WasiStdioSink>)` instead of the
   existing `WasiCtx::stdout(...)` calls.

4. **Delete `apply_limits`** — the fuel / memory / deadline knobs land
   on `ExecutionContext.limits: ExecutionLimits` (fields already exist:
   `fuel`, `memory_bytes`, `execution_deadline`).

5. **Un-exclude** `crates/webmachine-execd` from wasm-machine's
   workspace `exclude = [...]`. Add a comment explaining the crate now
   consumes wasmos-runtime-api directly, matching the
   `security-model-predicate-wasmos` and
   `security-model-interposer-wasmos` pattern.

6. **Verify** — `cd wasm-machine && cargo check --workspace` (should
   include webmachine-execd cleanly); parity tests in
   `webmachine-execd/tests/` (whatever the existing integration
   suite is called) run against the runtime-api-backed backend.

### Scope guardrails

- **No behavioural change** — same CapabilityProfile → same effective
  WASI + host-import surface. The trust boundary
  (`apply_profile`) stays the ONE audit target; only its calling
  convention changes.
- **The `HostState` custom sidecar** — currently a wasmtime `Store<T>`
  data slot — moves to `ExecutionContext.consumer_state`. If it
  carries WASI ctx handles, those get retrieved from the adapter
  through `HostCallContext::consumer_state::<HostState>()` in each
  registered `HostCall::call` body.
- **Nothing changes for the SubprocessBackend** — that path uses
  external processes, not wasmtime; the runtime-api port applies to
  `wasm.rs` only.
- **wasmtime pins stay put** — this port doesn't require bumping v86's
  wasmtime pin. `wasmos-runtime-wasmtime-v48` brings its own
  wasmtime 48.0.1 pin; that becomes the version execd's runtime uses,
  but it's ISOLATED to execd's dep graph (no ripple through the rest
  of wasm-machine).

### Estimated size

~300 lines of diff. `apply_profile` shrinks (fewer explicit `caps::*`
calls; most wasi grants come for free with `WasiEnvironment`).
`build_wasi_ctx` shrinks (WasiEnvironment builder methods are more
compact than `WasiCtxBuilder` chains). Net: fewer lines, no new tests
required beyond adjusting existing parity tests to observe the same
`ExecutionRequest` → `ExitCode` contract.

## B. Bump wasmtime 46 / 47 → 48

Follow-on-A eliminates webmachine-execd's direct wasmtime dep, so the
remaining wasmtime consumers in wasm-machine are:

- **`wasm-machine/Cargo.toml`** — workspace-level `wasmtime = "46.0.1"`
  pin (declared, but no member consumes it once execd is ported).
- **`crates/v86-fs-host`** — off-workspace, pins wasmtime 47.0.2 to
  match `zerofs-host` (`~/git/zerofs-wasm/zerofs-host/Cargo.toml`).

### Prerequisites

1. **Follow-on-A must land first.** Once execd is off raw wasmtime,
   the workspace-level 46.0.1 pin has zero consumers and can be either
   dropped or bumped freely. The pin exists today "so any future host
   crate shares the same major" (per the current comment); with A
   landed, that comment is stale — the host-side wasmtime major is
   wasmos-runtime-wasmtime-v48's, not wasm-machine's.

2. **`zerofs-host`'s wasmtime pin** must move before v86-fs-host can.
   Currently pinned at `=47.0.2`. Options for wasm-machine here:

   - **Wait** — leave v86-fs-host on 47.0.2 until zerofs-host publishes
     a 48-compatible release. Track under a follow-on ADR.
   - **Fork zerofs-host locally** — patch it to 48; take responsibility
     for keeping the fork current until upstream catches up.
   - **Drop v86-fs-host** — if v86-fs-host stops mattering (all
     filesystem access routes through a wasmos broker, say), remove it
     from wasm-machine outright.

3. **`wasip3` pin (currently 0.5)** — wasmtime 48 tracks wasip3
   `0.3.0-rc-2026-03-15` internally; verify wit-bindgen 0.54 + wasip3
   0.5 compose cleanly against wasmtime 48's WIT shape. wasmos already
   runs against wasmtime 48 with wasip3 workloads (see
   `runtime/wasmtime/v48/`), so the composition is proven — but
   wasm-machine's v86-component uses wasip3 with its own linker glue;
   audit before bumping.

### Migration path

1. Drop `wasmtime = "46.0.1"` from `wasm-machine/Cargo.toml`'s
   `[workspace.dependencies]` (assumes A landed, so nobody consumes it).
2. Choose one of the three v86-fs-host options above. If "wait", leave
   this ADR at status "deferred" and revisit when zerofs-host publishes
   48.
3. If "fork" or "drop", make the change under its own commit, then
   verify `cargo check` on the (potentially-un-excluded) v86-fs-host.

### Not-in-scope

- Bumping to a future wasmtime 49/50 LTS is outside this ADR's scope;
  wasmos's own upgrade path (edge/LTS adapter split per ADR-0029)
  covers it separately.
- Removing wasip3-native code paths in v86-component. Those work today
  and don't need to move to wasi 0.2.

## C. Documenting the divergence

Once B lands (or is deferred with a decision recorded), the
consolidation doc's "wasmtime pins kept divergent by nesting"
justification either stops applying (if B lands) or hardens into a
long-lived nested-workspace invariant (if B defers). Either way,
the wasm-machine top-level Cargo.toml comment block that today
justifies the 46/47 pins deserves a status note pointing at whichever
outcome landed.

## D. v86-fs-host migrated to wasmos-runtime-api

Landed 2026-09-16 in the same session. The original follow-on
sketched three options (wait / fork zerofs-host / drop
v86-fs-host); the resolution turned out to be a fourth: rewrite
v86-fs-host as a plain wasmos-runtime-api consumer, dropping the
custom-wasi:filesystem + ZeroFS machinery entirely.

The custom filesystem's raison d'être was the `wac` composition
limitation on cross-interface resource identity: bindgen's
`with:` mapping in v86-fs-host tied its custom wasi:filesystem's
stream resource types to wasmtime-wasi's wasi:io + wasi:http
streams so `read/write-via-stream` results could flow into
`wasi:http/outgoing-body`. Inside `wasmos-runtime-api` this
concern goes away — wasi:filesystem, wasi:io, and wasi:http all
flow from the same wasmtime-wasi crate the v48 adapter
installs, so their stream types share resource identity by
construction. Filesystem access now comes from host preopens
declared on `WasiEnvironment::with_preopen(...)`; wasi:http
from `env.with_network()`.

The rewrite dropped:

- The direct `wasmtime` / `wasmtime-wasi` / `wasmtime-wasi-http`
  deps (bumped to 48 briefly during exploration; unbumped when
  the port made them unnecessary).
- The `zerofs` + `zerofs-host` + native ZeroFS integration.
- The custom `wasi:filesystem/types` + `preopens` bindgen `with:`
  wiring plus its `FsDescriptor` / `ZfsDirStream` resource types
  and `HostState` bookkeeping.
- The `--cfg tokio_unstable` cargo config (was needed only by
  the ZeroFS transitive dep).
- The bespoke `[patch."https://github.com/Barre/slatedb.git"]`
  block.

The rewrite added:

- `wasmos-runtime-api` + `wasmos-runtime-wasmtime-v48` as the
  only host deps.
- A CLI parser accepting `--preopen HOST:GUEST[:ro]`, `--env
  KEY=VAL`, `--network`, `--no-stdio` — the launcher's new
  interface.
- `main` builds a `WasiEnvironment` from those flags, hands it
  through an `ExecutionContext` to
  `runtime.instantiate(&component, ctx)`, drives
  `instance.call_wasi_command()`, exits with the guest's exit
  shape.

Result: v86-fs-host went from 1,840 LoC (five modules) to
211 LoC (one module). It rejoined wasm-machine's `[workspace]`
`members = [...]` list (previously excluded to isolate its
wasmtime 47.0.2 pin) — the workspace now has zero excluded
crates.

### ZeroFS as future work

An object-store-backed filesystem for v86 (or any wasmos) guest
is still a plausible future feature. The 2026-09-16 session's
initial sketch proposed a `WasiFilesystemProvider` primitive on
runtime-api — a callback-based interface the adapter would
install INSTEAD of the default wasmtime-wasi filesystem, wired
to share resource types with wasi:io + wasi:http via the
adapter's internal plumbing rather than through bindgen `with:`.
That design was correct for a `wac`-composed world.

The user clarified that wasmos-compose (`crates/wasmos-compose/`,
per ADR-0030 `sys:compose/emit`) handles the cross-interface
resource-identity concern at the composition level — its
Slice-11 adapter-synthesis inserts a small subcomponent between
provider and consumer whose WIT `use X.T` unifies the resource
identity so wasmparser's post-encode subtype check accepts the
composition. That means the ZeroFS-backed wasi:filesystem path
for wasmos does NOT need a host-side runtime-api primitive; it
lands as a **component-composition** flow instead.

#### The composition recipe

The pieces already exist:

- **`zerofs-wasm/guest/`** — the ZeroFS component. Imports
  `zerofs:component/object-store@0.1.0` (14 methods:
  get / get-range / head / put / delete / list-objects / copy /
  copy-if-not-exists / *-many batch variants). Exports the full
  wasi virtualization the v86 side needs:
  `wasi:filesystem/{types,preopens}@0.2.12`, plus
  `wasi:io/{error,poll,streams}@0.2.12`, plus `wasi:cli/*` and
  `wasi:clocks/*` and `wasi:random/*` for a std consumer.

- **`crates/wasmos-compose/`** — takes a `PlanV1` (component
  graph + import bindings) and produces a composed .wasm blob.
  Its `compose()` function is what a wasmos-consumer would call
  to wire zerofs-wasm/guest to a v86-shaped consumer.

- **`wasmos-runtime-api::HostImports`** — registers a
  `HostCall` for any WIT interface the composed component still
  imports. After wasmos-compose merges zerofs-wasm/guest and
  v86-consumer, only `zerofs:component/object-store@0.1.0`
  remains as an outward import; the wasmos consumer registers
  an ObjectStore HostCall to satisfy it.

- **`#[host_iface]`** — the wasmos-runtime-api-macros attribute
  that turns a plain Rust `impl` block into a `HostCall`
  dispatcher for a named WIT interface. Consumers author the
  ObjectStore HostCall as a natural Rust struct + impl; the
  macro generates the WIT wire-up.

#### Sketch of the wire-up

```rust,ignore
use std::sync::{Arc, Mutex};
use std::collections::BTreeMap;
use wasmos_runtime_api::{
    ExecutionContext, HostCallContext, HostImports, Runtime, RuntimeError,
    RuntimeResult, WasiEnvironment, host_iface,
};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

/// In-memory backing for `zerofs:component/object-store@0.1.0`.
#[derive(Default)]
pub struct MemoryObjectStore {
    items: Mutex<BTreeMap<String, bytes::Bytes>>,
}

#[host_iface]
impl MemoryObjectStore {
    async fn get(
        &self,
        _ctx: &mut HostCallContext<'_>,
        path: String,
    ) -> RuntimeResult<Result<Vec<u8>, StoreError>> {
        let items = self.items.lock().unwrap();
        Ok(items.get(&path)
            .map(|b| b.to_vec())
            .ok_or_else(|| StoreError::NotFound(path)))
    }

    async fn put(
        &self,
        _ctx: &mut HostCallContext<'_>,
        path: String,
        data: Vec<u8>,
        _mode: PutMode,
    ) -> RuntimeResult<Result<PutResult, StoreError>> {
        self.items.lock().unwrap()
            .insert(path, bytes::Bytes::from(data));
        Ok(Ok(PutResult { e_tag: None, version: None }))
    }
    // … 12 more methods; see zerofs-wasm/guest/wit/world.wit
    // for the full surface.
}

/// A wasmos consumer wiring:
///
///   1. Composed `.wasm` from wasmos-compose (zerofs guest + v86 consumer).
///   2. In-memory `MemoryObjectStore` behind `zerofs:component/object-store@0.1.0`.
///   3. Standard `WasiEnvironment` for wasi:cli/http.
async fn instantiate_v86_with_zerofs(
    composed_wasm: bytes::Bytes,
    machine_disk_preopen: (std::path::PathBuf, String),
) -> anyhow::Result<()> {
    let rt: Arc<dyn Runtime> = Arc::new(
        WasmtimeV48Runtime::new(Default::default())?
    );
    let component = rt.compile_component(
        wasmos_runtime_api::ComponentSource::Bytes {
            bytes: composed_wasm,
            name: Some("v86-with-zerofs".into()),
        },
        Default::default(),
    ).await?;

    let store = Arc::new(MemoryObjectStore::default());
    let imports = HostImports::new()
        .register(
            "zerofs:component/object-store@0.1.0",
            store as Arc<dyn wasmos_runtime_api::HostCall>,
        );

    let env = WasiEnvironment::sandboxed().with_network();
    let ctx = ExecutionContext::new()
        .with_wasi(env)
        .with_host_imports(imports);

    let mut instance = rt.instantiate(&component, ctx).await?;
    match instance.call_wasi_command().await? {
        Ok(()) => Ok(()),
        Err(()) => Err(anyhow::anyhow!("guest returned Err")),
    }
}
```

#### What's still to build

The runtime-api + adapter primitives are all in place. What's
missing is the concrete reference crates + fixture:

1. **`crates/wasmos-object-store-memory`** — a HostCall for
   `zerofs:component/object-store@0.1.0`, in-memory backing.
   Provides the `MemoryObjectStore` sketched above plus the
   WIT-derived Rust types (ObjectMeta, StoreError, PutMode,
   PutResult, Precondition, PutReq, GetRangeReq) with
   `#[derive(WitRecord)]` / `#[derive(WitVariant)]`.
2. **A `WasmosComposeRecipe` example** at
   `examples/v86-with-zerofs/` — the plan input to
   `wasmos_compose::compose()` that wires the two components
   together plus a small `fshost-consumer`-style test guest.
3. **An integration test** that compiles the example, exercises
   `read-file` / `write-file` through the composed
   wasi:filesystem, and asserts the object store received the
   expected writes.

Each is a self-contained chunk. When a wasmos workload actually
needs object-store-backed filesystem for a guest, this is the
starting point — no runtime-api additions required, only
concrete crates that use the primitives already in place.

## Order of execution

The natural sequence — all landed in one session (2026-09-16):

1. **A** — execd port to wasmos-runtime-api. Landed as commit
   `76ef8db1`; all 6 `webmachine-execd/tests/wasm_backend.rs`
   integration tests pass, including the spinning-guest interrupt
   acid test (proves `EpochCallback` + `RuntimeConfig::epoch_tick_period`
   deliver cooperative yield on par with the previous wasmtime
   epoch bumper).
2. **B** — workspace-level wasmtime dep dropped from
   `wasm-machine/Cargo.toml`. `v86-fs-host` stays as-is (still
   pins 47.0.2 to match its `zerofs-host` sibling, but that's a
   private coupling — not a workspace concern). No zerofs-host
   bump needed at this stage; if a workload eventually wants
   v86-fs-host to consume through the wasmos runtime seam too,
   that's an additional follow-on tracked separately.
3. **C** — the consolidation doc's "wasmtime pins kept divergent
   by nesting" note was updated to reflect that the divergence
   is gone (only the per-crate v86-fs-host ↔ zerofs-host coupling
   remains).

## Outcome

- webmachine-execd un-excluded from the wasm-machine workspace and
  building through wasmos-runtime-api.
- wasm-machine's workspace-level `[workspace.dependencies]` no
  longer carries any wasmtime pin.
- The consolidation-doc rationale for keeping wasm-machine nested
  is now "per-workspace convention" (matches every other peer),
  not "wasmtime version divergence" (which no longer applies).
