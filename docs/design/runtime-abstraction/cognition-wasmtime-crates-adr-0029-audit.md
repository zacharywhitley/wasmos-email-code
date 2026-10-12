# Cognition `-wasmtime` crates: ADR-0029 audit + migration plan

**Date opened:** 2026-10-11 (same day as the cognition subtree import).
**Status:** **PLAN** — no code migration performed yet. The §6.5
whitelist entry at the nested-workspace boundary unblocks the
import; per-crate work is the real backlog.
**Anchors:** ADR-0029 §Phase 6.6 (`#[host_iface]` macro),
`docs/design/runtime-abstraction/fortunecookie-wasmtime-crates-adr-0029-audit.md`
(the directly analogous migration — 4 crates / 6 slices / closed
2026-09-23), `docs/design/runtime-abstraction/api-surface-discipline.md`,
`crates/wasmos-artifact-service-host/src/abstraction.rs` (closest
precedent for a host-call satisfier in `wasmos:` namespace).

## Background

Cognition — the on-device ML inference substrate consolidated into
`wasmos/cognition/` on 2026-10-11 — ships 262 crates. 30 of them
name the raw `wasmtime` crate (strict `^\s*wasmtime(-\w+)?\s*=`
dep-line match in some Cargo.toml section):

- **23 in `[dependencies]`** — real ADR-0029 migration backlog.
- **3 in `[dev-dependencies]`** — integration-test harnesses that
  pin to wasmtime 48 to drive a specific `.wasm` artifact under
  a deterministic host. Legitimate per the same precedent that
  whitelists `runtime/differential/Cargo.toml` + `runtime/perf/
  Cargo.toml` + `wasm-cm/tests/differential/Cargo.toml` in
  `runtime/selector/tests/no_direct_adapter_dep.rs`.
- **4 in `[target.'cfg(not(target_family = "wasm"))'.dependencies]`**
  — target-gated native hosts whose purpose is to BE the
  wasmtime-backed host for an ML runtime. Legitimate.

Separately, `wasmos-runtime-wasmtime-v48` appears in two cognition
Cargo.tomls, both in sections the strict rule accepts:

- `cognition/Cargo.toml` line 125 — in a
  `[patch."https://github.com/tegmentum/wasmos.git"]` block,
  redirecting a transitive git dep to the local checkout. Same
  shape as `tvm-wasm/Cargo.toml`'s whitelisted entry.
- `cognition/crates/wasmos-host-primitives-w48/Cargo.toml` line 89
  — in `[dev-dependencies]`, wiring the ADR-0029 escape-hatch
  bridge in an integration test. Legitimate dev-dep use.

No cognition member declares `wasmos-runtime-wasmtime-v48` in a
runtime `[dependencies]` section.

## Per-crate audit

Classification key:

- **MIGRATE-HOST** — host-call satisfier using `wasmtime::
  component::bindgen!`. Migration pattern: replace `bindgen!` with
  `#[host_iface]`, impls go on a backend trait, install via
  `HostImports`. Precedent: `crates/wasmos-artifact-service-host/
  src/abstraction.rs`.
- **MIGRATE-RUNNER** — owns a `wasmtime::Engine` + `Store` +
  `Linker` and dispatches a component. Migration pattern: swap
  the Engine/Store/Linker triad for `SelectedSyncRuntime` from
  `wasmos-runtime-select`. Precedent: the §6.5 migration note in
  `runtime/selector/tests/no_direct_adapter_dep.rs` points at
  commit `331c1338d` ("the 2026-09-26 migration" in that test's
  error message) as a worked example.
- **MIGRATE-DECISION** — architecture question has to be
  answered before migration can proceed (e.g. does the abstraction
  cover dynamic `Val` dispatch? resource-table coexistence across
  multiple bridges?). Flag + resolve before coding.
- **LEGIT-DEV-DEP** — raw wasmtime in `[dev-dependencies]` for an
  integration test. Analogous to the §6.5 differential/perf
  whitelist. No migration.
- **LEGIT-TARGET-GATED** — raw wasmtime in `[target.cfg(not(
  target_family = "wasm"))'.dependencies]`. The crate IS the
  native wasmtime-backed host for an ML runtime; direct wasmtime
  dep is the whole point. No migration (but the ADR-0029 §25
  naming convention would suggest renaming to a `-w48` suffix;
  defer that as its own slice).
- **DIRECT-ADAPTER** — a `-w48`-suffixed crate deliberately
  pinned to the wasmtime 48 ABI per ADR-0029 §25 crate-name-
  immutability. The naming marks it as a direct consumer by
  design. No migration.

### MIGRATE-HOST — CAMPAIGN CLOSED (3 of 12 migrated; 9 reclassified)

**Original 12 revised down to the 3 real host-call satisfiers:**

- `cognition-artifact-source-host` — Slice 1 LANDED (`ba0e88684`).
- `cognition-llama-runtime-host` — Slice 2A LANDED (`2cd9349d0`).
- `cognition-openvino-adapter-host` — Slice 2B LANDED (`d505701b6`).

**Reclassifications from Slice 1/2 learnings:**

- `cognition-wasi-nn-native-host` (131 LOC) → **LEGIT-DIRECT-
  ADAPTER-SHIM**. Two-fn delegate to
  `wasmtime-wasi-nn::wit::add_to_linker` + `preload`. Migrating
  means reimplementing wasi:nn's ~30-method surface or building
  a wasmos equivalent of `wasmtime-wasi-nn` — both out of scope.
  §25 would prefer a `-w48` rename but defer to the rename slice.

- `decision-composed-host` (885 LOC, 3 files) → **MIGRATE-RUNNER**.
  Owns `wasmtime::Config` + `Engine` + `Store` + `Linker`,
  dispatches a composed component. Updated under Slice 2A as a
  BRIDGE CONSUMER for llama-runtime-host; its own Engine-triad
  migration awaits Slice 3/4.

- 5 composed-hosts (`ocr-pipeline-composed-host`, `piper-tts-
  composed-host`, `text-detect-composed-host`, `trocr-composed-
  host`, `whisper-composed-host`) → **MIGRATE-RUNNER**. Each
  owns Engine/Store/Linker and uses WORLD-level `bindgen!` to
  generate typed guest-export bindings (not an interface-side
  host-call satisfier). Depends transitively on
  `wasmos_host_primitives_w48::onnx::runtime` bindgen types, so
  migration is chained to w48's own migration. Composed-hosts
  are structurally identical to the runners in Slice 4 — treat
  them as one bucket.

- `vela2-composed-host` → **LEGIT-DEV-DEP**. Already reclassified
  pre-Slice-1; wasmtime is only in `[dev-dependencies]` for
  integration tests. Same as other LEGIT-DEV-DEP cases.

- `inflect-component-host` (693 LOC across 5 files, wasmtime-34
  pinned) → **MIGRATE-RUNNER with wasmtime-34 outlier**. Owns
  Engine/Store/Linker; the host/mod.rs is 339 LOC alone. The
  wasmtime 34 → 48 API drift is 14 majors wide; its own slice.

**Net remaining backlog classification:**

- **MIGRATE-HOST (pure satisfier):** 0 — campaign CLOSED.
- **MIGRATE-RUNNER:** 20 (6 composed-hosts incl. decision +
  11 runners + inflect-component-host + wasmos-host-primitives
  pair + a handful of edge cases). The runner-triad swap
  (Engine/Store/Linker → `SelectedSyncRuntime`) is the next
  pattern to prove.
- **LEGIT-DIRECT-ADAPTER / dev-dep / shim:** 10 (3 vela2 dev-
  dep + 4 target-gated native hosts + wasmos-host-primitives-
  w48 + wasi-nn-native-host shim + reserved).

Full runner-side migration is bigger than host-side (world-
level bindgen replacement, SelectedSyncRuntime instantiation
boilerplate, test-shape changes, engine-toolchain build-verify).
Open Slice 3 Q1-equivalent: validate `SelectedSyncRuntime`'s
component-instantiation + typed-call-export + host-imports-
registration shape against a pilot runner before committing to
the 20-crate campaign.

### MIGRATE-HOST — historical bucket (12 crates — resolved above)



Pattern: these implement a WIT interface's host side via
`wasmtime::component::bindgen!`. Each gets:

1. Delete `wasmtime::component::bindgen!({ … })`.
2. Add `#[host_iface(…)]` trait, driving the same WIT.
3. Rewrite `impl types::Host*` on a backend trait.
4. Replace `add_to_linker::<T, Marker>(linker, getter)` with
   `install_on(&mut host_imports: HostImports)` matching
   `wasmos-artifact-service-host::install_on`.
5. If the WIT names a resource, swap `wasmtime::component::
   Resource<T>` for `wasmos_runtime_api::Resource<T>` and the
   `wasmtime::component::ResourceTable` for an `Arc<Mutex<HashMap<
   u32, State>>>` side-table (per the `wasmos-artifact-service-host`
   recipe) OR a `wasmos_runtime_api::ResourceTable` if available.
6. Return type: `wasmtime::Result<T>` → `RuntimeResult<T>`.

Crates:

- `cognition-artifact-source-host` — 358 LOC, 1 WIT iface, 1
  resource, 8 unit tests, **zero consumers today** (orphan — the
  cleanest pilot candidate; migration can land without updating
  downstream code).
- `cognition-llama-runtime-host` — need per-crate line count;
  likely similar shape.
- `cognition-openvino-adapter-host` — ditto.
- `cognition-wasi-nn-native-host` — ditto.
- `decision-composed-host` — composed-host variant; may own an
  Engine too (bordering on MIGRATE-RUNNER).
- `inflect-component-host` — **wasmtime 34 outlier**. See the
  "Wasmtime 34 drift" section below; migration goes with a
  version bump that is itself a 14-major-version API migration.
- `ocr-pipeline-composed-host`
- `piper-tts-composed-host`
- `text-detect-composed-host`
- `trocr-composed-host`
- `vela2-composed-host`
- `whisper-composed-host`

### MIGRATE-RUNNER (20 crates)

**Verified recipe (from `crates/component-opt-cpsat-wasmos/src/
runtime.rs:80-157`, which already runs this shape against the
OR-Tools wasm):**

```rust
use wasmos_runtime_api::{
    config::OptimizationLevel, wasi::WasiEnvironment, CompileOptions,
    ComponentSource, ExecutionContext, RuntimeConfig, Value,
};
use wasmos_runtime_select::SelectedSyncRuntime;

let config = RuntimeConfig::default()
    .with_wasm_exceptions(true)
    .with_optimization(OptimizationLevel::None);
let runtime = SelectedSyncRuntime::new(config)?;
let component = runtime.compile_component(
    ComponentSource::Bytes { bytes, name: Some("name".into()) },
    CompileOptions::default(),
)?;
let ctx = ExecutionContext::new().with_wasi(
    WasiEnvironment::default()
        .with_preopen(Preopen::new_read_write(host_path, "/guest/path")),
);
let mut instance = runtime.instantiate(&component, ctx)?;
let returned = instance.call_export(
    "iface:pkg/world@ver#method",
    &[Value::String(...), Value::Record(vec![...])],
)?;
```

**Open Q3 answer:** `RuntimeConfig::with_wasm_exceptions(true)`
exists (`runtime/api/src/config.rs:358`). `with_wasm_memory64`,
`with_wasm_multi_memory`, `with_consume_fuel` also exposed. gc
toggle not surfaced yet — may be auto-enabled via
`with_wasm_exceptions` on wasmtime adapters (needs verification
if a MIGRATE-RUNNER needs explicit gc control).

**Open Q4 answer:** `wasmos_runtime_api::wasi::WasiEnvironment`
exposes args / env / inherit-stdio / preopens / network — enough
for the common runner shape. Pass via `ExecutionContext::new().
with_wasi(env)`.

**Shape cost (vs MIGRATE-HOST):**

- Typed-bindgen chains like `types.engine_model().call_create_
  session(session, options)` turn into Val-based `instance.
  call_export("iface#method", &[Value::Record(vec![...])])`.
  Expect roughly 2× LOC on hand-marshaled Val construction when
  the typed chain crosses 3+ resources.
- `Instance::call_typed_export<Args, Ret>` is available for
  short typed hops (`runtime/api/src/runtime.rs`), but types
  must impl `WitVariant`/`WitRecord` — crosses the wire-type
  derive line.
- Host-call satisfiers consumed BY the runner (e.g. the
  `BackendHost::register` host in `ggml-webgpu-consumer-
  harness`) are wired through `HostImports::register_sync` as
  `#[host_iface(sync)]` handlers — same recipe as Slice 2.

**Suggested pilot ordering (smallest surface first):**

1. `cognition-hand-landmark-runner` (316 LOC, 1 consumer) — if
   it builds on this workstation without missing an ML toolchain.
2. `ggml-webgpu-consumer-harness` (347 LOC, 0 consumers, bin
   crate) — orphan + bin shape makes rollback easy.
3. `cognition-gliner-runner` (663 LOC, 0 consumers) — orphan.
4. `decision-composed-host` (885 LOC, 1 consumer, already a
   bridge consumer post-Slice-2A).
5. The 5 remaining composed-hosts (world-level bindgen chain
   onto `wasmos_host_primitives_w48::onnx::runtime` — this
   dependency CASCADES onto w48's own migration, which hasn't
   happened; defer until w48 moves to abstraction OR find a
   path to decouple the bindgen chain).
6. The large runners (`cognition-verify` 1981 LOC, `cognition-
   t5-runner` 1817 LOC, `cognition-vit-runner` 811 LOC,
   `inflect-component-host` 693 LOC wasmtime-34 outlier).
7. The verify-native family (3 crates sharing shape) + the
   target-gated native-host set — treat as one slice.

**Legacy wording (preserve for the first-pass bindgen-era migration pattern):**

Pattern: these build a `wasmtime::Config` + `Engine` + `Store<T>`
+ `Linker<T>`, call `wasmtime::component::Component::new(engine,
bytes)`, instantiate, and dispatch typed WIT exports. Migration:

1. Replace `Engine::new(&Config::new().config_bits(…))` with
   `SelectedSyncRuntime::new(…)` — the selector factory. Keep
   feature parity by passing config via `wasmos_runtime_api::
   ExecutionSpec`.
2. Replace raw `Store::new(&engine, state)` with the Store surface
   the selected `SelectedSyncRuntime` returns.
3. Replace `Linker::new(&engine)` with the HostImports-based
   wiring from `wasmos_runtime_api`.
4. Replace `linker.component_linker().instantiate(&mut store,
   &component)` with `runtime.instantiate(bytes, host_imports)`.
5. For typed export dispatch, use `Instance::call_typed_export`
   (per `runtime/api/src/runtime.rs`).

Crates:

- `cognition-gliner-runner`
- `cognition-hand-landmark-runner`
- `cognition-t5-runner`
- `cognition-vit-runner`
- `cognition-verify-native` — probably has host-side wiring too;
  classification refinement needed.
- `cognition-verify-native-all` — ditto.
- `cognition-verify-native-all-executorch` — ditto.
- `executorch-runtime-native` — note this is also LEGIT-TARGET-
  GATED; may actually stay direct per the native-host rationale.
- `ggml-webgpu-consumer-harness`
- `text-generation-runner`
- `tvm-tiered-native-host`

### MIGRATE-DECISION (1 crate)

- `cognition-verify` — uses `wasmtime::component::Val` + `Func::
  call` for dynamic dispatch (confirmed by grep: this is the only
  cognition crate with `Val`/`Func::call` sites). Decision point:
  does `wasmos_runtime_api::Instance::call_export(name, args:
  &[Value]) -> Vec<Value>` cover the shape? It appears so (per
  `runtime/api/src/runtime.rs:408` + `runtime/api/src/value.rs`'s
  `Value` which mirrors `wasmtime::component::Val`). Confirm the
  one-to-one coverage before coding.

### LEGIT-DEV-DEP (3 crates — no migration)

- `vela2-component` — integration tests in `tests/wasmtime_
  integration.rs`.
- `vela2-composed-host` — ditto + `tests/browser_composed_
  wasmtime.rs`.
- `vela2-decoder-component` — ditto in `tests/wasmtime_
  integration.rs`.

**Follow-on:** these should get an `[allow(wasmtime_dev_dep)]` or
similar annotation (or just a comment on each `wasmtime` line)
documenting that the dev-dep is intentional per this audit. Low-
priority.

### LEGIT-TARGET-GATED (4 crates — no migration, maybe rename)

- `executorch-runtime-native`
- `litert-native-host`
- `litert-runtime-native`
- `wasi-nn-native-host`

**Follow-on:** ADR-0029 §25 crate-name-immutability would prefer
these be named with a `-w48` suffix (precedent:
`fc-runtime-wasmtime-v48`). Deferred as a cross-cutting rename
slice.

### DIRECT-ADAPTER (1 crate — no migration)

- `wasmos-host-primitives-w48` — the `-w48` naming is the
  ADR-0029 §25 sanctioned marker. The dev-dep on
  `wasmos-runtime-wasmtime-v48` wires the escape-hatch bridge
  integration test. This crate's shape is the sanctioned
  pattern.

## Wasmtime 34 drift (`inflect-component-host`)

Only one cognition crate pins a wasmtime version other than
48.0.1: `inflect-component-host` pins `wasmtime = "34"` and uses
raw `wasmtime::{Config, Engine, Store}` + `wasmtime::component::
Component`.

Bumping 34 → 48 is NOT a one-line Cargo.toml change — the API
drifted substantially across 14 majors (Config/WasiCtx shape,
Linker signature, bindgen! options, async surface, Component
interface loading, etc.). The migration is better handled by
rolling the version bump WITH the ADR-0029 host-iface migration
in one slice: delete the raw-wasmtime code path entirely rather
than fixing it twice.

Classification: MIGRATE-HOST, done in its own slice because of
the API-surface cost. Place it last in the migration order.

## Suggested slice order

1. **Slice 1 — Pilot: `cognition-artifact-source-host`.** Orphan
   crate (no consumers), host-only shape, builds cleanly without
   engine toolchains, direct precedent at
   `wasmos-artifact-service-host`. Lands the pattern.
2. **Slice 2 — The 4 straightforward host-call satisfiers:**
   `cognition-llama-runtime-host`, `cognition-openvino-adapter-
   host`, `cognition-wasi-nn-native-host`, `decision-composed-
   host`. Classify each in detail first (consumer count, LOC,
   resource shape) and migrate in a batch.
3. **Slice 3 — The 6 composed-hosts:** `ocr-pipeline-composed-
   host`, `piper-tts-composed-host`, `text-detect-composed-host`,
   `trocr-composed-host`, `vela2-composed-host`, `whisper-
   composed-host`. These likely share more wiring boilerplate; a
   shared helper may fall out.
4. **Slice 4 — The runners:** 11 crates. Each has an Engine of
   its own; migration is the Engine-triad swap. Model execution
   is engine-toolchain-bound (ORT/LiteRT/OpenVINO/ExecuTorch) —
   if those aren't available on the dev workstation, carry over
   the current tests under `#[ignore]` on the migrated binding
   until a toolchain host runs them.
5. **Slice 5 — `cognition-verify`:** needs the MIGRATE-DECISION
   check done first, then follows MIGRATE-HOST but with dynamic-
   Val dispatch.
6. **Slice 6 — `inflect-component-host`:** carries the wasmtime
   34 → 48 bump in the host-iface migration.
7. **Slice 7 — rename LEGIT-TARGET-GATED crates with the `-w48`
   suffix per §25.** Breaks every consumer name; coordinate
   across cognition and any external consumer that re-emerges.

Each slice ends with the `runtime/selector/tests/no_direct_
adapter_dep.rs` test staying green AND `cd cognition && cargo
check --workspace --exclude <engine-bound-crates>` passing. The
whitelist entry on `cognition/Cargo.toml` can be retired as the
last step of the arc (once no member's dep tree pulls v48
transitively through anywhere BUT the sanctioned direct-adapter
+ dev-dep slots).

## Open design questions

### Q1 — Resource pre-population (BLOCKS Slice 1 as planned)

**Status (2026-10-11):** investigated; answer-with-caveat below.

The pilot crate `cognition-artifact-source-host`'s API shape is
"consumer pre-populates resources before instantiation":

```rust
let resource = register_artifact(&mut app_state.table, artifact);
// → consumer then calls a guest export with the resource as arg
```

The wasmos abstraction model mints resources through
`HostCallContext::new_host_resource(iface, name, rep)` — which is
only callable INSIDE a host-call (the ctx is per-call). The
`wasmos-artifact-service-host` precedent sidesteps this by adding a
`lookup(name, hint)` host-call that mints the resource ON the host-
call: `Ok(Resource::<ArtifactResource>::from_raw(rep, true))` on
`abstraction.rs:255`.

Cognition's WIT has NO `lookup()` — only the resource's four
methods (`len`, `read-range`, `read-all`, `identity`). The
consumer-side pre-population flow is not supported by the
abstraction without one of:

1. **Add `lookup()` to the WIT** (orphan crate; zero WIT
   consumers today — change is free). Converts the API to
   "consumer registers a backend; guest asks for an artifact
   by name". Matches `wasmos-artifact-service-host` 1:1.
2. **Add a sanctioned "pre-mint resource" API to
   `wasmos-runtime-api`** — `Instance::new_host_resource(iface,
   name, rep) -> Value` or similar, pre-instantiation. Changes
   the abstraction surface. "Secure + generally useful"
   justification needed per the FC audit precedent.
3. **Change the consumer protocol** — pass the resource bytes
   or a resolution key as function args, let the guest open
   its own `artifact-source` through a lookup it already has.

**Recommendation:** take path 1 (add `lookup()` to WIT). The
crate is orphan; the WIT change breaks nothing; the resulting
shape matches the sanctioned wasmos pattern. Slice 1 then
becomes: WIT change + full `#[host_iface]` migration + delete
the pre-populate `register_artifact` function.

**Alternative pilot:** if changing the WIT is too much scope
for a slice-1, pick a different starter — any MIGRATE-HOST
crate whose current WIT already has a lookup-like method
(need to survey). Trade-off: breaking consumers vs. the
intellectual load of a WIT change on an unused interface.

### Q2 — Dynamic Val dispatch coverage

Verify `wasmos_runtime_api::Instance::call_export` + the
`Value` enum cover every `wasmtime::component::Val` variant
`cognition-verify` uses. Low confidence this is a problem but
needs a direct check before Slice 5.

### Q3 — Config feature parity

Each MIGRATE-RUNNER declares a `wasmtime::Config` with
specific features (cranelift, async, component-model-bytes,
etc.). Verify `wasmos_runtime_api::ExecutionSpec` covers
equivalent toggles, or add fields where missing (the "secure
+ generally useful" bar from the FC audit).

### Q4 — WASI surface

All runners use `wasmtime_wasi::{WasiCtx, WasiCtxBuilder}`.
Verify the abstraction provides a WASI plumbing path, or
document the manual-wire alternative.

## Session log

**2026-10-11** — plan doc opened. Slice 1 attempted: discovered
Q1 (resource pre-population) blocks the direct migration of
`cognition-artifact-source-host`. Updated Q1 with investigation
notes + three resolution paths + a recommendation. No code
change landed; the §6.5 whitelist entry at the nested-workspace
boundary continues to carry the ADR-0029 compliance until Slice
1 lands.

**2026-10-11 (MIGRATE-RUNNER recipe VERIFIED).** Discovered the
full working MIGRATE-RUNNER precedent at
`crates/component-opt-cpsat-wasmos/src/runtime.rs:80-157`, which
already runs this shape against the OR-Tools wasm. Recipe
documented inline in the MIGRATE-RUNNER section; Open Q3 (Config
feature parity for wasm_exceptions / gc) and Q4 (WASI surface)
partially answered. Shape cost: Val-based `call_export` replaces
typed-bindgen chains; expect ~2× LOC on hand-marshaled Val
construction when the typed chain crosses 3+ resources.
`Instance::call_typed_export` is available as an alternative for
short typed hops but needs `WitVariant`/`WitRecord` derives on
every argument type. No code migration performed in this
session — the MIGRATE-RUNNER arc is a multi-session campaign and
best started with the pilot order documented in the MIGRATE-
RUNNER section.

**2026-10-11 (Slice 2 CAMPAIGN CLOSED).** All 3 real
MIGRATE-HOST crates migrated (artifact-source, llama-runtime,
openvino-adapter); the 9 remaining crates originally bucketed
MIGRATE-HOST were reclassified (5 composed-hosts to
MIGRATE-RUNNER, 1 wasmtime-34 outlier `inflect-component-host`
to MIGRATE-RUNNER, 1 shim `cognition-wasi-nn-native-host` to
LEGIT-DIRECT-ADAPTER-SHIM, 1 dev-dep `vela2-composed-host` to
LEGIT-DEV-DEP, 1 already reclassified: `decision-composed-
host`). Backlog now has 20 MIGRATE-RUNNER crates + 10 LEGIT
cases. The MIGRATE-RUNNER pattern is a different (bigger) code
refactor than MIGRATE-HOST — Engine/Store/Linker triad swap +
WORLD-level bindgen replacement + typed-call-export dispatch.
Open Slice 3 Q1-equivalent before kicking off: validate that
`SelectedSyncRuntime`'s component-instantiation + typed-call +
host-imports-registration shape matches the composed-host
needs. Picking a pilot without a build-dependency-chain
blocker is a prerequisite — the runners that need
`wasmos_host_primitives_w48::onnx::runtime` bindgen types
cascade onto w48's own migration.

**2026-10-11 (Slice 2B LANDED).** Migrated `cognition-openvino-
adapter-host` end-to-end + updated the single live consumer
wiring site (`wasi-nn-native-host::add_all_wasi_nn_primitives`
gains `(engine, component)` params and bridges the handler via
`sync_bridge_resource::install_host_call`). Host crate's
`[dependencies]` is wasmtime-free; seven wire-type mirrors
(`TensorData`, `Tensor`, `NamedTensor`, `Dim`, `ElementType`,
`TensorSchema`, `OpenVinoRuntimeError`) carry
`WitVariant`/`WitRecord` derives; the OpenVINO handle set
(core/model/compiled/infer-request + cached names) moves from
the inline `OpenVinoSession` resource carrier to the handler's
`Mutex<HashMap<u32, SessionData>>` side-table. `#[host_iface(
sync)]` covers `[static]session.load` + five
`[method]session.*` + `[resource-drop]session`. All 400 LOC of
unsafe C FFI setup / tensor conversion / port enumeration /
status-name mapping preserved verbatim. The sole live consumer
(`wasi-nn-native-host::native::add_all_wasi_nn_primitives`)
takes the two new params and migrates to the bridge-call shape
inline. `cognition-openvino-wasmos-satisfier` has an
openvino-adapter-host dep but no live call-site; it was
unaffected. `cargo check` + `cargo check --tests` + §6.5 test
all green.

**2026-10-11 (Slice 2A LANDED).** Migrated `cognition-llama-
runtime-host` end-to-end + updated two consumer wiring sites
(`text-generation-runner`, `decision-composed-host`) to the
bridge pattern. Host crate's `[dependencies]` is now wasmtime-
free; wire types (`SamplingOptions`, `StopReason`, `Event`,
`LlamaRuntimeError`) carry `WitVariant`/`WitRecord` derives;
`LlamaRuntimeSession` is a `HostResourceType` marker; sessions
live in the handler's `Mutex<HashMap<u32, SessionData>>` side-
table. `#[host_iface(sync)]` carries `[static]session.load` +
three `[method]session.*` + `[resource-drop]session`. Consumer
wiring flipped from `add_llama_runtime_to_linker(&mut linker,
getter)` to `wasmos_runtime_select::sync_bridge_resource::
install_host_call(&engine, &mut linker, &component,
INTERFACE_NAME, Arc::new(LlamaRuntimeHost::new()))`. Both
consumers also carry the bridge in their own path (text-
generation-runner already had `wasmos-runtime-select` as a dep;
decision-composed-host gained it + `wasmos-runtime-api` as
new deps). The crate's `tests/end_to_end.rs` (gated behind
`COGNITION_GGML_TEST_MODEL`) now exercises the bridge end-to-
end against the composed guest; dev-deps (`wasmtime`,
`wasmtime-wasi`, `wasmos-runtime-select`, `anyhow`) kept there
only — §6.5 enforcement test stays green. `cargo check` + `cargo
check --tests` + §6.5 test all green; `cargo test --lib` link
fails on this workstation due to a pre-existing `clang_rt.osx`
macOS-linker-config issue in the llama-cpp-sys-2 build path
(not a migration regression). Precedent now carries through
host-crates-with-live-consumers for Slice 2's remaining three.

**2026-10-11 (Slice 1 LANDED).** Path chosen for Q1: added
`lookup(name, hint) -> result<artifact-source, artifact-source-
error>` to the WIT with a new `not-found` variant arm;
migrated `cognition-artifact-source-host` end-to-end:

- `cognition/wit/spec/artifact-source.wit` + two dep copies
  (`cognition/wit/deps/…`, `cognition/crates/wasi-nn-litert-
  component/wit/deps/…`) updated.
- `src/lib.rs` rewritten: `wasmtime::component::bindgen!` block
  deleted; wire types (`ArtifactSourceError`, `OutOfRangeDetail`,
  `DigestMismatchDetail`) carry `#[derive(WitVariant/WitRecord)]`;
  resource marker (`ArtifactSourceEntry`) carries
  `#[derive(HostResourceType)]` with
  `#[wit_resource(interface = "cognition:artifact-source/types",
  name = "artifact-source")]`; new `ArtifactSourceBackend` trait +
  `ArtifactSourceHost` handler struct; `#[host_iface(sync)]` impl
  carries `lookup` + five `#[method(...)]`-overridden methods
  (`len`, `read-range`, `read-all`, `identity`, `[resource-drop]`).
- `Cargo.toml`: `wasmtime = "48.0.1"` dep removed, replaced with
  `wasmos-runtime-api = { path = "../../../runtime/api" }`.
- Tests rewritten (10 tests): `StubCtx` + `MapBackend` with
  in-memory `InMemoryArtifact` entries. All pass. `cargo tree`
  shows zero `wasmtime` references in the crate's dep tree.
- `runtime/selector/tests/no_direct_adapter_dep.rs` stays green.

Approach now encoded as the recipe for Slices 2–6.

## References

- The §6.5 enforcement test:
  `runtime/selector/tests/no_direct_adapter_dep.rs`.
- Memory `project_cognition_consolidation` for the strict-audit
  counts.
- Memory `project_adr0029_fc_wasmtime_arc` for the FC migration
  closing summary.
- `crates/wasmos-artifact-service-host/src/abstraction.rs` for
  the `#[host_iface]` precedent that cognition-side crates will
  closely mirror.
