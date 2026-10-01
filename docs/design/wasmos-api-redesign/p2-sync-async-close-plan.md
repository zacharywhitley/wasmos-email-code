# P2 sync/async axis close — implementation plan

**Status**: Slices 1, 2, 5 LANDED 2026-10-01. Slices 3, 4 verified
no-op (zero in-tree consumers needed migration — see commits
`4ec44e56e`, `4afdf1a1b`, this slice `TBD`). Slice 6 (hard-remove
`sync_dispatch` field) deferred to a follow-on release window.

Succeeds the `walkthrough-p2-sync-async.md` §9.6 "corrected verdict"
with a concrete slice sequence + success criteria.

**Companion documents:**
- [walkthrough-p2-sync-async.md](walkthrough-p2-sync-async.md) — walkthrough + §9.6 verdict (authoritative on the semantic axis)
- [ledger.md](ledger.md) — Phase 1 ledger + 2026-09-24 Coda (P2 deferral)
- [../ledger-followups-roadmap.md](../ledger-followups-roadmap.md) §3 Item 3 — this plan's parent

**Session scope** (this doc):
- Lands the P2 close sequence end-to-end
- Does NOT replace §9.6 — this is its implementation plan
- Does NOT touch preemption (§9.6 scope E — stays as is)
- Does NOT retire the raw-Linker escape hatch (§9.6 scope F — stays)

---

## §1 What the P2 close is NOT

The ledger-followup roadmap originally framed P2 as "needs an invocation-site API" (`Instance::call_export_sync` / `call_export_async`). That framing turned out to be wrong — the walkthrough's §9.6 corrected verdict showed the problem is at **registration time**, not invocation time:

- The current `register_sync` path exists because `#[host_iface(sync)]`-annotated host impls can't be registered through `register` (which expects an async body).
- The current `RuntimeConfig::sync_dispatch` flag exists because the adapter can't tell whether a consumer wants the sync or async wire from `RuntimeConfig::async_support` alone.

Both are **leaky mechanisms**. The real fix is to carry the sync/async **body shape** through registration so the adapter picks the right wire automatically.

No new `Instance::call_export_sync` API is needed. The invocation-site `Instance::call_export` already works for both — the choice happens inside the adapter based on how the host imports were registered.

---

## §2 Target shape

### §2.1 Registration — single `register` method

`HostImports::register(iface, impl)` accepts both async-bodied and sync-bodied impls. The classification happens at the `#[host_iface]` / `#[host_iface(sync)]` macro boundary; `HostImports` records a tag per registered impl so the adapter knows whether to install through `add_to_linker_async` or `add_to_linker_sync`.

**Removed from the public surface** (downgraded to `pub(crate)` or deleted):
- `HostImports::register_sync` — merged into `register`
- `SyncHostCallAdapter`, `SyncHostCall`, `SyncHostCallBuilder` — adapter-internal shapes once consumers call `register` with a `#[host_iface(sync)]`-shaped impl

### §2.2 Wire choice — auto-derived

`RuntimeConfig::sync_dispatch` is dropped as a public field. The adapter determines its wire choice from:

1. **Registered host imports**: if ANY registered host import is sync-bodied, the adapter uses the sync linker helper for all imports (sync wire).
2. **`RuntimeConfig::async_support`**: if `false`, sync wire regardless.
3. **Otherwise**: async wire.

The escape hatch for consumers who need to force a specific wire moves to `WasmtimeV48Tuning` (where the `from_engine` escape path already lives). Consumers that must name wasmtime-specific knobs are already off the portable path per ADR §17.

### §2.3 Host import classification carrier

New `HostImportShape` enum on `wasmos_runtime_api::host_imports`:

```rust
pub enum HostImportShape {
    Async,
    Sync,
}
```

Attached to each registered import so the adapter can route to the right linker helper. The `#[host_iface]` macro emits `HostImportShape::Async`; `#[host_iface(sync)]` emits `HostImportShape::Sync`. Consumers never name this type directly.

---

## §3 Slice sequence

### Slice 1 — add `HostImportShape` carrier, keep both registration methods

**Scope**: additive. `HostImports::register` and `register_sync` keep their current behaviour. New `HostImportShape` is set internally based on which method a consumer called. Adapters start consulting it (today the result is the same; sets up the plumbing).

**Touch points**:
- `runtime/api/src/host_imports.rs` — define `HostImportShape`, store on each registered import
- `runtime/wasmtime/v48/src/host_imports.rs` — route by shape (same result as today; no behaviour change)
- `runtime/wasmtime/edge/src/host_imports.rs` — same
- `runtime/wamr-cm/src/*.rs` — same (currently only Async path lives; no change)

**Verification**:
- Workspace builds clean
- All existing tests pass
- No consumer code changes required

**Effort**: ~1 day

### Slice 2 — auto-derive wire choice from registered imports

**Scope**: `WasmtimeV48Runtime::new` and `WasmtimeEdgeRuntime::new` consult `RuntimeConfig::async_support` + any eventually-registered-imports shape at instantiate time (not at engine construction — imports register per-instance). The sync/async wire decision moves from the config to the instantiate path.

**Touch points**:
- `runtime/wasmtime/v48/src/runtime.rs` — instantiate consults the computed shape of the imports it receives (via `ExecutionContext.host_imports`)
- `runtime/wasmtime/edge/src/runtime.rs` — same
- `runtime/api/src/config.rs` — remove `#[deprecated]`-tagged `sync_dispatch` field (or keep it as a hard override; see §4)

**Verification**:
- Workspace builds (no API change for consumers who still name `sync_dispatch`)
- `runtime/wasmtime/v48/tests/sync_dispatch_from_engine.rs` + `cross_instance_sync_reentry.rs` still pass
- A new test showing auto-derive: register a `#[host_iface(sync)]` impl, verify instantiate picks the sync wire, verify `SyncInstance::call_export_reentrant` works end-to-end without naming `with_sync_dispatch(true)` in the config

**Effort**: ~2 days

**Falsification condition**: if any test needs to name `with_sync_dispatch(true)` to pass, Slice 2 hasn't achieved its goal. Back out and revisit.

### Slice 3 — one-consumer migration proof

Pick a heavy consumer and migrate it to pure `register` + `#[host_iface(sync)]`. The walkthrough names ducklink's `extension_wasmos.rs` as "the concrete evidence-base site" with 10 `Arc::new(SyncHostCallAdapter::new(x))` touches.

**Candidate**: ducklink-runtime's `extension_wasmos.rs` OR fortunecookie's `fc-authz-wasi/src/wasmos_bindings.rs` (14 `register_sync` touches).

**Expected shape of the diff**:
- Remove `with_sync_dispatch(true)` config
- Change `register_sync(iface, Arc::new(SyncHostCallAdapter::new(impl)))` → `register(iface, Arc::new(impl))`
- The impl's `#[host_iface(sync)]` annotation already classifies it; no body change

**Falsification condition (same as roadmap §3.3)**: if the migrated consumer gains lines or complexity, Slice 3 hasn't proven the shape; back out before touching other consumers.

**Effort**: ~2 days (incl. CI verification)

### Slice 4 — wide migration

Once Slice 3 confirms the pattern, migrate the remaining consumers in batches. Expected ~22 call sites across ~15 crates (per the walkthrough's `register_sync` grep count).

**Groups** (parallelisable across sessions):
- fortunecookie/*: 4 crates (fc-authz-wasi, fc-broker-http-host, fc-broker-fs-host, fc-broker-attenuation-host, fc-runtime-host)
- tpm-wasm/hwtpm-host: 1 crate
- girder/girder-wasmtime (control_ctl_wasmos.rs): 1 crate
- crates/wasmos-compose-host: 1 crate
- crates/wasmos-host-terminal: 1 crate
- tvm-wasm/tvm-wasmtime: 1 crate (vendor + root; same source)
- pkcs11-wasm/pkcs11-bridge/harness: 1 crate

**Effort**: ~3-5 days across all groups

### Slice 5 — downgrade `SyncHostCallAdapter` et al.

After Slice 4 lands, the sync-adapter types have zero remaining consumer uses. Drop their `pub` visibility to `pub(crate)`. If anything outside the adapter crate still names them, Slice 4 missed a migration — back-fill before this slice.

**Touch points**:
- `runtime/wasmtime/v48/src/sync_bridge.rs` (or wherever `SyncHostCallAdapter` lives)
- `runtime/wasmtime/v48/src/lib.rs` — remove public re-exports

**Verification**:
- `rg -n 'SyncHostCallAdapter|SyncHostCall|SyncHostCallBuilder' /crates/ /fortunecookie/ /tpm-wasm/ /girder/` returns no hits outside the adapter crate
- Workspace builds clean

**Effort**: ~1 day

### Slice 6 — `RuntimeConfig::sync_dispatch` final removal (or feature-gate)

**Option A** (preferred): hard-remove the field; consumers who still name it get a compile error pointing at the deprecation message with a one-line migration recipe ("drop the field; the shape of your registered imports determines the wire").

**Option B** (fallback): keep the field under `#[cfg(feature = "legacy-sync-dispatch")]` for consumers that haven't migrated yet. One release later, hard-remove.

**Effort**: ~0.5 day (Option A) or ~1 day (Option B)

### Slice 7 — ledger status flip + walkthrough coda

- Update `docs/design/wasmos-api-redesign/ledger.md` Phase 2+ P2 entry: DEFERRED → CLOSED
- Add §9.7 coda to walkthrough-p2-sync-async.md recording what landed vs §9.6
- Update `docs/design/ledger-followups-roadmap.md` §3 Item 3: ready → CLOSED

**Effort**: ~1 hour

---

## §4 Open design questions

1. **Instance-level vs engine-level wire choice.** **RESOLVED 2026-10-01.** `runtime/wasmtime/v48/src/runtime.rs:414-425` documents that in wasmtime 42+, `Config::async_support` is a no-op — async-ness is derived at the Store level from which runtime trait methods you call. The adapter already builds an **always-async engine** and picks the linker helper per-instantiate (see runtime.rs:971-986: `if sync_dispatch { add_to_linker_sync } else { add_to_linker_async }`). Option (a) from the original Q #1 (always-async engine + per-instance linker helper) is therefore **the current behaviour**; Slice 2's auto-derive just moves the wire-choice input from `config.sync_dispatch` to `host_imports.all_sync()`.

   This also implies Slice 2 does NOT need to touch the engine construction path — only the `linker` setup inside `instantiate`. The engine stays async-only; the linker is chosen per-call.

2. **Keep or drop `sync_dispatch` as an escape hatch?** §9.6 scope A says drop it; move the escape to `WasmtimeV48Tuning`. But a consumer who wants to force the sync wire DESPITE registering only async imports has no portable way to express that today. The engine-independence arc added `.grant(capability)` as a verb for forcing a capability on; a similar `WasmtimeV48Tuning::force_sync_wire` is the natural home.

3. **wamr-cm sync facade.** The wamr-cm adapter has a `SyncRuntime` sync facade. Does its wire choice similarly auto-derive, or is wamr-cm always sync-wire by nature? Verify: wamr-cm's `async_support` capability advertises `WASMOS_ASYNC`, but the actual host-call plumbing may not have the sync-vs-async distinction wasmtime does.

4. **Migration order for #3's wamr-cm sync facade.** Does wamr-cm's `SyncInstance::call_export_reentrant` need the same auto-derive handling, or is it already correct?

---

## §5 Success criteria

Overall P2 close:
- `RuntimeConfig::sync_dispatch` not nameable from consumer code (either removed or feature-gated)
- `HostImports::register_sync` not nameable from consumer code
- `SyncHostCallAdapter`, `SyncHostCall`, `SyncHostCallBuilder` not nameable from consumer code
- Every pre-P2 consumer compiles and runs green with the new shape
- A new test registers a `#[host_iface(sync)]` impl via `register`, instantiates against a reentrant-sync-callable component, calls `SyncInstance::call_export_reentrant` end-to-end — all without naming any sync-adapter type or sync_dispatch field

Each slice's falsification condition stated inline. If any slice falsifies, back out and reconsider — don't paper over.

---

## §6 Related work to notice

- **ADR-0029 fc-*-wasmtime arc** (CLOSED 2026-09-23): all four fc-*-wasmtime crates already migrated to wasmos-runtime-api. Those consumer sites are already on the shape P2 wants; just need to drop their `register_sync` naming.
- **Selector migration arc** (CLOSED 2026-09-26): 14 crates migrated off direct wasmtime-v48 deps. P2 migration layers on top of that work.
- **Engine-independence arc** (CLOSED 2026-09-26): added `.grant(capability)` + `engine_extension` escape hatch. Open design Q #2 (above) proposes a parallel `WasmtimeV48Tuning::force_sync_wire` escape in the same spirit.
- **Second-adapter arc** (CLOSED 2026-09-26): wamr-cm as third SelectedRuntime variant. P2 open Q #3 and #4 concern wamr-cm's sync-wire story.

Any slice should run the full `cargo test -p wasmos-runtime-api -p wasmos-runtime-wasmtime-v48 -p wasmos-runtime-wasmtime-edge --features wasmos-facade-authorized` sweep before and after.
