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

## D. Toolchain gating on the zerofs-host bump (2026-09-16 finding)

An attempt during the 2026-09-16 session to bump `zerofs-host` +
`v86-fs-host` from wasmtime `=47.0.2` to `=48.0.1` (option "fork
zerofs-host" from B above) revealed that `~/git/zerofs-wasm/`
pins rustc `1.93.0` (through the ambient toolchain the user's
shell resolves to when inside that directory tree — no
`rust-toolchain.toml` was found), while wasmtime `48.0.1`'s
crates require rustc `>= 1.95.0`. The bump therefore requires
a rustc bump on the zerofs-wasm side first — a toolchain-scope
decision beyond a routine dep bump.

The v48 `wasm-machine`-side pieces (fuel capability, WasiStdinPipe,
webmachine-execd port) all landed with wasmtime 48.0.1 through the
wasmos-runtime-wasmtime-v48 adapter; v86-fs-host stays at
wasmtime 47.0.2 privately, and the wasmos workspace neither
builds nor tests it. If a wasmos consumer eventually needs
v86-fs-host (e.g. a machine that must serve a real filesystem
through a wasmos-runtime-api boundary rather than through raw
wasmtime), the sequence is:

1. Coordinate a zerofs-wasm rustc bump (1.93 → 1.95+).
2. Bump `zerofs-host` and every workspace member of zerofs-wasm
   to wasmtime `=48.0.1`.
3. Bump `v86-fs-host`'s pin the same way.
4. Optionally port v86-fs-host onto `wasmos-runtime-api` — this
   needs a new runtime-api primitive for cross-interface
   bindgen `with:`-mapped resource sharing (today
   `wasmtime::component::bindgen!` is the only surface that
   ties `wasi:filesystem`'s streams to `wasi:http`'s streams,
   which is v86-fs-host's whole reason to exist). That's a
   real API design exercise, not a mechanical port.

Until then, v86-fs-host is a dormant, off-workspace crate — no
active build, no wasmos consumer, no drift risk.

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
