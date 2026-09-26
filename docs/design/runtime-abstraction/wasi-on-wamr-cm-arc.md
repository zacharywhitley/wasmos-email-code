# WASI on wamr-cm arc — roadmap §A1 (2026-09-26 → open)

**Scope:** `roadmap-post-second-adapter.md` §A1. Highest-leverage
single item on the post-second-adapter roadmap: without WASI in
wamr-cm, the `SelectedRuntime` feature-flag swap works
mechanically but every real consumer's guest hits
`MissingImport` at instantiate time (documented as friction-
ledger entry "wamr-cm doesn't ship WASI").

**Rationale:** vtpm-wasm, hwtpm-host, pkcs11-bridge/harness,
girder, tvm-wasm — every one imports at least some `wasi:*`
interface today. The A3 scaffolding arc lands the feature-flag
toggle at the Cargo layer; A1 lands the actual capability that
makes the toggle useful at runtime.

## Two paths (per roadmap)

### A1a — wamrx built-in WASI-preview1 (fast unblocker)

wamrx (via wamr-rust-sdk `WasiCtxBuilder` + `Module::set_wasi_context`)
exposes WAMR's own wasi-preview1 support. Preview2 guests (the
common wit-bindgen 0.3x+ shape) need a preview1↔preview2 shim
on top — either wasmos's own or wasi-adapter's.

### A1b — wasmos-native WASI-via-HostCallbacks (correct)

Each `wasi:*` interface is a wasmcm-runtime `HostCallback`
dispatching to tokio-fs / hyper / std::env / etc. Shape-honest
for preview2 (matches how the wasmtime adapter hosts WASI via
`wasmtime-wasi`). More code but stays inside the wasmos-runtime-api
trait discipline.

## A1a implementation recon (Slice 0)

### Data-flow (adapter side)

- Consumer builds `ExecutionContext` via
  `.with_wasi(WasiEnvironment::sandboxed().with_env(...)
   .with_preopen(...))`
- Consumer calls `runtime.instantiate(&component, ctx).await`
- wasmos-runtime-wamr-cm's `WamrCmRuntime::instantiate` calls
  `sdk::instantiate` which currently DROPS `context.wasi` on the
  floor (`context.host_imports` and `context.consumer_state` are
  the only fields extracted).

### Wiring changes required

1. **`runtime/wamr-cm/src/sdk.rs`** — thread `WasiEnvironment`
   through the mpsc Cmd::Instantiate. Extract `context.wasi`
   alongside `context.host_imports`, put a
   `wasi_env: Option<WasiEnvironment>` field on the Cmd variant.

2. **wasm-cm/hosts/wamr-cm — Session-3+ wamrx WASI wiring.**
   The `wasm_runtime_init_libc_wasi` call is behind
   `wamr_rust_sdk::module::Module::set_wasi_context(WasiCtx)`.
   This must happen on the fresh module (built in the re-load
   branch of `host_engine_impl.rs::instantiate`) BEFORE
   `Instance::new_with_args`. Changes:
   - Add `WamrEngine::set_wasi_ctx(ModuleHandle, WasiCtx)` verb
     that stashes a `WasiCtx` on the module's row in the tables.
   - In the re-load block, if a `WasiCtx` is stashed, call
     `fresh.set_wasi_context(ctx)` after `from_buf` and before
     `Instance::new_with_args`.

3. **wasmos → wamrx translation** — a small `translate_wasi_env`
   helper somewhere in wamr-cm that maps:
   - `WasiEnvironment.args` → `WasiCtxBuilder::set_arguments`
   - `WasiEnvironment.env` (Vec<(String, String)>) →
     `WasiCtxBuilder::set_env_vars` (Vec of `KEY=VALUE`)
   - `WasiEnvironment.preopens` (Vec<Preopen>) →
     `WasiCtxBuilder::set_pre_open_path(real, mapped)`
   - `WasiEnvironment.allow_network` +
     `.allow_ip_name_lookup` → `WasiCtxBuilder::set_allowed_address`
     + `set_allowed_dns` (wamrx has these; policy TBD)

4. **Unsupported WasiEnvironment surfaces (Slice 1)** —
   - `capture_stdout` / `capture_stderr` — WAMR's preview1
     stdio has no hook here; caller opts into these via wasmos
     but wamr-cm cannot honor them at Slice 1. Return
     `CapabilityUnavailable` or silently ignore + log — pick a
     convention. Recommended: silently ignore with a
     `wasmcm-cm-host-wamr` diagnostic.
   - `stdio_sink` — same story.
   - `inherit_stdin/stdout/stderr` — WAMR inherits by default;
     leaving false means the guest's stdio is closed which
     requires additional wamrx wiring (or accepts the WAMR
     default). Document the divergence.

### Preview2 shim (Slice 2)

Wit-bindgen 0.36+ emits preview2 imports (`wasi:cli/environment@0.2.0`
etc). WAMR's built-in support is preview1
(`wasi_snapshot_preview1`). Two options:
- **Bundle wasi-adapter.wasm at compile time.** The
  Component Model has a "preview1→preview2" adapter
  (bytecodealliance/wasi-adapter) that consumers link against.
  We can bundle it and wac-compose it with the guest at
  compile_component time.
- **Own shim.** Write a preview1→preview2 wrapper in the CM
  layer that satisfies preview2 imports by calling into
  preview1 core imports. More work; more portable across
  wamrx versions.

Recommended: bundle upstream adapter, ship it in
`wasm-cm/hosts/wamr-cm/adapters/wasi-preview1-shim.wasm` or
similar. Adapter is ~200 KB; not tiny but not prohibitive.

### Testing

- Unit test: `translate_wasi_env` mapping.
- Integration test in `runtime/wamr-cm/src/lib.rs`: instantiate
  a minimal preview1 component (or WAT built with WASI
  imports) with args + env, call an export that reads them,
  verify.
- Later (Slice 3+): promote the vtpm-wasm smoke from
  Skipped-on-wamr-cm to actual verify. Needs the preview2
  shim landed first.

## A1b implementation recon (Slice 0 — future arc)

Native path: each `wasi:*` interface is a
`wasmcm_runtime::ImportedInstance::HostCallback` whose
dispatch body invokes wasmos-native syscall wrappers
(tokio::fs / hyper / std::env / etc). Shape-honest for
preview2 without a shim.

Scope estimate: 2-3 weeks. Each of the preview2 interfaces
(`wasi:cli`, `wasi:filesystem`, `wasi:sockets/*`, `wasi:http`,
`wasi:clocks`, `wasi:random`, `wasi:io`) needs its own
HostCallback dispatch table + wire-marshalling. That's
easily 15+ new dispatch surfaces.

Prerequisite for a1b: A1a shipped as proof-of-concept +
observation of which preview2 surfaces real workloads
actually touch (guides the priority order for A1b's per-
interface implementation).

## Estimated size

- **A1a Slice 1** (thread WasiEnvironment through mpsc + wamrx
  translation, args/env/preopens only): 1-2 days.
- **A1a Slice 2** (preview1↔preview2 shim): 2-3 days.
- **A1a Slice 3** (vtpm-wasm smoke green on wamr-cm end-to-end):
  1-2 days.
- **A1a total:** ~1 week.
- **A1b (all preview2 interfaces via HostCallbacks):** 2-3
  weeks after A1a lands.

## Slice order

- **Slice 0 (this doc)** — recon + plan.
- **Slice 1 — WasiEnvironment mpsc threading + wamrx
  translation.** Extract `context.wasi` in `sdk::instantiate`,
  add `wasi_env` field on `Cmd::Instantiate`. Implement
  `translate_wasi_env` mapping. Add
  `WamrEngine::set_wasi_ctx` verb on the host-engine trait.
  Unit test for the translation. Guest-side end-to-end deferred
  to Slice 2.
- **Slice 2 — preview1↔preview2 shim.** Bundle
  `wasi-preview1-shim.wasm` from bytecodealliance/wasi-adapter;
  compose at compile_component time when the guest imports
  preview2. Integration test with a minimal preview2 guest.
- **Slice 3 — vtpm-wasm smoke on wamr-cm.** Un-ignore the
  vtpm-wasm smoke test. Debug what fails, close the last gaps.
  Update friction-ledger "wamr-cm doesn't ship WASI" entry
  status.
  - **Sub-slice 3a (LANDED 2026-09-26, commit `476a87643`):**
    version-agnostic WASI dispatch (`default_wasi_import_for`
    matches base names across `@0.2.x` point releases) +
    auto-injection in `sdk::instantiate` when `wasi_env.is_some()`
    + trap-on-invocation stubs (`wasi_stub_for`) for `wasi:*`
    interfaces without a native handler yet. Vtpm-wasm smoke now
    clears the MissingImport wall and advances to the
    `wamr-cm-host` cross-module `CoreFunc/Sdk` gap
    (see friction-ledger entry
    "wamr-cm-host doesn't wire cross-module CoreFunc imports").
    That gap is orthogonal to WASI and blocks 3b.
  - **Sub-slice 3b (BLOCKED on the CoreFunc/Sdk gap):**
    end-to-end vtpm-wasm smoke green through wamr-cm. Requires
    wamr-cm-host to wire `ExternBinding::CoreFunc(fh)` bindings
    whose `fh` points to a `WamrFunctionRef::Sdk` (a module's
    export used as another module's import) — a wamrx thunking
    layer around `wasm_runtime_call_wasm_a`. Own arc when it
    opens.
- **Slice 4 — A1b arc opens.** Native HostCallback dispatch
  for each preview2 interface, one at a time, in the order the
  real consumer workloads demand.

## Cross-references

- Post-second-adapter roadmap: `roadmap-post-second-adapter.md` §A1
- Friction ledger: `docs/design/database-api/friction-ledger.md`
  entry "wamr-cm doesn't ship WASI"
- wamr-rust-sdk WasiCtxBuilder:
  `$CARGO_HOME/git/checkouts/wamr-rust-sdk-*/src/wasi_context.rs`
- Bytecodealliance wasi-adapter (preview1↔preview2):
  https://github.com/bytecodealliance/wasi-adapter
