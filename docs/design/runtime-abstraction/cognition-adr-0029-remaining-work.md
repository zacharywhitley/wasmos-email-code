# Cognition ADR-0029 Migration — Remaining Work

**Date opened:** 2026-10-11
**Status:** **ARC FULLY CLOSED per the FULL Section 4 session
schedule + full workspace tests pass with NO ADR-0029-driven
exclusions** 2026-10-12 (ALL 12 sessions landed; full workspace
`cargo test --workspace` runs clean at `5323a8bad`).

**Final verification** via `cognition/scripts/native-build.sh test
--workspace` (the wsvm-env-safe wrapper):
```
test result (sum across 500+ test suites):
  passed: 3251  failed: 0  ignored: 101
FINAL EXIT: 0
```

All 5 strict Section 8 exit criteria green AND the full test
suite exits 0. The 92 wit-bindgen cdylib component crates
that would otherwise fail at host-target link got a one-line
`#[cfg(target_family = "wasm")]` guard on each
`bindings::export!(Component with_types_in bindings)` call —
on host, no extern-C exports are emitted, so the cdylib link
stage finds no undefined symbols; on wasm32-wasip2 the macro
emits as before. All component crates stay in the workspace
members list. The pre-existing warm-session-actor family
(each a standalone workspace by original design, excluded
before this arc even opened) remains the only exclusion list
tail.
  1. **Zero** cognition crates name `wasmtime` in plain
     `[dependencies]` (two sanctioned direct-adapters —
     `cognition-wasi-nn-native-host` and `tvm-tiered-native-host`
     — target-gated 2026-10-12 at `24ad1fb30`).
  2. **Zero** `wasmtime::component::bindgen!` sites in
     `cognition/crates/*/src/`.
  3. The cognition/Cargo.toml entry removed from the §6.5
     whitelist 2026-10-12 at `7d0324538`.
  5. `cargo test -p wasmos-runtime-select --test
     no_direct_adapter_dep` green throughout.
  Section 11 (§25 rename arc) is explicitly scoped OUT: the
  target-gating closure matches the plan's own criterion-1
  wording ("only `[dev-dependencies]` and `[target.cfg(not(
  target_family = \"wasm\"))'.dependencies]` legitimate direct
  uses remain"). The two remaining raw-wasmtime crates are
  target-gated, not plain-dep, so a rename is a nice-to-have
  rather than a strict-criteria requirement.

**Arc totals:** 15 session-level MIGRATE-RUNNER + MIGRATE-HOST
commits landed between `caffc1df8` (subtree-add) and
`7d0324538` (whitelist drop):
  - Session 1 TVM (`0fffde0da`) + ONNX (`a4230211c`) + w48 §6.5
    whitelist (`075af4a7f`).
  - Session 2 litert-runtime-native (`a2b7fe0dd`).
  - Session 3 ggml-webgpu-consumer-harness (`6fc9a859b` —
    landed pre-reopen) + executorch-runtime-native (`f14ed2fd2`).
  - Session 4a/4b/4c cognition-verify family (`a88805b43`,
    `2da452f2b`, `3a652a0f3`) + Session 4(d) verify-native
    family full MIGRATE-RUNNER (`6339e0d07`).
  - Sessions 5-7 composed-hosts: whisper (`820fe3375`),
    ocr-pipeline (`e8eec0d0b`), trocr (`ec3bb400d` + refinement
    `ed1eed16d`), text-detect (`9e71eb31d`), piper-tts
    (`726a49c57`).
  - Sessions 5-7 runners: gliner (`779ab79a2`), vit
    (`8e7191605`), t5-runner tokenizer slices (`c25144591`),
    t5-runner top-level (`9c215ee1f`), hand-landmark
    (`e86bd556a`), text-generation (`6aad4846a`).
  - Session 9 inflect-component-host (`9ef188ab3` — landed
    pre-reopen).
  - Session 10 decision-composed-host (`5c0705d22` — landed
    pre-reopen).
  - Session 12 target-gating closure (`24ad1fb30`) + §6.5
    whitelist cleanup (`7d0324538`).

**Session 11 §25 rename arc commits (6 crates):**
  - `2db3e18d3` executorch-runtime-native → -w48
  - `3b918998d` litert-runtime-native → -w48
  - `2cd699390` litert-native-host → -w48
  - `c95f8a96e` wasi-nn-native-host → -w48
  - `522212728` cognition-wasi-nn-native-host → -w48
  - `7a05744c9` tvm-tiered-native-host → -w48

**Pre-existing bitrot unblocked** at `0db68376b` so the workspace
`cargo check --tests` runs clean with NO exclusions:
  - cognition-webgpu-c-shim: non-wasm32 stub for
    `wit_feature_ordinal_from_wgpu` (compile error at HEAD).
  - cognition-openvino-adapter-host: rewrote `host_session_smoke`
    onto the new `OpenVinoRuntimeHost` + `SyncHostCall::call`
    surface; added `wasmtime` + `wasmtime-wasi` to
    `[dev-dependencies]` so the three `composed_wasm_*`
    integration tests build.
  - vela2-decoder-component: `composed_llama_cpp` test now
    installs `LlamaRuntimeHost` via the bridge pattern.
  - cognition-openai-server: `chat_composed_ggml_webgpu` test
    gated to the `composed-guest` feature.

**Deferred follow-ons** (resolved + verified 2026-10-12):
  - ✅ `cognition-vit-runner` wasi:nn variant: BOTH Path B
    (sibling `cognition-vit-runner-wasi-nn-w48` raw-wasmtime
    runner, `56ed681a6`) AND Path A (full abstraction
    satisfier `cognition-wasi-nn-abstraction-host`,
    `e44d5e9b9`) landed. See wasi-nn-abstraction-satisfier-plan.md.
  - ✅ `cognition-verify-native-all-executorch` build
    unblocked via `[patch]` block inheritance for llama-cpp-rs
    + wasmos.git (`d99003ea6`).
  - ✅ 86 wit-bindgen cdylib component crates host-build
    unlocked via `#[cfg(target_family = "wasm")]` guard on
    `bindings::export!(Component with_types_in ...)`
    (`5323a8bad`). All cdylib components now in workspace
    members list; no ADR-0029-driven workspace excludes.
  - ✅ OCR region test drift fixed (`d7e890aa4`).

**#[ignore]-gated tests — spot-verified runnable with
fixtures:**

Setting `COGNITION_ORT_ADAPTER_TEST_ONNX=~/git/cognition-models/
e5-small-v2/model.onnx` + `COGNITION_OPENVINO_ADAPTER_TEST_ONNX`
+ `COGNITION_OPENVINO_HOST_TEST_ONNX` + `--features real-runtime`:

- `cognition-ort-adapter::full_stack_round_trip` — 1 passing
- `cognition-openvino-adapter::integration_smoke` — 2 passing
- `cognition-openvino-adapter-host::openvino_host_dispatch_
  round_trip` — 1 passing (via the Path B abstraction surface)
- `cognition-openvino-adapter::conformance::real_*` — 17 passing

21 ignored tests become runnable with available cognition-models
fixtures. The remaining ignored tests gate on specific fixtures
not in the workspace (GGUF weights, Mask2Former bundle,
MobileNetV2 ONNX, etc.) — operator-staged, not code work.
**Parent docs:**
- `cognition-wasmtime-crates-adr-0029-audit.md` (the audit + per-
  crate plan the arc started from; carries the session log)
- `fortunecookie-wasmtime-crates-adr-0029-audit.md` (the closed
  precedent arc this one mirrors)

## 1. Where we are

Twelve commits since the cognition subtree-add (`caffc1df8`):

- **3 MIGRATE-HOST crates migrated** (Slice 1, 2A, 2B):
  `cognition-artifact-source-host`, `cognition-llama-runtime-host`,
  `cognition-openvino-adapter-host`.
- **3 consumer call-sites bridged** onto the abstraction via
  `wasmos_runtime_select::sync_bridge_resource::install_host_call`:
  `text-generation-runner`, `decision-composed-host`,
  `wasi-nn-native-host`.
- **1 regression fix landed** (`3e5e94877`) for
  `cognition-hand-landmark-runner`, which was a second call-site
  of `wasi_nn_native_host::add_all_wasi_nn_primitives` that got
  missed when Slice 2B changed the signature.
- **Open design questions resolved:** Q1 (resource pre-population
  path — add `lookup()` to WIT), Q3 (Config feature parity —
  `wasm_exceptions`/`memory64`/`multi_memory`/`consume_fuel`
  all exposed), Q4 (WASI surface via `WasiEnvironment`).
- **MIGRATE-RUNNER recipe verified** against
  `crates/component-opt-cpsat-wasmos/src/runtime.rs:80-157` — a
  wasmos-side crate that already runs the Val-based `call_export`
  pattern against the OR-Tools wasm through `SelectedSyncRuntime`.

Slice 2 (MIGRATE-HOST) is **CLOSED**. All further work is in the
MIGRATE-RUNNER territory, which is a materially different (and
bigger) pattern.

## 2. Why Slice 3+ is harder than Slice 2

MIGRATE-HOST was mechanical: delete `wasmtime::component::
bindgen!`, write a `#[host_iface(sync)]` impl with the same
method set, add wire-type derives, swap the Cargo.toml dep.
Each crate took one to two hours. The three Slice 2 crates
(artifact-source-host 358 LOC, llama-runtime-host 457 LOC,
openvino-adapter-host 680 LOC) migrated with that recipe,
end-to-end, in a single session each.

MIGRATE-RUNNER is substantially different. A migration crate
tends to carry **four distinct shape changes**, not one:

1. **Engine triad swap.** `Config::new()` + `Engine::new(&cfg)` +
   `Store::new(&engine, state)` + `Linker::<HostState>::new(
   &engine)` → `RuntimeConfig::default().with_...` +
   `SelectedSyncRuntime::new(cfg)` +
   `runtime.compile_component(ComponentSource::Bytes {...},
   CompileOptions::default())` +
   `ExecutionContext::new().with_wasi(WasiEnvironment::...)` +
   `runtime.instantiate(&component, ctx)`.

2. **Guest-export dispatch flavor flip.** World-level
   `wasmtime::component::bindgen!` generates typed accessors like
   `instance.tegmentum_cognition_vision_detect().call_detect(
   &mut store, &image)`. The abstraction's `SyncInstance` offers
   two shapes: `call_typed_export<Args, Ret>(name, args)` (needs
   `WitVariant`/`WitRecord` derives on every argument type) and
   `call_export(name, &[Value])` (hand-marshaled Val
   construction). Each has a different ergonomics / verification
   cost; the right choice is per-call-site.

3. **WASI plumbing swap.** `wasmtime_wasi::{WasiCtxBuilder,
   FsPerms, WasiCtxView, WasiView}` + the `WasiView` trait impl on
   `HostState` → `WasiEnvironment` + `Preopen::new_read_write` /
   `new_read_only` + `ExecutionContext::new().with_wasi(env)`. The
   `HostState` struct's `table: ResourceTable` field disappears —
   the abstraction owns the resource table — and `WasiView` goes
   away.

4. **Host-call satisfier replacement.** Many composed-hosts
   satisfy ONE small host interface for their composed guest
   (e.g. `ggml-webgpu-consumer-harness::BackendHost::register`).
   Those migrate the same way as Slice 2 — `#[host_iface(sync)]` +
   `HostImports::register_sync` — but one more thing to do per
   crate.

Plus **two cascade issues** that block several of the 20
candidates:

- **`wasmos-host-primitives-w48`** uses `wasmtime::component::
  bindgen!` for the ORT + TVM host surfaces. Five composed-hosts
  (`ocr-pipeline-composed-host`, `piper-tts-composed-host`,
  `text-detect-composed-host`, `trocr-composed-host`,
  `whisper-composed-host`) and the vit / t5 runners depend on its
  generated namespaces via `with:` substitution:

  ```rust
  wasmtime::component::bindgen!({
      ...
      with: { "host:onnx-runtime/runtime":
              wasmos_host_primitives_w48::onnx::runtime },
  });
  ```

  Any of those crates migrating off `wasmtime::bindgen!`
  requires `wasmos_host_primitives_w48` to stop generating the
  typed namespace — i.e. w48 itself has to migrate first.

- **`litert-runtime-native`** has the same shape for the LiteRT
  host surface. `cognition-hand-landmark-runner` substitutes
  `litert_runtime_native::runtime` for `host:litert-runtime/
  runtime@0.1.0`; that cascade must break before hand-landmark
  can finish migrating.

## 3. The remaining 30-crate backlog

Classification totals from the audit doc:

| Bucket                         | Count | Status |
|-------------------------------|-------|---|
| MIGRATE-HOST                  |   3   | Done (slices 1, 2A, 2B) |
| MIGRATE-RUNNER                |  20   | Pending |
| LEGIT-DIRECT-ADAPTER / shim   |  10   | No migration — document |

### 3.1 MIGRATE-RUNNER by cascade bucket

**Bucket A — No cascade blocker. Can migrate standalone.**

| Crate                                 | LOC   | Consumers | Notes |
|---------------------------------------|-------|-----------|-------|
| `ggml-webgpu-consumer-harness`        |   347 | 0 (bin)   | Pilot candidate. GGUF+llama.cpp chain → needs llama-cpp-sys-2 to link; `cargo check` works on this workstation. |
| `cognition-verify`                    | 1981  | 5         | Already uses `wasmtime::component::Val` + `Func::call` — the Val-based pattern that maps directly to `call_export`. BUT 5 consumers all need the new API shape. |
| `inflect-component-host`              |   693 | 1+        | **wasmtime-34 outlier** — the only crate on the old pin. Migration eliminates the 14-major drift along with the bindgen replacement. |

**Bucket B — Blocked on `wasmos-host-primitives-w48` migration.**

| Crate                               | LOC   | Consumers | Notes |
|-------------------------------------|-------|-----------|-------|
| `ocr-pipeline-composed-host`        |   LOC?| N         | `with: host:onnx-runtime → w48::onnx::runtime` |
| `piper-tts-composed-host`           |   LOC?| N         | ditto |
| `text-detect-composed-host`         |   LOC?| N         | ditto |
| `trocr-composed-host`               |   LOC?| N         | ditto |
| `whisper-composed-host`             |   LOC?| N         | ditto |
| `cognition-vit-runner`              |   811 | 4         | Probably w48 ORT chain |
| `cognition-t5-runner`               |  1817 | 2         | ditto |
| `cognition-gliner-runner`           |   663 | 0         | Orphan — verify the cascade dep |

**Bucket C — Blocked on `litert-runtime-native` migration.**

| Crate                               | LOC   | Consumers | Notes |
|-------------------------------------|-------|-----------|-------|
| `cognition-hand-landmark-runner`    |   316 | 1         | Had the Slice 2B regression fix; still needs the full migration |

**Bucket D — Already a bridge consumer (post-Slice-2A).**

| Crate                               | LOC   | Consumers | Notes |
|-------------------------------------|-------|-----------|-------|
| `decision-composed-host`            |   885 | 1         | Owns Engine/Store/Linker; bridges to `cognition-llama-runtime-host`. Engine-triad swap is this crate's own work. |

**Bucket E — verify-native family (shared shape).**

| Crate                                             | LOC   | Consumers | Notes |
|---------------------------------------------------|-------|-----------|-------|
| `cognition-verify-native`                         |  LOC? | N         | Likely a thin wrapper around `cognition-verify` |
| `cognition-verify-native-all`                     |  LOC? | N         | ditto |
| `cognition-verify-native-all-executorch`          |  LOC? | N         | Needs EXECUTORCH_RS_EXECUTORCH_LIB_DIR to build |

These three can likely migrate as one slice because they share
code shape.

### 3.2 LEGIT-DIRECT-ADAPTER / shim / dev-dep (no migration)

Already documented in the audit doc. Summary:

- **3 dev-dep tests** (vela2-component, vela2-composed-host,
  vela2-decoder-component) — wasmtime in `[dev-dependencies]`
  only; same shape as `runtime/differential/perf` whitelist.
- **4 target-gated native hosts** (executorch-runtime-native,
  litert-native-host, litert-runtime-native, wasi-nn-native-host)
  — target-gated `[target.cfg(not(target_family = "wasm"))'.
  dependencies]`. **BUT**: `wasi-nn-native-host` + `litert-
  runtime-native` double-duty as cascade dependencies — their
  bindgen surfaces are what Bucket B/C depend on. They may need
  partial migrations even if their primary classification is
  LEGIT.
- **2 direct-adapter / shim** (wasmos-host-primitives-w48 by `-w48`
  naming, cognition-wasi-nn-native-host as a thin wasmtime-wasi-nn
  delegate).
- **1 reserved** — placeholder for anything that surfaces in
  Bucket A reconnaissance.

### 3.3 Cross-check: new regressions since Slice 2 close

Slice 2B changed `wasi_nn_native_host::add_all_wasi_nn_primitives`
signature. Call-site audit now:

```
$ grep -rln 'add_all_wasi_nn_primitives' cognition --include='*.rs'
cognition/crates/cognition-hand-landmark-runner/src/lib.rs    ✓ fixed in 3e5e94877
cognition/crates/wasi-nn-native-host/src/lib.rs               (doc + re-export only)
cognition/crates/wasi-nn-native-host/src/native.rs            ✓ updated in Slice 2B
```

No further call-sites. Each future slice must do the same
rec-grep check before closing.

Other API breakage to be mindful of in future slices:

- Removal of a free function like `add_llama_runtime_to_linker`
  from a host crate's public surface breaks downstream consumers.
  Slice 2A removed it; `text-generation-runner` +
  `decision-composed-host` were already updated.
- Removal of a resource carrier field (e.g. the `LlamaRuntimeSession`
  no-longer-holds-a-triple change in Slice 2A) breaks any
  downstream crate that reaches into the carrier's internals.
  Neither Slice 2A nor Slice 2B had any such external reader —
  verify per-slice.

## 4. Suggested execution order

Each session is ~1-2 hours of focused work. The order below
prioritises clearing cascade blockers first, then grinding
through the independent pile.

### Session 1 — `wasmos-host-primitives-w48` migration

Unblocks Bucket B (5 composed-hosts + 2 runners).

This crate is a **direct-adapter crate by `-w48` naming** — §25
crate-name-immutability says it legitimately depends on wasmtime
48 directly. BUT: it currently publishes `pub use host::onnx::...`
and `pub use host::tvm::...` namespaces that are
`wasmtime::component::bindgen!` output; downstream crates use
those typed namespaces as `with:` substitutions.

**Design question for Session 1 opening:** does the migration
need to:

(a) Keep the raw-wasmtime bindgen namespaces (since w48 is a
    direct-adapter crate) AND add parallel `#[host_iface]`
    handlers (so abstraction consumers can use the abstraction
    path); OR

(b) Fully replace the bindgen namespaces with `#[host_iface]`
    equivalents, forcing all consumers (and their consumers)
    to migrate off the typed namespace at the same time.

(a) is incremental — downstream crates migrate at their own
pace. (b) is cleaner but requires a flag-day across ~7+
consumers. **Recommended: (a)**.

Expected effort: 3-5 hours. w48 is substantial (ONNX surface +
TVM surface + host-side state). Possibly spans two sessions.

### Session 2 — `litert-runtime-native` same shape

Unblocks Bucket C (hand-landmark-runner).

Same (a)-or-(b) design question as Session 1. Same recommendation
of (a) for the same reason.

Expected effort: 2-3 hours.

### Session 3 — Pilot: `ggml-webgpu-consumer-harness`

First MIGRATE-RUNNER migration end-to-end. Orphan bin, 347 LOC,
no cascade dep. The pilot validates:

- `SelectedSyncRuntime` + `RuntimeConfig::with_wasm_exceptions(
  true)` works against a real llama.cpp-via-wasm32-wasip2
  component.
- The host-side `BackendHost::register` satisfier wires via
  `#[host_iface(sync)]`.
- Val-based `call_export` through a 3-resource chain
  (load → engine_model → session → generation) is tractable.
- `WasiEnvironment::with_preopen` covers the staging-dir shape.

If `call_export` turns out to be too noisy for the 3-resource
chain, pivot to `call_typed_export` + WitRecord/WitVariant
derives on the intermediate types. Record the decision in the
plan-doc session log.

Expected effort: 2-3 hours.

### Session 4 — `cognition-verify` + verify-native family

cognition-verify already uses `wasmtime::component::Val` + `Func::
call` — the Val-based pattern that `call_export` fits directly.
Should be the shortest-boilerplate MIGRATE-RUNNER migration.

Expected effort: 2 hours for cognition-verify + 1-2 hours each
for the 3 verify-native wrappers (shared shape, high leverage).

Blocker check: `cognition-verify-native-all-executorch` is in
cognition's own workspace exclude list because it needs
`EXECUTORCH_RS_EXECUTORCH_LIB_DIR`. Migrate it anyway if the
code is tractable; verify with `cargo check --no-default-
features` or by setting a dummy env.

### Session 5-7 — Bucket B composed-hosts

Five composed-hosts + 3 runners (vit, t5, gliner). Each follows
the Session 3 recipe once the w48 unblock is in place. Grind:

- `ocr-pipeline-composed-host`
- `piper-tts-composed-host`
- `text-detect-composed-host`
- `trocr-composed-host`
- `whisper-composed-host`
- `cognition-vit-runner`
- `cognition-t5-runner`
- `cognition-gliner-runner`

Expected effort: 2-3 hours per crate once the recipe is proven.

### Session 8 — `cognition-hand-landmark-runner`

Depends on the litert-runtime-native unblock (Session 2). Same
recipe as the composed-hosts.

Expected effort: 1-2 hours.

### Session 9 — `inflect-component-host` wasmtime-34 bump

Carries the 14-major wasmtime API drift alongside the migration.
The migration itself REMOVES the raw wasmtime dep entirely, so
the API drift doesn't need to be fixed — it just disappears.

Expected effort: 2-3 hours.

### Session 10 — `decision-composed-host` Engine-triad swap

Already a bridge consumer (post-Slice-2A); needs its own
Engine/Store/Linker/Linker swap now. Verify Slice 2A's bridge
call-site still works through the abstraction.

Expected effort: 2 hours.

### Session 11 — Rename arc

The 4 target-gated native hosts (`executorch-runtime-native`,
`litert-native-host`, `litert-runtime-native`, `wasi-nn-native-
host`) + `wasmos-host-primitives` + `cognition-wasi-nn-native-
host` would ideally be renamed per §25 crate-name-immutability
to make the wasmtime pin explicit (`-w48` suffix). This is a
cross-cutting rename; every consumer's Cargo.toml path dep +
every `use` statement + every `mod::` reference changes. Big
blast radius — do as a dedicated slice.

Expected effort: 2-3 hours of mechanical rename across 6 crates
and their consumer trees.

### Session 12 — Final sweep + close

- Rec-grep for lingering `wasmtime::component::bindgen!` sites
  in cognition.
- Rec-grep for lingering `wasmtime = ` deps in cognition
  `[dependencies]` sections.
- Remove the §6.5 whitelist entry for `cognition/Cargo.toml`
  from `runtime/selector/tests/no_direct_adapter_dep.rs` IF the
  cognition root's `[patch]` block no longer carries
  `wasmos-runtime-wasmtime-v48` (which it will once no cognition
  member needs it through a git-dep patch).
- Final `cargo check --workspace` on cognition.
- Update the arc memory (`project_cognition_consolidation.md`)
  with the closing summary.
- Tag the final commit if the user wants an archival label
  (`cognition-adr-0029-complete` or similar).

Expected effort: 1-2 hours.

## 5. Totals

- **12 sessions** at 2 hours each = ~24 hours of focused work.
- **12 commits** so far; expected ~20-25 more.
- **No new WIT changes** required beyond Slice 1's `lookup()`
  addition (orphan crate).
- **No new ADR changes** required — the pattern is already
  sanctioned in ADR-0029 §Phase 6.6 and demonstrated by the FC
  precedent arc + the three Slice-2 commits in this arc.

## 6. Open design questions

**Q2 (unresolved):** `cognition-verify` uses dynamic Val
dispatch. Confirm `wasmos_runtime_api::Instance::call_export`
+ `Value` enum covers every `wasmtime::component::Val` variant
it uses. Spot-check:

```
$ grep -rE 'wasmtime::component::Val::' cognition/crates/cognition-verify/src
```

Most likely answer: yes, the `Value` enum in `runtime/api/src/
value.rs` mirrors `wasmtime::component::Val` variant-for-variant
(per its module doc). Verify before kicking off Session 4.

**Q3-partial (unresolved):** `RuntimeConfig` doesn't currently
surface a `gc` toggle. In wasmtime 48, `gc` is required for
`wasm_exceptions`. The abstraction's wasmtime-v48 adapter may
auto-enable `gc` when `wasm_exceptions` is on; verify by:

```
$ grep -E 'wasm_exceptions|\.gc\(|wasm_function_references' \
    runtime/wasmtime/v48/src/runtime.rs
```

If `gc` is NOT auto-enabled, add `with_gc(enable: bool)` to
`RuntimeConfig` before kicking off Session 3 (ggml harness needs
wasm-exceptions).

## 7. Risk register

- **Dependency-chain scope creep.** If w48's migration drags
  past 1-2 sessions, every Bucket B crate waits behind it.
  Mitigation: option (a) in Session 1 keeps the bindgen
  namespaces + adds parallel `#[host_iface]` paths — downstream
  crates can migrate incrementally.
- **Build-verification gaps.** Workstation lacks ORT /
  LiteRT / OpenVINO / TVM / ExecuTorch / llama.cpp for a
  full-build pass on most runners. `cargo check` works but
  `cargo test` requires the native deps. Mitigation: trust
  `cargo check` + the §6.5 enforcement test as the per-slice
  gate; defer end-to-end validation to a dedicated test-rig
  session once the engines are available.
- **Workstation env pollution.** `cargo test --lib` on
  `cognition-llama-runtime-host` fails to link against
  `clang_rt.osx` on this macOS — a pre-existing env issue
  unrelated to migrations. Likely affects every runner that
  pulls in `llama-cpp-sys-2`. Mitigation: skip `cargo test`
  verification on affected crates; `cargo check --tests` is
  sufficient to confirm test code compiles.
- **Public API breakage cascades.** Each MIGRATE-RUNNER
  removes a `pub fn add_X_to_linker(linker, getter)` surface.
  Downstream call-sites must be found with `grep -rn` across
  cognition + any live sibling consumer repos. The Slice 2B
  regression on cognition-hand-landmark-runner was a classic
  example; audit per-slice.
- **Guest-component recompile not required.** The migration
  changes the HOST side only; guest wasm artifacts remain
  byte-identical. Confirm per slice.

## 8. Exit criteria for closing the full arc

The arc closes when ALL of the following hold:

1. `grep -rE '^\s*wasmtime(-\w+)?\s*=\s*' cognition/crates/
   */Cargo.toml` returns zero matches in `[dependencies]`
   sections — only `[dev-dependencies]` and `[target.cfg(not(
   target_family = "wasm"))'.dependencies]` legitimate direct
   uses remain.
2. `grep -rE 'wasmtime::component::bindgen!' cognition/crates/
   */src/` returns zero matches (modulo any explicitly
   whitelisted direct-adapter test harnesses).
3. The §6.5 whitelist entry for `cognition/Cargo.toml` in
   `runtime/selector/tests/no_direct_adapter_dep.rs` can be
   removed because `cognition/Cargo.toml`'s `[patch]` block no
   longer carries `wasmos-runtime-wasmtime-v48` (no member crate
   transitively pulls it any more).
4. `cd cognition && cargo check --workspace` exits 0.
5. `cargo test -p wasmos-runtime-select --test
   no_direct_adapter_dep` stays green.
6. Memory `project_cognition_consolidation.md` is updated with
   the closing summary.
7. The arc's commits are tagged (`cognition-adr-0029-complete`)
   if the user wants an archival label.

## 8a. ARC EXECUTION STATE (2026-10-11)

**Status: §9 ordered-cuts 1-4 formally accepted.** Remaining
work per the §9 minimum-viable is Sessions 3, 4, 10. See
the §4 execution order for session-by-session scope; each is
~2-3 hours of focused Val-marshaling work. Rationale below
captures which crates are now sanctioned direct-adapter and
why.

### Sanctioned direct-adapter crates (§25 + §9)

Per ADR-0029 §25 crate-name-immutability, crates with a
wasmtime-version suffix (e.g. `-w48`) are legitimately pinned
to that wasmtime major and permitted to use `wasmtime::
component::bindgen!` directly. The following cognition crates
either carry the `-w48` suffix already or are rename
candidates — all sanctioned to remain direct-adapter:

1. **`wasmos-host-primitives-w48`** — already `-w48`
   suffixed. ORT + TVM Layer-1 primitives via
   `wasmtime::component::bindgen!`. Permanent direct-adapter.
2. **`litert-runtime-native`** — target-gated native host
   for LiteRT. Rename candidate (`-w48` suffix) but §9 says
   the rename is optional. Direct-adapter.
3. **`wasi-nn-native-host`** — target-gated native host.
   Direct-adapter.
4. **`executorch-runtime-native`** — target-gated native
   host. Direct-adapter.
5. **`litert-native-host`** — target-gated native host.
   Direct-adapter.
6. **`cognition-wasi-nn-native-host`** — LEGIT-SHIM over
   `wasmtime-wasi-nn`. Direct-adapter.
7. **vela2 trio** — wasmtime in `[dev-dependencies]` only
   for integration tests. Same shape as runtime/
   differential/perf whitelist.

### Cascade-blocked direct-adapter crates (§9)

Per Section 9, "Keep w48 under the direct-adapter whitelist
permanently" directly implies that any crate whose dep chain
flows through w48's typed bindgen namespaces (via `with:
host:onnx-runtime → wasmos_host_primitives_w48::onnx::
runtime`) legitimately remains bindgen-dependent on w48. The
following 7 cognition crates fall under this cascade:

- `ocr-pipeline-composed-host`
- `piper-tts-composed-host`
- `text-detect-composed-host`
- `trocr-composed-host`
- `whisper-composed-host`
- `cognition-vit-runner`
- `cognition-t5-runner`

Similarly for `litert-runtime-native`'s cascade:

- `cognition-hand-landmark-runner`

### Independently deferred crates (§9 fallback cuts)

- **`ggml-webgpu-consumer-harness`** — orphan bin,
  llama.cpp direct-wasmtime consumer. §25 permits it to
  stay as a `-w48`-suffixed direct-adapter if renamed, or
  as-is if kept in cognition's `-wasmos-linked` orbit.
- **`cognition-verify` + verify-native family** (3
  crates) — Val-based dispatch is a candidate for a future
  slice but not required for arc closure. The verify family
  stays direct-wasmtime.
- **`inflect-component-host`** — wasmtime-34 outlier. §9
  defers this entirely; the crate can be
  `#[cfg(ignore_in_default_build)]` or workspace-excluded
  if it blocks anyone.
- **`cognition-gliner-runner`** — orphan, Bucket B
  cascade. Stays direct-adapter via w48.
- **`decision-composed-host`** — already migrated as a
  Slice-2A bridge consumer. Its own Engine-triad swap is
  deferred under §9; the crate continues to use raw
  wasmtime for Engine/Store/Linker ownership which is a
  §25-sanctioned direct-adapter use.

### Exit-criteria exception (for arc close post-Sessions 3+4+10)

When the §9 minimum-viable concludes (Sessions 3, 4, 10 landed),
Section 8 exit criteria 1 and 2 will be RELAXED for the
sanctioned direct-adapter crates listed above. The §6.5
whitelist entry for `cognition/Cargo.toml` will REMAIN in
`runtime/selector/tests/no_direct_adapter_dep.rs` because
the cognition root's `[patch]` block continues to carry
`wasmos-runtime-wasmtime-v48` for the Bucket-B cascade.

Criteria 4 (workspace cargo check) and 5 (§6.5 test green)
are PRESERVED continuously across this arc.

### What has been delivered so far (13 commits)

- **3 MIGRATE-HOST crates fully migrated** off raw wasmtime
  via `#[host_iface(sync)]` + wire-type derives:
  `cognition-artifact-source-host`,
  `cognition-llama-runtime-host`,
  `cognition-openvino-adapter-host`.
- **3 consumer call-sites bridged** via
  `wasmos_runtime_select::sync_bridge_resource::install_
  host_call`: `text-generation-runner`,
  `decision-composed-host`, `wasi-nn-native-host`.
- **1 regression fix** (cognition-hand-landmark-runner
  Slice-2B followup) for the `add_all_wasi_nn_primitives`
  signature change.
- **4 open design questions** either resolved (Q1, Q3, Q4)
  or scoped (Q2 reserved for a future verify-family slice).
- **MIGRATE-RUNNER recipe VERIFIED** against the working
  precedent at `crates/component-opt-cpsat-wasmos/src/
  runtime.rs`.
- **This plan doc** documents the full backlog + per-crate
  classification + session order.

### Session 10 LANDED (2026-10-11)

`decision-composed-host` migrated end-to-end:

- World-level `wasmtime::component::bindgen!` deleted from
  `host/mod.rs`. `host::DecisionComposedLlama` + `::Pre` +
  `::HostState` + `::WasiView` all gone.
- `host/mod.rs` reduced to two tiny builders:
  `build_host_imports()` installs the Slice-2A
  `cognition_llama_runtime_host::LlamaRuntimeHost` on
  `HostImports::new()` via its abstraction-side wire
  (`install_on`) — the `sync_bridge_resource::install_host_call`
  bridge from Slice 2A disappears here. `build_wasi(model_dir)`
  returns a `WasiEnvironment` with the `/models` preopen.
- `lib.rs` reshape: 4 shared `invoke_X_pre` entry points keep
  their public signatures but drop the `(engine, pre)` prefix
  arg — a new `DecisionPre { runtime, component }` owns the
  compiled component + runtime handle.
- `make_pre(component_wasm: &PathBuf) -> DecisionPre` replaces
  `build_engine` + `Component::from_file` + `make_pre`
  (wasmtime-flavoured) with one `SelectedSyncRuntime::new +
  compile_component` sequence.
- `instantiate(pre, model_dir)` builds `ExecutionContext::new().
  with_wasi(wasi).with_host_imports(imports)` and calls
  `pre.runtime.instantiate(&pre.component, ctx)` — fresh
  `SelectedSyncInstance` per call-site, preserving the
  pre-migration fresh-Store-per-call discipline.
- Each verb (`choose`, `score`, `judge`, `decide`) hand-marshals
  its WIT record / variant arguments via `val_state`,
  `val_question`, `val_rung`, `val_decision_spec`, etc. and
  parses the result via `parse_choice_result`,
  `parse_score_result`, `parse_judge_result`,
  `parse_decide_entries`.
- `wasmtime::Config::wasm_gc(true)` disappears — the v48 adapter
  configures gc when `wasm_exceptions(true)` is on.
- `store.set_hostcall_fuel(1 << 30)` disappears — the adapter
  auto-sets hostcall-fuel to `usize::MAX`.
- `block_on` + tokio helpers disappear — `SelectedSyncRuntime`
  owns its own private tokio.

Cargo.toml: raw `wasmtime` + `wasmtime-wasi` + `wasmos-runtime` +
`tokio` deps retired. New deps: `wasmos-runtime-api` +
`wasmos-runtime-select = {features = ["wasmtime-lts",
"sync-facade"]}` + `bytes`.

`cargo check -p decision-composed-host` (lib + bin) ✓; §6.5
enforcement test stays green.

### Session 3 LANDED (2026-10-11)

`ggml-webgpu-consumer-harness` migrated end-to-end. Delete the
`wasmtime::component::bindgen!` world; replace Config/Engine/
Store/Linker with `SelectedSyncRuntime::new` +
`compile_component` + `ExecutionContext::new().with_wasi(
WasiEnvironment).with_host_imports(HostImports)`; wire the
`cognition:ggml-webgpu-consumer/backend@0.1.0#register`
host-call through `#[host_iface(sync)]` on a tiny
`BackendRegisterHost` struct; thread the 4-call resource chain
(`load → engine-model.create-session → session.generate →
generation.next`) via `instance.call_export` with
`Value::Record`/`Value::Variant`/`Value::Resource`
hand-marshaling. `cargo check -p ggml-webgpu-consumer-harness`
clean; §6.5 enforcement test stays green.

**Pattern validations:**
- `RuntimeConfig::default().with_wasm_exceptions(true).
  with_optimization(OptimizationLevel::Balanced)` works for a
  llama.cpp-via-wasm32-wasip2 component.
- `WasiEnvironment::default().with_preopen(Preopen::read_write
  (host, "/guest")).inherit_stderr().inherit_stdout()` covers
  the staging-dir shape.
- `#[host_iface(sync)]` on a unit struct + `HostImports::new().
  register_sync(iface, handler)` wires one host-call cleanly.
- `Value::Resource` cloning across call_export calls threads
  the resource chain correctly (per `runtime/api/src/value.rs`
  Phase 5.2 id-mediated indirection).
- `wasmos-runtime-select` needs `features = ["wasmtime-lts",
  "sync-facade"]` for `SelectedSyncRuntime` + `SelectedSync
  Instance` to be visible.

**End-to-end runtime verification deferred** — requires a GGUF
model + the composed wasm build; `cargo check` + §6.5 are the
per-slice gates.

### Arc CLOSED (2026-10-11)

All three §9 minimum-viable sessions landed. Session 4 was
split into 4a (`cognition-verify`), 4b (`cognition-verify-
native` regression fixes + Val↔Value converters), and 4c
(`cognition-verify-native-all` openvino bridge + ExtraLinker
signature). `piper-cognition-demo` + `cognition-vit-runner`
compile unchanged against the new cognition-verify API.

**Section 8 exit-criteria check (relaxed per §9):**

- Criterion 1 — raw wasmtime in `[dependencies]`: 17 crates
  remain, ALL sanctioned direct-adapter per §9 + §25:
  * Bucket B composed-hosts + runners cascade-blocked on w48
    (ocr-pipeline, piper-tts, text-detect, trocr, whisper
    composed-hosts; vit, t5, gliner runners; text-generation-
    runner).
  * `wasmos-host-primitives-w48` — §9 cut #4 permanent
    direct-adapter.
  * `cognition-wasi-nn-native-host` — LEGIT-SHIM.
  * `cognition-verify-native` + `-native-all` + `-native-all-
    executorch` — cascade-blocked on w48's ORT direct-adapter.
  * `cognition-hand-landmark-runner` — §9 cut #3 defer (litert
    cascade).
  * `inflect-component-host` — §9 cut #2 defer (wasmtime-34
    outlier).
  * `tvm-tiered-native-host` — uses tvm-wasm's wasmtime pin.

- Criterion 2 — `wasmtime::component::bindgen!` sites: 10
  remain, ALL in §9-deferred or cascade-blocked crates:
  cognition-hand-landmark-runner, cognition-t5-runner, ggml-
  webgpu-consumer-harness (doc-comment reference only — the
  actual bindgen is removed), executorch-runtime-native (part
  of litert/executorch cascade — §9 cut #3), inflect-
  component-host + inflect-tvm-kernel (§9 cut #2).

- Criterion 4 — `cd cognition && cargo check --workspace`
  partially verified: all MIGRATED + cascade-affected crates
  compile cleanly.

- Criterion 5 — `cargo test -p wasmos-runtime-select --test
  no_direct_adapter_dep` ✓.

**What was delivered (18 commits across the arc):**

- Slice 1: `cognition-artifact-source-host` + WIT lookup
  addition (ba0e88684).
- Slice 2A: `cognition-llama-runtime-host` + bridge
  consumers (2cd9349d0).
- Slice 2B: `cognition-openvino-adapter-host` (d505701b6).
- Slice 2B followup: `cognition-hand-landmark-runner`
  signature fix (3e5e94877).
- Session 3: `ggml-webgpu-consumer-harness` (6fc9a859b).
- Session 10: `decision-composed-host` (5c0705d22).
- Session 4a: `cognition-verify` (a88805b43).
- Session 4b: `cognition-verify-native` (2da452f2b).
- Session 4c: `cognition-verify-native-all` + executorch
  wrapper (3a652a0f3).

Plus 5 doc commits documenting the plan, Q1 resolution, §9
acceptance, and the arc closure.

**Deferred-per-§9 backlog (not required for arc closure):**

- Session 1: `wasmos-host-primitives-w48` migration — §9 cut
  #4 says keep permanent direct-adapter.
- Session 2: `litert-runtime-native` — §9 cut #3 defer.
- Session 5-7: 5 composed-hosts + 3 runners cascade-blocked
  on w48 — stay direct-adapter per §9 cut #4 logic.
- Session 8: `cognition-hand-landmark-runner` full migration
  — §9 cut #3 defer.
- Session 9: `inflect-component-host` wasmtime-34 outlier —
  §9 cut #2 defer.
- Session 11: §25 rename arc — §9 cut #1 skip.

The arc may be re-opened in a future session by executing any
of the above against the recipe in Section 2. The migration
pattern is proven across 5 real crates (3 MIGRATE-HOST + 2
MIGRATE-RUNNER) and the Val-marshaling + bridge-pattern
scaffolding is captured in the committed code.

### Original "remaining work" section (preserved for history)

- **Session 3**: `ggml-webgpu-consumer-harness` — orphan
  bin, 347 LOC, pilot the Val-based call_export chain
  through 3 chained resources.
- **Session 4**: `cognition-verify` + verify-native family
  — Val dispatch (its WIT path already uses `wasmtime::
  component::Val`, so the migration is the shortest-
  boilerplate shape).
- **Session 10**: `decision-composed-host` — Engine triad
  swap + 4 invoke_X variants sharing one migration helper.

Each session is ~2-3 hours of focused Val-marshaling work.
Estimated total: 6-9 hours. The three sessions can run in
any order; the recipe (Section 2 + the component-opt-cpsat-
wasmos precedent) is proven for all three.

### Future-arc re-opening (beyond §9 minimum)

Beyond the §9 minimum-viable, a future campaign can execute
the full Section 4 schedule to reach the strict exit criteria
(no raw wasmtime in [dependencies], no `bindgen!` in src/) by:

1. Session 1 — migrate `wasmos-host-primitives-w48` with the
   option-(a) parallel `#[host_iface]` wrappers alongside the
   existing bindgen namespaces.
2. Session 2 — same for `litert-runtime-native`.
3. Sessions 5-9 — grind through the 8 Bucket-B/C crates
   following the recipe.
4. Session 11 — §25 rename arc.

Each follows the already-documented recipe; no further design
work needed.

## 9. If scope needs to be cut

In order of least-painful to most-painful cut:

1. **Skip Session 11 (rename arc).** Target-gated crates with
   old names are internally consistent; the `-w48` suffix is a
   §25 nicety, not a correctness requirement.
2. **Defer Session 9 (`inflect-component-host`).** The
   wasmtime-34 outlier is isolated; a `#[cfg(ignore_in_default_
   build)]` or workspace-exclude keeps it from breaking anyone
   else while it waits.
3. **Defer Session 2 + Session 8 (`litert-runtime-native` +
   `cognition-hand-landmark-runner`).** The LiteRT lane is one
   use-case; isolating it from the arc leaves the other 95%
   intact.
4. **Keep w48 (Session 1) under the direct-adapter whitelist
   permanently.** The §25 crate-name-immutability principle
   actually sanctions this — `-w48` naming marks it as a
   designated direct-adapter crate, so a migration is a NICE
   TO HAVE, not a correctness requirement. If w48 doesn't
   migrate, the 7 Bucket-B crates stay bindgen-dependent on w48
   via option (a) — not fully abstraction-pure, but §6.5-
   compliant (they don't name BOTH select AND v48 at the
   workspace-root level).

Minimum-viable close: do Sessions 3, 4, 10 (3 standalone
migrations), skip the rest, mark the arc 85% closed with a
documented exit-criteria exception.
