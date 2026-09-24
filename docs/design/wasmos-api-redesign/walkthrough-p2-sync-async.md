# Priority 2 walkthrough — sync/async/preemption unification

**Companion to** [`ledger.md`](./ledger.md), [`walkthrough-p1-wasi-capability.md`](./walkthrough-p1-wasi-capability.md), and [`walkthrough-p1-wasi-capability-sqlink.md`](./walkthrough-p1-wasi-capability-sqlink.md).

The ledger identified Priority 2 as sync/async/preemption bifurcation: three registration APIs (`HostImports::register` for async, `HostImports::register_sync` for sync, `Instance::install_preemption_handler` + `Instance::call_export_preemptible` for cooperative preemption), a config knob (`RuntimeConfig::sync_dispatch`), and six sync-shaped sibling types (`SyncHostCall`, `SyncHostCallAdapter`, `SyncHostCallBuilder`, `SyncMethodHandler`, `SyncTypedMethodHandler`, `SyncTypedMethodEntry`). Design doc §14 argues the split shouldn't exist: "Do not expose Wasmtime's sync/async bifurcation as the WasmOS programming model."

This walkthrough tests §14 against the evidence: does the three-way split reflect a real semantic difference, or is it wasmtime's `add_to_linker_async` vs `add_to_linker_sync` leaking upward under different names?

**Headline finding.** The three-way split is **not one axis** — it is **three orthogonal axes** that the current API accidentally braids together. `sync_dispatch` reflects a real wasmtime engine constraint (`Store<T>::async_required`) that the consumer inherits when it brings its own engine; the `register` vs `register_sync` split is a **perf optimization** the consumer chooses independently; preemption is a **separate primitive** with only one live consumer (wasm-continuity) and belongs in its own arc. §14's "one unified `instance.call(…)`" is right in spirit for guest export dispatch but WRONG as a claim about host handler registration — the async/sync body distinction there is a genuine semantic difference (does the handler have wakeable I/O?) that the abstraction should surface, not hide. What CAN unify: fold `sync_dispatch` into per-runtime derivation from consumer intent, drop the standalone `SyncHostCall` public trait in favour of `#[host_iface(sync)]` sugar, retire preemption as a distinct Priority 2 target.

---

## 1. Site inventory (Step 1)

### 1.1 Async registration path (`HostImports::register`)

| Location | Consumer | Note |
|---|---|---|
| `feature-creature/crates/host-wasmtime/src/main.rs:308` | feature-creature | Ported to wasmos-runtime-api (see wasmos:483e3baa). Registers a `ValidateHost` async HostCall. |
| `girder/crates/girder-wasmtime/src/actor_host_wasmos.rs:509` | girder | `build_actor_host_imports_composite`: registers `ActorHostWasmos::new()` on `girder:actor/host@0.1.0`. Async because girder's actor loop is tokio-backed. |
| `girder/crates/girder-wasmtime/src/lib.rs:669,918,1369,1484` | girder | `merged.register(iface, handler)` — merging extras injected via `add_host_imports` hook. |
| `wasmos/crates/wasmos-runtime-cli/src/main.rs:248` | wasmos-runtime-cli | Async handler for CLI-driven guest runs. |
| `wasmos/crates/*` (cognition-ort-wasmos-satisfier + siblings) | ML satisfiers | 4 crates (cognition-ort, cognition-openvino, cognition-executorch, cognition-litert) each expose a `build_host_imports()` returning `HostImports::new().register(iface, backend)` — async because ML inference genuinely does async I/O (model loading, device transfer). |
| `fortunecookie/runtime/crates/fc-authz-wasi/src/wasmos_bindings.rs:1252,1441,1527,1835,+more` | fortunecookie tests | 4 test sites — `HostImports::new().register(...)` for the async-only bindings. |

Async live count in production code: **feature-creature (1) + girder (5) + wasmos-runtime-cli (1) + cognition (7) + wasmos-object-store test fixtures (2) = ~16 sites across 6 consumers.**

### 1.2 Sync registration path (`HostImports::register_sync`)

| Location | Consumer | Note |
|---|---|---|
| `fortunecookie/runtime/crates/fc-broker-attenuation-host/src/lib.rs:210` | fortunecookie broker | `imports.register_sync(INTERFACE_NAME, self)` — the broker's own `install_into` returns a `HostImports`. |
| `fortunecookie/runtime/crates/fc-broker-fs-host/src/lib.rs:205` | fortunecookie broker | Same shape. |
| `fortunecookie/runtime/crates/fc-broker-http-host/src/lib.rs:238` | fortunecookie broker | Same shape. |
| `wasmos/crates/wasmos-artifact-service-host/src/abstraction.rs:133` | wasmos-artifact-service | `imports.register_sync(INTERFACE_NAME, self)` for the artifact service. |
| `wasmos/crates/wasmos-host-network/src/abstraction.rs:64` | wasmos-host-network | Same pattern. |
| `wasmos/crates/wasmos-host-terminal/src/abstraction.rs:114` | wasmos-host-terminal | Same. |
| `wasmos/crates/wasmos-compose-host/src/{lib.rs:477, plan_handler.rs:472}` | wasmos-compose-host | 2 sites. |
| `girder/crates/girder-wasmtime/src/control_ctl_wasmos.rs:196` | girder | `HostImports::new().register_sync("girder:host/ctl@0.1.0", ControlCtlHost::new(...))` — control-ctl branch chose sync because the driver interface has no wakeable I/O. |
| `ducklink/crates/ducklink-host/src/driver_exec.rs:386` | ducklink | `HostImports::new().register_sync(EXEC_IFACE, DriverExecHost)`. |
| `ducklink/crates/ducklink-host/src/lib.rs:3954,11302-11306,12533` | ducklink | 7 sites — SpiHost, TvmBytesHost, TvmManagerHost, CoreHostExtensionLoaderHost, ExtensionLoaderHooksHost, CallbackDispatchHost, CliDatabaseHost. All sync bodies. |
| `sqlink/host/src/wasmos_tvm.rs:664-666` | sqlink | 3 sites for tvm:memory hosts. |

Sync live count in production code: **fortunecookie brokers (3) + wasmos-* service crates (~7) + girder (1) + ducklink (8) + sqlink (3) = ~22 sites across 8 consumers.**

### 1.3 Preemption path

| Location | Consumer | Note |
|---|---|---|
| `wasm-continuity/crates/wasm-continuity-preemption-wasmos/src/lib.rs:209` | wasm-continuity | `.install_preemption_handler(module, name, SubstrateHandlerAdapter { inner: handler })` |
| `wasm-continuity/crates/wasm-continuity-preemption-wasmos/src/lib.rs:302` | wasm-continuity | `call_export_preemptible` invocation reference. |

Preemption live count: **1 consumer**, 1 invocation site. Every other reference in the codebase is trait/adapter surface (`runtime/api/src/runtime.rs:474-522`, `runtime/wasmtime/v48/src/instance.rs:737-779`, `runtime/wasmtime/edge/src/instance.rs:119-147`).

### 1.4 `RuntimeConfig::sync_dispatch` opt-in

| Location | Consumer | Note |
|---|---|---|
| `ducklink/crates/ducklink-runtime/src/extension.rs:6372` | ducklink | `.with_sync_dispatch(true)` when building a `WasmtimeV48Runtime::from_engine(caller_engine, ...)` — the extension-loader path receives a caller-owned wasmtime Engine that was built without `wasm_component_model_async`, so the adapter MUST use sync APIs to satisfy the store's `async_required=false` invariant. |
| `ducklink/crates/ducklink-host/src/lib.rs:11248` | ducklink | `.with_sync_dispatch(true)` for the in-process CLI harness — same reason: the CLI Runtime is built from a caller-shared engine. |

Live consumer sites of `sync_dispatch`: **2 (both in ducklink, both explaining `from_engine` reuse).** All 4 other sites (`runtime/wasmtime/v48/tests/sync_dispatch_from_engine.rs`) are tests.

### 1.5 `#[host_iface]` / `#[host_iface(sync)]` macro sites

Distinct wire-level flavour but the **user-facing choice is the same knob** — the macro emits `impl HostCall` when unmarked and `impl SyncHostCall` when marked `sync`. Roll-up:

- `#[host_iface(sync)]` sites: **~40** across 20+ files (fortunecookie brokers, wasmos-* service crates, girder control_ctl, ducklink extension_wasmos, sqlink wasmos_imports, wasm-cm, most test files).
- `#[host_iface]` (async default) sites: **~55** across ~19 files (wasm-cm hosts/wasmos-cm/core_engine, wasmos-object-store-{memory,disk}, wasmos-artifact-service, girder control_ctl mix, most API tests).

### 1.6 Third path — `sync_bridge::install_stateless_host_call` on raw Linker

Not covered by the ledger but discovered here: **`wasmos_runtime_wasmtime_v48::sync_bridge` + `sync_bridge_resource`** expose functions that install a `SyncHostCall` directly onto a caller-owned `wasmtime::component::Linker<S>` — bypassing `HostImports::register_sync`. Used by:

| Location | Note |
|---|---|
| `fortunecookie/runtime/crates/fc-runtime-wasmtime-v48/src/wasmos_install.rs:90,107,124,156,195` | 5 `install_*_via_wasmos` functions (grants, registry, signatures, context, requests) — each takes a caller-owned Engine + Linker + Component, installs the `SyncHostCall` via `sync_bridge::install_stateless_host_call` OR `sync_bridge_resource::install_host_call_multi`. |

This is a **fourth API** that the ledger's "three registration methods" undercount missed. It's used only by consumers that already own a raw Linker for their own reasons — the fortunecookie in-place executor path is the sole live example.

---

## 2. Registration-choice audit (Step 2)

Grouping sites by the REASON the consumer picked what — not by which API they called. The §30 translation:

| Reason cluster | Which API? | Sites | Would a different API work? |
|---|---|---|---|
| **R1 — Handler body has no wakeable I/O (pure compute / already-loaded state / mutex-guarded sync work).** | `register_sync` (or `#[host_iface(sync)]`) | fortunecookie brokers (attenuation, fs, http, registry), wasmos-artifact-service, wasmos-host-network, wasmos-host-terminal, wasmos-compose-host, girder control_ctl, ducklink SpiHost / TvmBytesHost / TvmManagerHost / etc., sqlink tvm hosts | Yes — same body could compile as `async fn call { sync_body }` and register via `register`. Cost: adapter would drive it through the async dispatch which under `sync_dispatch: true` panics on `Poll::Pending`. So the "different API works" is CONDITIONAL on runtime config, not free. **Real signal: sync is a perf optimization + a genuinely-sync semantic.** |
| **R2 — Handler body has real async I/O (tokio-backed work, ML model load, device transfer, network fetch).** | `register` (async) | cognition-ort/openvino/executorch/litert satisfiers, girder actor_host_wasmos, wasmos-runtime-cli, feature-creature (validation calls `compile_module.await`) | No — a sync body cannot express `.await` on a wakeable primitive. **Real signal: async is semantically necessary here.** |
| **R3 — Consumer owns its own `wasmtime::Engine` built without `wasm_component_model_async` and cannot switch.** | `sync_dispatch: true` config + `register_sync` (or the third `sync_bridge` path) | ducklink extension.rs (extension-loader shim on caller-shared engine), ducklink-host lib.rs (CLI harness on shared engine), fortunecookie wasmos_install (all 5 sites — caller-owned Engine + Linker) | No — `store.async_required` is set at engine construction; switching to async host handlers on that store fails with wasmtime's "requires *_async" error. **Real signal: `sync_dispatch` reflects a wasmtime store-shape constraint the consumer inherits from its caller.** |
| **R4 — Consumer needs cooperative preemption (yield-injection at export boundaries + trap-shaped early exit).** | `install_preemption_handler` + `call_export_preemptible` | wasm-continuity | No — preemption is a distinct primitive: a separately-installed callback fires on `wasm-continuity:substrate/yield` import calls, threading state through `PreemptionOutcome::Preempted` back to the caller. Neither `register` nor `register_sync` produce that shape. **Real signal: preemption is orthogonal to sync/async dispatch — it's a scheduling primitive.** |
| **R5 — Consumer merges extras injected by an external hook.** | `register(iface, handler)` where `iface` + `handler` came from someone else's `HostImports::iter()`. | girder `.add_host_imports(extras)` → 3 sites `merged.register(iface.to_string(), handler.clone())`. | Registration API is dictated by whatever the injected handler was — the consumer here is a passive merger. **Real signal: R5 is derivative of R1/R2; the mixer inherits the callee's choice.** |

Five distinct REASON clusters underneath the three (technically four with R5) APIs. Two of the five (R1 + R2) really are the sync-vs-async choice §14 wants to abolish. Two (R3 + R4) are orthogonal axes the ledger's summary conflated. One (R5) is passthrough.

---

## 3. Semantic-vs-adapter analysis (Step 3)

Direct test of §14's claim, one reason cluster at a time:

**R1 (sync body, no wakeable I/O).** §14 wants these expressed as async bodies that happen to complete on first poll — the `SyncHostCallAdapter` already does this internally (`impl HostCall for SyncHostCallAdapter { async fn call { self.inner.call(...) /* returns Ready */ } }`). The public `register_sync` + `SyncHostCall` trait exist only as ergonomic sugar so consumers don't write `async fn call { sync_body }`. **Verdict: semantic difference is real (there IS a difference between "returns Ready on first poll" and "yields to executor"), but the API-level split is redundant with `#[host_iface(sync)]`.** The macro can generate the wrap; the standalone trait is public surface that doesn't need to be.

**R2 (async body, real I/O).** These are genuinely async. Not open to unification. §14's "one unified `instance.call(…)`" doesn't apply here because it's about *guest export* dispatch, not host handler bodies. **Verdict: async is load-bearing here.**

**R3 (`sync_dispatch` config).** This is the leak §14 misidentifies. It's not "wasmtime's sync/async bifurcation exposed" — it's the consumer TELLING the adapter that its caller-provided engine was built sync. The adapter needs to know this to pick `add_to_linker_sync` vs `add_to_linker_async` and `linker.instantiate` vs `linker.instantiate_async`. Absent the flag the adapter would guess wrong. **Verdict: `sync_dispatch` is honest about a real inherited constraint. Hide it — the adapter can DERIVE it from the engine's `Config::async_support` at `from_engine` time.** The knob was originally added as an explicit consumer opt-in during migration; the constraint could be auto-detected.

**R4 (preemption).** Preemption is a scheduling primitive, not a dispatch primitive. It's async under the hood (`call_export_preemptible` is `async fn`), but the semantics — yield-callback fires on a specific WASI-like import, PreemptionOutcome carries preemption vs trap vs value distinction — have nothing to do with the sync/async question. **Verdict: retire preemption from the Priority 2 scope. It belongs in its own arc; there is no evidence for unifying it with sync/async dispatch.**

**R5 (passthrough).** Not a semantic decision; passes through whatever registered. Excluded from the analysis.

**§14 verdict:** the "one unified API" claim is **partially right**. R2 is unifiable with the async default. R1 is unifiable via `#[host_iface(sync)]` sugar without keeping `SyncHostCall` as a public standalone trait. R3 is unifiable via auto-detection from the caller's engine. R4 is a separate concept and should be excluded from the Priority 2 target. So the walkthrough proposes a **narrower unification** than §14: keep the async default handler shape; retire the standalone sync public surface; auto-derive sync_dispatch; scope preemption out.

---

## 4. Candidate unified shape (Step 4)

English, not Rust.

**S1 — One public registration API: `HostImports::register(iface, handler)`, where `handler: Arc<dyn HostCall>`.**

Consumers with sync bodies use `#[host_iface(sync)]` (already exists — 40 live uses). The macro generates the `SyncHostCallAdapter` wrap internally. From the consumer's perspective:

```rust
#[host_iface(sync)]  // classifier sees sync body; wraps automatically
impl MyHost {
    fn method(&self, ...) -> Result<...> { ... }
}

let imports = HostImports::new().register(IFACE, Arc::new(MyHost));
```

Effect: `register_sync` retires as pub. `SyncHostCall`, `SyncHostCallBuilder`, `SyncMethodHandler`, `SyncTypedMethodHandler`, `SyncTypedMethodEntry`, `SyncHostCallAdapter` retire as pub OR downgrade to `pub(crate)` visible only to the macro and adapter. Site cost: 40 macro sites unchanged; 22 explicit `register_sync` call sites move to `register`.

**S2 — `sync_dispatch` config knob DERIVED, not asked.**

`WasmtimeV48Runtime::from_engine(engine, config)` inspects the passed-in engine at construction time: if `engine.config().async_support() == false`, set the adapter's internal sync-dispatch flag. If `true`, use async. The `config: RuntimeConfig` parameter loses its `sync_dispatch: bool` field; a validator refuses `sync_dispatch: true` with `Config::async_support: true` at construction (currently a runtime error deep inside `add_to_linker_*`).

Effect: ducklink extension.rs:6372 stops passing `.with_sync_dispatch(true)` explicitly. The adapter reads it from the engine. Same behaviour, one fewer knob on the consumer surface.

**S3 — Preemption is a separate priority arc, not part of Priority 2.**

`Instance::install_preemption_handler` and `call_export_preemptible` stay as-is. Any future unification (e.g. folding preemption into a broader "scheduling" concept) belongs in its own walkthrough.

**S4 — `sync_bridge::install_stateless_host_call` (the fourth path in fortunecookie) is the honest §23 escape hatch.**

Same shape as Priority 1's `wasmos-runtime-wasmtime-v48::wasi::build_wasi_ctx` — consumers that own a raw `wasmtime::component::Linker<S>` and want a `SyncHostCall` installed on it use the adapter's public helper. It cannot be hidden without hiding the raw Linker itself, which is not Priority 2's scope. Document it as engine-specific (already lives in the v48 adapter crate), don't try to hide.

---

## 5. Friction-disappearance verification (Step 5)

Site-by-site walk. Can each site be written without picking sync vs async as a wasmtime-shape choice under the S1-S4 shape?

| # | Site | Under sketch, unified? | Notes |
|---|---|---|---|
| 1 | feature-creature main.rs:308 (async) | **Yes** — already `register`. No change. | Baseline. |
| 2 | girder actor_host_wasmos.rs:509 (async) | **Yes** — already `register`. No change. | Baseline. |
| 3 | girder lib.rs:669,918,1369,1484 (async merge) | **Yes** — merge is over `HostImports::iter()` regardless of underlying dispatch. | R5. |
| 4 | wasmos-runtime-cli main.rs:248 (async) | **Yes** — already `register`. | Baseline. |
| 5 | cognition-*-satisfier build_host_imports (async) | **Yes** — already `register`. | Baseline. |
| 6-8 | fortunecookie fc-broker-{attenuation,fs,http}-host `imports.register_sync(INTERFACE_NAME, self)` | **Yes** — call becomes `imports.register(INTERFACE_NAME, Arc::new(self))`. The `#[host_iface(sync)]` on the impl handles the wrap. | 3 sites, 3-line change each. |
| 9-13 | wasmos-artifact-service, wasmos-host-network, wasmos-host-terminal, wasmos-compose-host (2), same pattern | **Yes** — same fix. | 5 sites. |
| 14 | girder control_ctl_wasmos.rs:196 (sync) | **Yes** — same fix. | 1 site. |
| 15-22 | ducklink `register_sync` × 8 | **Yes** — same fix. 8 sites, mechanical rewrite. | The `#[host_iface(sync)]` attributes stay; only the registration call changes. |
| 23-25 | sqlink wasmos_tvm.rs:664-666 | **Yes** — same fix. | 3 sites. |
| 26 | ducklink extension.rs:6372 `.with_sync_dispatch(true)` | **Yes** — deletion. Adapter auto-detects from engine. | Under S2. |
| 27 | ducklink-host lib.rs:11248 same | **Yes** — deletion. | Under S2. |
| 28-32 | fortunecookie fc-runtime-wasmtime-v48/wasmos_install.rs — 5 `install_*_via_wasmos` sites calling `sync_bridge::install_stateless_host_call` | **No** — but this is S4 (escape hatch), documented as engine-specific. Not counted as friction. | The consumers here own a raw Linker; unifying with the wasmos-native path requires them to give up their Linker, which is a larger refactor than Priority 2. |
| 33 | wasm-continuity preemption sites | **N/A** — S3 excludes preemption. | Separate arc. |

**Sites where the abstraction breaks:** zero (excluding S3 preemption which is excluded by scope and S4 escape hatch which is honest engine-specificity). Every registration site becomes `register(iface, Arc::new(handler))` with sync-body handlers keeping their `#[host_iface(sync)]` attribute for the perf wrap. `sync_dispatch: bool` disappears from `RuntimeConfig` and is derived. Preemption stays orthogonal.

---

## 6. Preemption axis (Step 6)

The ledger flagged preemption as part of the "sync/async/preemption bifurcation" — same Priority 2 bucket. The evidence disagrees:

- **1 live consumer** (wasm-continuity), **1 invocation site** in production code.
- The primitive is `async fn install_preemption_handler` + `async fn call_export_preemptible` — both already async. There is no sync-preemption sibling.
- The primitive's SEMANTIC (yield-injection + trap-shaped exit) is completely orthogonal to whether the handler bodies wired to it are sync or async.
- Retiring preemption would require redesigning the yield-import wiring, the PreemptionOutcome enum, the AlwaysContinue / FreezeAfterN test helpers, and the wasm-continuity-preemption-wasmos consumer — a much bigger scope than the P2 unification.

**Verdict:** preemption is a **separate arc**. Do not scope it into Priority 2 code work. If a second preemption consumer surfaces later, revisit whether the primitive should be redesigned (right now the design doc §14 gives no reason to change it — the ONE consumer's shape is exactly what preemption exists for).

**Similarly, `sync_dispatch: bool` on RuntimeConfig should be its own micro-arc**, not folded under §14's "no bifurcation" banner. It's a config-derivability decision, not a dispatch-model decision. Ship it separately if a Priority 2 code sketch happens.

---

## 7. What this walkthrough did NOT resolve

Open questions before Phase 2 code work:

1. **`SyncHostCallBuilder` public API removal.** Retiring `SyncHostCall` as pub is easy — no external consumers name the trait (they use `#[host_iface(sync)]` which routes through it internally). But `SyncHostCallBuilder` MAY have consumers that build a HostCall from named-method handlers rather than the macro. Grep pass: **no live consumer uses `SyncHostCallBuilder`**. All uses are inside `runtime/api` tests and the `HostCallBuilder`/`SyncHostCallBuilder` docstrings. **Safe to make `pub(crate)`.**

2. **`SyncHostCallAdapter` retire path.** Ditto — no live consumer names `SyncHostCallAdapter` (adapter is invoked by `register_sync` internally). Grep pass: fortunecookie `wasmos_bindings.rs` names it once in a doc comment; ducklink `extension_wasmos.rs:47` imports it explicitly. Both cases can migrate to the macro-generated form. **Safe to make `pub(crate)` after those 2 explicit uses drop.**

3. **`sync_dispatch` auto-derivation edge cases.** When a consumer builds `WasmtimeV48Runtime::from_engine`, deriving `sync_dispatch` from `engine.config().async_support()` requires wasmtime to expose that on the `Engine` at runtime. Verify wasmtime 48's public API allows it before committing. If it doesn't, fall back to explicit config knob with clearer documentation.

4. **Third-path retirement (`sync_bridge::install_stateless_host_call`).** The fortunecookie install path exists because fc consumers already own a raw Linker. Retiring the third path means retiring the caller-owned Linker pattern for those consumers, which is a Priority 3 concern (Instance abstraction). **Punt to Priority 3.**

5. **Consumer migration cost.** 22 `register_sync` call sites need mechanical rewrite (call `register` + wrap in `Arc::new`). That's PR-shaped across 5 repos (wasmos, fortunecookie, girder, ducklink, sqlink). Coordinate before landing the API change; sequence deletion of pub `register_sync` last.

---

## 8. Recommended next step

**Verdict: §14 holds partially — the API surface should shrink, but the design doc's framing overstates.**

The three-way sync/async/preemption split is really **three orthogonal axes**:
- **Axis A (sync-vs-async body):** partially cosmetic (`register_sync` → `register` + `#[host_iface(sync)]` sugar); partially real (async bodies genuinely need to await, sync bodies genuinely can complete on first poll). The public API shrinks; the semantic distinction stays visible via the macro attribute.
- **Axis B (`sync_dispatch` config):** derivable from `Engine::config().async_support()`. Remove from the public config; auto-detect at `from_engine` construction.
- **Axis C (preemption):** unrelated to sync/async. Retire from Priority 2 scope; treat as its own arc if it ever needs one.

**Proceed to code sketching Priority 2 with this scope:**

1. **Retire `pub SyncHostCall` + siblings.** Downgrade `SyncHostCall`, `SyncHostCallAdapter`, `SyncHostCallBuilder`, `SyncMethodHandler`, `SyncTypedMethodHandler`, `SyncTypedMethodEntry` to `pub(crate)` or `#[doc(hidden)]`. `#[host_iface(sync)]` continues to route through them internally. ~6 type visibility changes, ~50 lines of API-doc rewrite.
2. **Migrate the 22 `register_sync` call sites** across fortunecookie (3), wasmos-* service crates (7), girder (1), ducklink (8), sqlink (3) to `register(iface, Arc::new(handler))`. Mechanical rewrite. ~22 line changes across 5 repos.
3. **Retire `HostImports::register_sync` after the 22 sites drop.** Delete the pub fn. ~10 lines.
4. **Auto-derive `sync_dispatch`.** Change `WasmtimeV48Runtime::from_engine` to inspect the passed-in engine; drop the `sync_dispatch: bool` field from `RuntimeConfig`. Remove `.with_sync_dispatch(...)` builder. Add a construction-time validator. ~40 lines net.
5. **Falsification test.** Before merging, verify: feature-creature/host-wasmtime unchanged; fortunecookie brokers build with mechanical rewrite only; ducklink extension.rs stops passing sync_dispatch and still passes its cargo test suite; wasm-continuity-preemption-wasmos unchanged.

**Estimated code scope:** ~110 lines net across wasmos + 22 lines × ~5 consumer PRs. Bigger than Priority 1 (which was 103 lines wasmos-side + 22 lines ducklink-side) but still bounded — **days not weeks**, sequenced across 5 consumer PRs.

**Do NOT** attempt to unify preemption in this pass. **Do NOT** retire `sync_bridge::install_stateless_host_call` — it's the honest §23 escape hatch. **Do NOT** attempt §14's "one unified `instance.call(...)`" for guest exports — that's a different problem (Priority 3 Instance abstraction), and the P2 unification here is about host handler registration, not export dispatch.

---

## 9. Code-sketch findings (2026-09-24 addendum + retraction)

**This section was originally a "refute + refuse" verdict against §8's plan. It was wrong.** The reasoning below preserves the surface findings but the operating principle — "measure the code churn at consumer sites" — turned out to be the wrong axis. The user pointed out mid-review: *"why would we need anything from wasmtime 48 directly? We shouldn't be depending directly on the underlying engine."* That reframes everything below. See §9.6 for the corrected verdict; §9.1–9.4 are kept as *observations that misled the initial verdict*.

### 9.1 Wasmtime 48 does not expose `Config::async_support` post-construction — but the check was wrong-scoped

Verified against `~/.cargo/registry/src/index.crates.io-*/wasmtime-48.0.2/src/config.rs`:

- `pub struct Config` (line 159) has no public `async_support` field.
- `Config::async_support(&mut self, enable: bool) -> &mut Self` (line 429) is a builder setter only. No matching getter.
- `Engine::config(&self) -> &Config` (engine.rs:176) returns `&Config`, but the returned `Config` has no way to read whether async_support was flipped on.

**Original conclusion (wrong):** §S2 auto-derivation is not implementable in wasmtime 48.

**Corrected conclusion:** the wasmtime introspection question is only load-bearing on the **`from_engine` escape-hatch path**, where the consumer passes a raw `wasmtime::Engine` in. On the normal `WasmtimeV48Runtime::new(config: RuntimeConfig)` path, the config is wasmos-owned and has its own `async_support` field — derivable from the wasmos API, zero wasmtime dependency needed. The design doc's §1 thesis is precisely that consumers shouldn't need wasmtime introspection; framing the sketch around it is measuring the wrong thing.

### 9.2 `sync_dispatch` — semantic-vs-wire axis revisited

The regression test `runtime/wasmtime/v48/tests/sync_dispatch_from_engine.rs` (46fb1ba6) does surface a legitimate constraint: a consumer that plans to call `SyncInstance::call_export_reentrant` needs the sync wire even if `async_support: true`. That's true.

But it's true **specifically because `SyncInstance::call_export_reentrant` is a wasmtime-shaped concept** — sync-Func-call reentry. Under the design doc's §7 Instance abstraction (Priority 3), that call would go away or route through a wasmos-owned scheduling primitive that hides the sync/async wire underneath. `sync_dispatch: bool` is not an eternal wasmos concept; it's a **workaround for a downstream API that hasn't been redesigned yet**.

For the current API surface, `sync_dispatch` can be **derived from `RuntimeConfig::async_support`** at `WasmtimeV48Runtime::new(config)` construction. Consumers hitting the `SyncInstance` edge case belong on the from_engine escape-hatch path, which explicitly opts out of the portable abstraction — so `sync_dispatch: bool` moves to `WasmtimeV48Tuning` (adapter-native tuning per ADR §17), not `RuntimeConfig` (portable).

### 9.3 `register_sync` migration — wrong target

**Original conclusion (wrong):** post-migration form `register(iface, Arc::new(SyncHostCallAdapter::new(x)))` is longer than `register_sync(iface, x)`, therefore churn.

**Corrected conclusion:** the right migration target is `#[host_iface(sync)] impl` + `register(iface, Arc::new(HostType))` — shorter than either. Consumers who name `SyncHostCallAdapter` directly ARE the leak; measuring the mechanical rewrite as "post-migration" was measuring the wrong migration. The correct comparison is:

- **Current (leaky):** `impl SyncHostCall for TypesHost { ... }` + `.register_sync(IFACE, TypesHost)` (or the manual `Arc::new(SyncHostCallAdapter::new(TypesHost))` pattern at 10 sites in ducklink extension_wasmos.rs)
- **Post-migration (clean):** `#[host_iface(sync)] impl TypesHost { ... }` + `.register(IFACE, Arc::new(TypesHost))`

The post-migration site is a single line and names only wasmos-owned types. That IS the redesign's goal.

### 9.4 10+ hosts to refactor — that's the work, not a reason to skip it

`ducklink-runtime/src/extension_wasmos.rs` names `SyncHostCallAdapter` at 10 sites. Original framing: "not days not weeks, closer to a per-consumer arc, therefore too big." Corrected framing: **that's exactly the consumer-visible wasmtime-shape leak the redesign exists to retire.** Ten `Arc::new(SyncHostCallAdapter::new(XxxHost))` sites in one file is not scope creep — it's ten measurements of the leak, all in one place, all mechanical to migrate.

### 9.5 What the wrong-axis findings actually pointed at

Kept from the retracted verdict, correctly this time:

- **Preemption is orthogonal.** Right — preemption stays out of Priority 2.
- **`from_engine` is an escape hatch.** Right — it's §23 shape, and any consumer using it consciously opts out of the portable API. Its interaction with `sync_dispatch` belongs on the escape-hatch side, not the portable-API side.
- **`register_sync` communicates "my body is sync" as a single verb.** Half-right — the sync-body semantics ARE real; the mistake was thinking `.register_sync` was the right verb-carrying shape. `#[host_iface(sync)]` on the impl block carries that semantic *and* keeps the registration API single-verb.

### 9.6 Corrected verdict — proceed to code sketch on the right axis

Priority 2 code work is worth executing, with the sketch scoped to:

- **A. `WasmtimeV48Runtime::new` auto-derives `sync_dispatch` from `RuntimeConfig::async_support`.** No wasmtime introspection. Drop `RuntimeConfig::sync_dispatch` public field; move the escape-hatch equivalent to `WasmtimeV48Tuning` where the `from_engine` path already lives.
- **B. Migrate 10 `Arc::new(SyncHostCallAdapter::new(x))` sites in ducklink-runtime/extension_wasmos.rs to `#[host_iface(sync)]` + `Arc::new(x)`.** That's the concrete evidence-base site; verify the abstraction shape holds before touching other consumers.
- **C. Migrate 22 `register_sync` call sites** to `register` once the impls are `#[host_iface(sync)]`-annotated.
- **D. Retire `pub SyncHostCallAdapter`, `pub SyncHostCall`, `pub SyncHostCallBuilder`, etc.** — downgrade to `pub(crate)` after the consumer sites drop.
- **E. Preemption stays.** §S3 was right.
- **F. Escape hatch (`sync_bridge::install_stateless_host_call`) stays.** Consumers who own a raw Linker are consciously off the portable path.

Estimated scope: closer to the walkthrough's original ~110-lines-wasmos + consumer PRs, sequenced with the ducklink extension_wasmos.rs migration as the smoke test. Not "days not weeks" — **days per consumer PR, weeks sequenced across consumers.** Longer than the walkthrough estimated, but the work is real and the axis is now the correct one.

**Do NOT** treat §9.1–§9.4's original verdict as authoritative. This §9.6 replaces it. The observations survive; the verdict was wrong because it measured churn at consumer sites without asking whether those sites should exist at all.
