# Priority 1 walkthrough — WASI capability, via sqlink-host

**Companion to** [`ledger.md`](./ledger.md) and [`walkthrough-p1-wasi-capability.md`](./walkthrough-p1-wasi-capability.md).

The ledger flagged sqlink-host as the heaviest Priority 1 consumer (33 WASI leak sites, mostly in `compose_provider.rs`). The ducklink walkthrough tested the same Priority 1 finding and concluded the abstraction shape is sound: grow `WasiEnvironment`, don't build a new `Capability` trait, relocate the raw-Linker escape hatch to `wasmos-runtime-wasmtime-v48`. This walkthrough asks: does sqlink-host's evidence agree — or does it surface new intent-shapes ducklink didn't have?

**Headline finding.** Sqlink's evidence **confirms** ducklink's verdict on shape and adds **2 modest incremental intents** the ducklink walkthrough did not surface: (IS1) feed stdin from an in-memory byte buffer, and (IS2) a per-component sync/async WASI linker choice driven by content-sniffing the guest's imports. Both are absorbed by growing `WasiEnvironment`; neither justifies a new abstraction shape. The bigger finding is that sqlink's raw 33-site count concentrates in **6 nearly-identical store-state constructions** — one per instantiation path — which reveals that the residual Priority 1 friction in sqlink is downstream of the Priority 3 (Instance abstraction) hole, not a separate WASI problem. Where sqlink already routes through `wasmos_runtime_api::Runtime::instantiate` (in `wasmos_run_context.rs`), the WASI leak is **zero**.

---

## 1. Site inventory (Step 1)

Direct `wasmtime_wasi::…` / `WasiCtx`/`FsPerms` refs in `sqlink/host/src/`, grouped by file. Total from grep: 61 lines; deduplicated by shape below.

**Wasmos-clean path (no leaks — proves the abstraction fits):**

| Location | Call | Note |
|---|---|---|
| `sqlink/host/src/wasmos_run_context.rs:111` | `WasiEnvironment::inherit_stdio()` | The clean wasmos path. Used for runnable-shape guests via `Runtime::instantiate`. Chains `.with_env(k, v)` for envvars. Zero wasmtime_wasi imports in this file. |

**Raw-Linker paths (leaks — one per instantiation site):**

| # | Location | Call cluster | Semantic operation |
|---|---|---|---|
| A | `main.rs:19-49, 968, 1069-1114` | State struct (WasiCtx + ResourceTable + WasiView) → `add_to_linker_async` → `WasiCtxBuilder + inherit_stdio + inherit_env + preopened_dir(FsPerms::ReadWrite) + arg(...)` → build state | The sqlink binary's own linker setup for a wasi:cli/run component. |
| B | `lib.rs:3705-3771` | RunState struct (WasiCtx + ResourceTable + WasiView + RunHostWrap borrowing ResourceTable + `impl_datalink_dynlink_async_host!`) | Store-state for a runnable component with dynlink bridge. State never touched by wasmtime_wasi::p2::add_to_linker — instantiated through `Runtime::instantiate` via `wasmos_run_context.rs`. Still declares the raw types. |
| C | `lib.rs:8863-8871` | HostWrap: `pub resources: Option<&'a mut wasmtime_wasi::ResourceTable>` | Optional ResourceTable field — the compose:dynlink resource lifecycle rides on the WASI ResourceTable. |
| D | `lib.rs:10024-10217` (`run_cli_capture`) | CliRunState struct + `add_to_linker_async` + `MemoryInputPipe::new(stdin_script.as_bytes())` for stdin + `MemoryOutputPipe::new(usize::MAX)` for stdout AND stderr + `WasiCtxBuilder`.stdin/stdout/stderr + `inherit_env` + `preopened_dir(FsPerms::ReadWrite)` + `arg(argv0)` + `arg(db_path)` | Chimeradb in-process CLI: feed stdin, capture stdout, capture stderr, run the CLI component, return captured stdout. |
| E | `compose_provider.rs:589-844` (`instantiate_dynlink_bridge`) | ProviderState struct + ProviderStateHostWrap borrowing ResourceTable + BridgeState struct + BridgeStateHostWrap borrowing ResourceTable + `add_to_linker_async` + `WasiCtxBuilder::new().inherit_stdio()` + `ResourceTable::new()` | Warm-once dynlink-bridge instantiation for postgis-style composed extensions. |
| F | `compose_provider.rs:857-910` (`instantiate_dynlink_bridge_mutating`) | Duplicate of E for the mutating-vtab world. | Same operation, different bindgen world. |
| G | `compose_provider.rs:1310-1462` (resident provider path in `wasm_component_invoke`) | `add_to_linker_async` OR `add_to_linker_sync` selected by content-sniffing the guest's imports (`if reentrant \|\| imports_spi \|\| imports_http \|\| … => async`) + WasiCtxBuilder + inherit_stdio + ResourceTable::new + ProviderState | Warm-once resident provider — the sqlink `.load ext-provider.wasm` common path. |
| H | `compose_provider.rs:1540-1749` (`wasm_component_invoke_cli`) | ProviderCliState struct + `add_to_linker_async` + WasiCtxBuilder + inherit_stdio + ResourceTable::new | Streaming-dotcmd provider path (archive-cli, core-dotcmd, serialize-cli). |

**Dedup verdict:** The 61-line grep collapses to **1 wasmos-clean path (Site 0)** + **6 wasmtime-linker paths (A–H, minus one because B doesn't call add_to_linker itself)** + **~5 shape-duplicate store-state structs** (State ≈ RunState ≈ CliRunState ≈ ProviderState ≈ BridgeState ≈ ProviderCliState — all `{ wasi: WasiCtx, resources: ResourceTable, extras… } + impl WasiView`).

---

## 2. Intent-shapes (Step 2)

Mapping sqlink's operations onto ducklink's I1–I8 vocabulary:

| Intent-shape | Sqlink sites | Same as ducklink? |
|---|---|---|
| **I1 — Grant filesystem access** | `main.rs:1084` + `lib.rs:10184` (`preopened_dir(parent, parent_str, FsPerms::ReadWrite)`) | Same. Same shape (parent-of-db-file preopen), same access-mode enum (`FsPerms::ReadWrite`). |
| **I2 — Inherit stdio/env** | Everywhere: `inherit_stdio`, `inherit_env` in main.rs, lib.rs, all 4 compose_provider builder sites | Same. |
| **I3 — Capture stdio into memory** | `lib.rs:10166-10171` — `MemoryOutputPipe::new(usize::MAX)` for stdout AND stderr; caller reads `stdout.contents()` at 10216 | Same shape as ducklink's I3 but sqlink also captures stderr. Ducklink only captured stdout. Small superset. |
| **I4 — Grant outbound network** | Not present in WASI paths | Sqlink's outbound network policy goes through wasmos-native `HttpAllowlist` + wasmos handlers, not through `wasi_builder`. Nothing to translate. |
| **I5 — Pass argv** | `main.rs:1092-1107`, `lib.rs:10188-10195` (`wasi_builder.arg(argv0)`, `wasi_builder.arg(db_path)`, guest args) | Same. |
| **I6 — Set/inherit envvars** | Every builder chain calls `inherit_env()`. No `.env(k, v)` calls seen (sqlink's env-var story is inherit-all, unlike ducklink's handler.rs which sets specific vars) | Subset of ducklink's I6. Already covered. |
| **I7 — Wire wasi:filesystem/cli/clocks/random/sockets on raw Linker** | 5 sites: `main.rs:968`, `lib.rs:10085`, `compose_provider.rs:808`, `:881`, `:1332` (async) and `:1335` (sync) | Same escape hatch. 5 sites vs ducklink's 1. |
| **I8 — Wire wasi:http on raw Linker** | Not present. Sqlink uses wasmos-native handlers for HTTP surface | Not applicable in sqlink. |

**New intent-shapes sqlink surfaces that ducklink did not:**

| New | Sqlink sites | Description |
|---|---|---|
| **IS1 — Feed stdin from an in-memory byte buffer** | `lib.rs:10166` — `MemoryInputPipe::new(stdin_script.as_bytes().to_vec())` | Chimeradb runs the SQLite CLI in-process and needs to feed a SQL+dot-command script through the guest's `wasi:cli/environment.get-stdin`. Ducklink never did this. |
| **IS2 — Choose async vs sync WASI linker at instantiate-time** | `compose_provider.rs:1330-1337` picks `add_to_linker_async` vs `add_to_linker_sync` based on content-sniffing guest imports (`if reentrant \|\| imports_spi \|\| imports_http \|\| imports_dns \|\| imports_wal \|\| … => async else sync`) | The resident provider path optimizes: components that only import sync-shape interfaces get the sync WASI linker (cheaper), those that need any async host import get the async one. Ducklink always uses async (`add_to_linker_sync` only appears in the escape hatch). |

**No intent-shape resists mapping.** Sqlink's 33-site count is not evidence of missing abstractions; it is evidence that **the same 6-line WASI+ResourceTable+WasiView boilerplate is written 6 times across the instantiation paths**. That boilerplate is a *cost* of the raw-Linker escape hatch, not evidence for a separate abstraction.

---

## 3. Candidate abstraction sketch (Step 3)

English, not Rust. Confirming or extending ducklink's S1–S6:

**S1 — Filesystem grant.** Confirmed by sqlink. Same shape, same enum, same pattern. Zero new evidence. `Preopen::read_write(host, guest)` continues to cover it.

**S2 — Stdio grant.** Confirmed with two refinements:
- Ducklink surfaced the need for `.with_captured_stdout() -> (env, Arc<Mutex<Vec<u8>>>)`. Sqlink also needs stderr capture at the same site (`lib.rs:10171`). The refinement widens to `.with_captured_stdout()` + `.with_captured_stderr()` returning independent handles, or one paired call that returns both. Both fine — the caller in `run_cli_capture` only reads `stdout.contents()` at 10216, so an ergonomic default that captures both but exposes stdout is enough.
- New: **IS1 stdin-feed.** Sqlink needs `.with_stdin_bytes(&[u8])` (or `.with_stdin(WasiStdinPipe::from_bytes(&[u8]))`) to satisfy the Chimeradb chase. The wasmos side already has a `WasiStdinPipe` type (in `runtime/api/src/wasi.rs`); this is either a constructor addition or a builder method. Small.

**S3 — Env grant.** Confirmed. Sqlink only uses `inherit_env()`; no evidence for finer-grained env-var control from sqlink alone.

**S4 — Args grant.** Confirmed. Same shape.

**S5 — Network grant.** Not exercised in sqlink WASI paths. Sqlink's HTTP surface is a wasmos-native host-interface, not a WASI capability. Confirms ducklink's conclusion that this stays coarse until a second consumer forces refinement.

**S6 — Interface-wiring escape hatch.** Strongly confirmed. 5 raw-Linker sites in sqlink, one per instantiation shape (dynlink bridge read/mutating, resident async/sync, cli). Also confirms **IS2** as an escape-hatch attribute — the async/sync choice belongs on the escape hatch, not on the wasmos abstraction (consumers going through `Runtime::instantiate` don't pick).

- Rename to signal engine-specificity (`install_wasi_p2_into_raw_linker`).
- Relocate to `wasmos-runtime-wasmtime-v48`.
- Split I7 (wasi:filesystem+cli+etc.) from I8 (wasi:http). Sqlink doesn't use I8; ducklink does. That split is real, not speculative.
- Surface both async and sync variants (`_async`, `_sync`). Sqlink is the only current async/sync content-sniffing consumer.

**New — S7: Store-state boilerplate for raw-Linker consumers.** Sqlink writes the same 6-line pattern 6 times:
```
struct S { wasi: WasiCtx, resources: ResourceTable, extras… }
impl WasiView for S { fn ctx() -> WasiCtxView { ... } }
```
Every raw-Linker consumer needs a store-state carrying WasiCtx + ResourceTable + WasiView impl. This is *below* the wasmos abstraction (a consequence of the escape hatch), but if `wasmos-runtime-wasmtime-v48` also provides a generic `WasiStoreState<C>` (where `C` is the consumer's per-instance extras — dynlink bridge, tvm host, etc.) that the 5 sqlink sites can adopt, ~30 lines of repeated boilerplate collapse. **This is a codegen ergonomics refinement, not an abstraction change.** Sqlink evidence is the only source; a single-consumer refinement, so tag it low-priority and defer unless the ergonomics itch matters at the time of the S6 relocation.

**Does the ResourceTable-carrying-compose:dynlink-handles pattern need surfacing?**
Site C (`HostWrap.resources: Option<&'a mut wasmtime_wasi::ResourceTable>`) reveals that sqlink stashes compose:dynlink resource handles in the WASI ResourceTable — the same table used for wasi:filesystem file handles etc. This is a wasmtime-native optimization (one table per Store rather than a separate compose:dynlink table). The compose:dynlink integration in `wasmos-compose-dynlink` already owns its own handle table; this is legacy that should retire when the escape-hatch sites migrate to `Runtime::instantiate`. Not a redesign concern.

---

## 4. Friction-disappearance verification (Step 4)

Walking each dedup'd site through the (possibly-extended) sketch:

| # | Site | Under the sketch, wasmtime-free? | Notes |
|---|---|---|---|
| 0 | `wasmos_run_context.rs:111` — `WasiEnvironment::inherit_stdio().with_env(...)` | **Already wasmtime-free.** Zero refactor. | Proof the abstraction works when consumers use `Runtime::instantiate`. |
| A | `main.rs` full setup (State + linker + wasi_builder + preopen + args) | **Partial** — the WASI shape reduces to `WasiEnvironment::inherit_stdio().inherit_env().with_preopen(Preopen::read_write(parent, parent_str)).with_args(...)`, but the raw `wasmtime::component::Linker<State>` and `Store::new(engine, state)` and `store.set_epoch_deadline(...)` and `wasmtime_wasi::p2::bindings::Command::instantiate_async(&mut store, &component, &linker)` remain. This is a Priority 3 (Instance abstraction) problem. | Migrating this to `Runtime::instantiate` requires TypedFunc-parity for `wasi:cli/run.run`, which is not in Priority 1's scope. Under Priority 1 alone: S6-relocated `install_wasi_p2_into_raw_linker(&mut linker)` + wasmos-side WasiEnvironment feeding builder. Reduces to ~5 lines from ~46. |
| B | `lib.rs:3705-3771` — RunState + RunHostWrap + `impl_datalink_dynlink_async_host!` | **Yes** — RunState is instantiated through `Runtime::instantiate` via `wasmos_run_context.rs`. The `wasmtime_wasi::WasiCtx` field is dead structure — WasiEnvironment builds it, adapter owns the Store. Delete WasiView + WasiCtx field. RunHostWrap's `&mut ResourceTable` borrow is compose:dynlink lifecycle — migrate to the wasmos compose:dynlink handle table (already exists in `wasmos-compose-dynlink`). | Real deletion opportunity. ~40 lines. |
| C | `lib.rs:8870` — `HostWrap.resources: Option<&'a mut wasmtime_wasi::ResourceTable>` | **Same as B** — Option-field goes when B lands. | ~1 line. |
| D | `lib.rs:10024-10217` — `run_cli_capture` | **Same shape as A** — Under Priority 1 alone, boilerplate reduces via S2 (`.with_captured_stdout()`) + IS1 (`.with_stdin_bytes(script)`) + S1 (`.with_preopen`) + S6-relocated escape hatch. The raw Store/Linker/Command::instantiate_async residue is Priority 3. | Priority 1 cuts ~15 lines of MemoryPipe boilerplate; Priority 3 cuts the remaining Store/Linker/Command. Sequenced. |
| E | `compose_provider.rs:589-844` — ProviderState/BridgeState/HostWraps + `instantiate_dynlink_bridge` | **Same as A** — Priority 1 reduces the WasiCtxBuilder boilerplate to `WasiEnvironment::inherit_stdio()`; raw Linker/Store/typed-func instantiation stays until Priority 3. | Priority 3 territory again. |
| F | Duplicate of E | Same. | Same. |
| G | `compose_provider.rs:1310-1462` — resident `wasm_component_invoke` | **Same** — plus **IS2** async/sync choice. Under S6 relocation, the caller still content-sniffs and calls the async or sync variant of the relocated escape hatch. That's the honest engine-specific decision. | The `if imports_spi \|\| imports_http \|\| ...` branch remains but calls into wasmos-runtime-wasmtime-v48 escape-hatch fns instead of `wasmtime_wasi::p2::*` directly. |
| H | `compose_provider.rs:1540-1749` — `wasm_component_invoke_cli` | **Same** — cli path is async-only, one escape-hatch call. | Same as G. |

**Sites where the abstraction breaks: zero.** But **6 of 8 sites (A, D, E, F, G, H) resolve to *partial* Priority 1 disappearance + full Priority 3 dependency.** That is: Priority 1 alone shrinks each site's WASI boilerplate to a few lines through S1–S5 + IS1 + S2-with-stderr; the residual friction is the raw Store/Linker/Component-Instantiate shape, which is Priority 3 (Instance abstraction) territory. Priority 1 for sqlink is **necessary but not sufficient** to fully retire the leak.

---

## 5. Cross-consumer coherence check (Step 5)

Does ducklink + sqlink evidence still support "grow `WasiEnvironment`, do NOT build a new `Capability` trait"?

**Yes, more strongly now.** Two consumers, same conclusion:
- Every intent-shape either maps to an existing `WasiEnvironment` method (I1, I2, I4, I5, I6) or to a small builder extension (S2 stdout capture, S2 stderr capture, IS1 stdin feed).
- Every non-mapping intent (I7, I8) belongs on the engine-specific escape hatch per §23. Sqlink adds the IS2 async/sync split which fits the same escape hatch.
- Neither consumer surfaces evidence for "grant/revoke/attenuate at runtime" — the whole point of a Capability trait. WasiEnvironment is builder-shaped and both consumers use it that way. Runtime attenuation semantics are Priority 4+ speculation.

Does the ducklink Phase 2 code sketch scope (~40 new + ~60 moved + ~15 deleted lines) still hold under sqlink's coverage?

**No — sqlink stretches the scope.** New estimates:
- `WasiEnvironment` refinements: `.with_captured_stdout()` + `.with_captured_stderr()` + `.with_stdin_bytes()` / `.with_stdin(WasiStdinPipe::from_bytes(...))`. ~15 new lines total.
- `wasmos-runtime-wasmtime-v48` escape hatch: `install_wasi_p2_into_raw_linker_{async,sync}` (I7) + `install_wasi_http_into_raw_linker_sync` (I8, ducklink-only). ~60 relocated lines. Same as ducklink's estimate.
- `ducklink_runtime::wasi` re-export delete: ~15 lines.
- **Sqlink-only work:** convert each of A, D, E, F, G, H to call the relocated escape hatch and use WasiEnvironment for the builder side. Per-site: -10 boilerplate + +2 escape-hatch call. 6 sites × 8 lines ≈ 48 lines saved.

Total Phase 2 code scope: **~130 lines of change** (up from ducklink-only's ~115). Still days, not weeks. Still one PR per repo.

**Where sqlink stretches scope BEYOND Priority 1:**
- Sites A, D, E, F, G, H fully clean only after Priority 3 (Instance abstraction) lands — the raw Store/Linker/Component::instantiate residue is not touched by Priority 1 alone. Sqlink is evidence that Priority 1 and Priority 3 are entangled *for this consumer*. Ducklink was cleanly separable because its non-escape-hatch code already runs through `Runtime::instantiate`.

---

## 6. Pre-empt scope inflation

Does sqlink's evidence contradict "grow WasiEnvironment, do NOT build a new Capability trait"?

**No.** All sqlink intents (I1–I8 plus IS1, IS2) fit within builder-shaped `WasiEnvironment` + engine-specific escape hatch. Zero evidence for runtime grant/revoke/attenuate.

Does sqlink's evidence justify a new abstraction the ducklink walkthrough didn't propose?

**Only one candidate, and it's low-priority:** the S7 store-state boilerplate (5 identical `struct S { wasi: WasiCtx, resources: ResourceTable, extras… } + impl WasiView` blocks in `compose_provider.rs` + `main.rs` + `lib.rs`). A generic `WasiStoreState<C>` in `wasmos-runtime-wasmtime-v48` collapses them. Single-consumer evidence, so defer per §24 rule unless the S6 relocation makes it easy.

Does sqlink's evidence force ducklink's proposed refinements to change shape?

**Yes — one:** the S2 stdout-capture refinement widens to also cover stderr capture. `run_cli_capture` at `lib.rs:10166-10171` captures BOTH streams. Trivial extension: `.with_captured_stderr()` sibling of `.with_captured_stdout()`. No shape change.

---

## 7. What this walkthrough DID NOT resolve

Honest open questions before Phase 2 code work:

1. **The IS1 stdin-feed API shape.** Sqlink uses `MemoryInputPipe::new(script.as_bytes().to_vec())`. Wasmos already has `WasiStdinPipe` in `runtime/api/src/wasi.rs`. Is the right API `.with_stdin_bytes(&[u8])`, `.with_stdin(WasiStdinPipe::from_bytes(bytes))`, or expose the `WasiStdinPipe` variants directly on the builder? Sqlink's only use is one-shot bytes → guest stdin; nothing else. Do not over-design.

2. **IS2 async/sync content-sniffing placement.** Sqlink's `wasm_component_invoke` inspects the guest's imports at instantiate-time and picks async or sync. Where does this decision live under the redesign? Options: (a) always async (drop sync altogether — ducklink does this); (b) put the decision on the engine-specific escape hatch (`install_wasi_p2_..._async` vs `install_wasi_p2_..._sync`); (c) auto-detect inside `Runtime::instantiate`. Sqlink's sync path saves observable resources, so dropping it is real regression. (b) is the honest §23 shape.

3. **Priority 1 vs Priority 3 sequencing for sqlink.** Ducklink's Phase 2 cleanly disappeared friction. Sqlink's does not — 6 of 8 sites need both Priority 1 (this walkthrough) and Priority 3 (Instance abstraction) to fully retire the leak. Should Phase 2 for sqlink wait for Priority 3? Probably not — the Priority 1 refinements are net-additive; landing them doesn't preclude Priority 3 later. But the code sketch must not overpromise sqlink-side migration.

4. **The 5 identical store-state structs.** S7's `WasiStoreState<C>` proposal is a codegen-ergonomics fix, not a redesign. Whether to include it in the Phase 2 sketch is a taste call: including it retires ~30 boilerplate lines; deferring it keeps Priority 1's scope tight.

5. **Compose:dynlink resource-table share.** Site C (`HostWrap.resources` field) — currently the compose:dynlink handles ride on the WASI ResourceTable. Under Runtime::instantiate migration (Priority 3), the wasmos compose:dynlink handle table takes over. But sqlink's raw-Linker escape-hatch sites (A, D, E, F, G, H) still need a place to store dynlink handles. Verify the wasmos-compose-dynlink handle table works when driven from a raw wasmtime store, or leave sqlink's escape-hatch sites on WASI-ResourceTable-sharing until Priority 3.

---

## 8. Recommended next step

**Verdict: the ducklink walkthrough's shape holds up under sqlink evidence.** Grow `WasiEnvironment` with `.with_captured_stdout()` + `.with_captured_stderr()` + `.with_stdin_bytes(&[u8])`. Relocate the raw-Linker escape hatch to `wasmos-runtime-wasmtime-v48` and split I7 (wasi:filesystem/cli/etc.) from I8 (wasi:http) — sqlink also splits async from sync at the same call site, so surface `_async` and `_sync` variants. Do NOT build a new `Capability` trait.

**Proceed to code sketching, with the following scoping constraints:**

1. **Priority 1 code work is net-additive.** It does not require Priority 3 (Instance abstraction) as a dependency. Land the WasiEnvironment refinements and the S6 relocation first.
2. **Sqlink's 6 raw-Linker sites (A, D, E, F, G, H) get *partial* cleanup from Priority 1** — call the relocated escape hatch, use WasiEnvironment for builder concerns, retire the WasiCtxBuilder-shaped boilerplate. The raw Store/Linker/Component::instantiate residue stays until Priority 3.
3. **Site 0 (wasmos_run_context.rs) is already done** — use it as the compile-time regression fixture. If it breaks, the abstraction is wrong.
4. **Ducklink's cleanup remains the smoke test.** `feature-creature/host-wasmtime` + `wasm-machine/webmachine-execd` + `wasm-continuity` are the "no changes needed" controls.
5. **Deferred:** the S7 `WasiStoreState<C>` boilerplate consolidation; the IS2 auto-detect placement decision; the compose:dynlink ResourceTable share retirement (all rely on Priority 3 or single-consumer evidence).

**Estimated code scope under both consumers:** ~15 new lines (WasiEnvironment builder refinements) + ~60 relocated lines (S6 escape hatch + I7/I8/async/sync split) + ~15 deleted lines (`ducklink_runtime::wasi` re-export) + ~50 lines changed across sqlink's 6 raw-Linker sites = **~140 lines of change, one PR per repo (wasmos, ducklink, sqlink)**. Days, not weeks.

**Falsification test.** Before merging: verify `wasmos_run_context.rs`, `feature-creature/host-wasmtime`, `wasm-machine/webmachine-execd`, and `wasm-continuity` all build unchanged. Verify ducklink's `add_extension_interfaces_to_linker` retirement compiles the native-extension mirror without changes. Verify sqlink's `main.rs` sqlink binary + `run_cli_capture` produce byte-identical output on a smoke test. If any of these breaks, the abstraction is wrong.

**Ledger update: refresh sqlink's row.** The ledger reported "33 wasmtime_wasi leak sites in sqlink-host, concentrated in compose_provider.rs" — sqlink's 61-line raw count deduplicates to 6 instantiation shapes + 5 store-state duplicates + 1 wasmos-clean path. That is materially smaller than the ledger's raw count implied, and the residual friction is more entangled with Priority 3 than the ledger predicted. Consider footnoting the ledger with these refined counts once Phase 2 code lands.
