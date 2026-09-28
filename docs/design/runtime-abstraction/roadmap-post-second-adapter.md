# Roadmap: post-second-adapter runtime-abstraction work (2026-09-26)

**Scope:** everything the runtime-abstraction / adapter arcs of
2026-09-26 identified as genuinely-remaining work but explicitly
didn't land. Grouped by tier (leverage × tractability), sequenced
against dependencies, sized against the session's estimation
convention (small = hours; medium = 1-3 days; weeks = single
arc; months = multi-arc program).

**Not a task list.** Each arc gets a Slice 0 plan doc of its own
when it opens (per the session's `selector-migration-arc.md`,
`second-adapter-arc.md`, `engine-independence-arc.md`,
`second-adapter-path-b-arc.md` precedent). This roadmap is the
route map that says WHICH arc to open next + why.

**Ground state (2026-09-26 evening, `origin/main` at
`fc27707a8`):**

- ADR-0029 runtime abstraction complete + selector migration
  complete (14 crates).
- Engine-independence arc complete (5 of 6 items closed).
- Second-adapter arc Path A COMPLETE — wamr-cm ships
  compile/instantiate/call, HostImports plumbing, sync-facade,
  consumer_state carrier. Differential vs wasmtime v48 green
  un-ignored (58 agreements, 0 disagreements).
- Second-adapter arc Path B OPEN — plan + recon landed, Slice 2
  skeleton `runtime/browser/` compiles; Slices 3-6 blocked on
  browser test infra.
- ADR-0034 (adapter capability-taxonomy) accepted.
- Documentation: state-of-the-abstraction.md current; friction
  ledger populated with 8 entries (6 closed, 1 documented gap,
  1 architectural note).

---

## Tier A — high leverage, tractable next

### A1. WASI-in-wamr-cm arc

**Value:** the single biggest gate. Unlocks most real
consumer swaps (vtpm-wasm, hwtpm-host, pkcs11-bridge/harness,
girder, tvm-wasm) — every one imports at least some `wasi:*`
today. Without WASI in wamr-cm the `SelectedRuntime` feature-
flag swap works mechanically but the guest hits `MissingImport`
at instantiate time (documented in friction-ledger entry
#7-adjacent).

**Two candidate paths:**

- **A1a — wamrx built-in WASI (fast).** wamrx exposes
  `wasm_runtime_init_libc_wasi` which wires WAMR's own
  wasi-preview1 support. wamr-cm-side change:
  `wasm-cm/hosts/wamr-cm/src/host_engine_impl.rs::instantiate`
  gains an opt-in that invokes it. Consumers get preview1
  (fs / clocks / random / env / cli). Preview2 guests (the
  common wit-bindgen 0.3x+ shape) need a preview1↔preview2
  shim on top — either wasmos's own or wasi-adapter's.
- **A1b — wasmos-native WASI-via-HostCallbacks (correct).**
  Each `wasi:*` interface is a wasmcm-runtime `HostCallback`
  whose body dispatches to tokio-fs / hyper / std::env / etc.
  Shape-honest for preview2 (matches how the wasmtime adapter
  hosts WASI via `wasmtime-wasi`). More code but stays inside
  the wasmos-runtime-api trait discipline.

**Recommendation:** A1a as a proof-of-concept + short-term
unblocker (opens vtpm-wasm smoke immediately); A1b as the
production landing. Both under one arc named
`wasi-on-wamr-cm-arc.md`.

**Estimated size:** A1a ~1 week, A1b ~2-3 weeks. Total arc:
3-4 weeks if both.

**Prerequisites:** none — all upstream deps (wamrx, tokio) are
already in the workspace.

### A2. Wasmcm-runtime upstream `validate_ref_imports` fix

**Value:** removes wamr-cm's stub-HostCallback workaround
(landed 2026-09-26 in `14537f9e0`). Cleaner architecture.
Also benefits any FUTURE non-wasmtime adapter — the pattern
"instance-typed import with zero function exports is
architecturally equivalent to an ExternType::Type" applies
uniformly.

**Change:** `wasm-cm/crates/wasmcm-runtime/src/import_validation.rs:80`
already skips `ExternType::Type(_)`; extend the arm to also
skip `ExternType::Instance(idx)` where
`resolve_instance_type_methods(ir, idx)` returns empty. The
runtime_impl.rs:1411 `None => match imp.ty` block gets an
analogous new arm returning `ImportSource::Instance` (or a new
`ImportSource::TypeOnlyInstance` if the type-idx needs
tracking).

**Estimated size:** 1 slice (~small — hours). One code arm +
one arm + test.

**Prerequisites:** none.

**Cross-check:** after landing, delete wamr-cm's stub-synth
loop in `runtime/wamr-cm/src/sdk.rs::build_wasmcm_import_map`
+ the "route through with_imports when component has any
imports" branch in `Cmd::Instantiate`. Simpler code both
sides.

### A3. Consumer adapter-flag scaffolding rollout

**Value:** the vtpm-wasm feature pattern from `14537f9e0`
(`adapter-wasmtime-lts` / `adapter-wamr-cm` alongside
`wasmos-runtime-select`'s `default-features = false`) is
generic. Rolling it out to every wasmos-internal consumer that
went through the selector-migration arc means the moment A1
(WASI in wamr-cm) closes, every consumer's adapter swap is a
one-line Cargo feature toggle.

**Targets** (4 crates from the selector-migration arc's
migration list):
- `tpm-wasm/hwtpm-host`
- `pkcs11-wasm/pkcs11-bridge/harness`
- `pkcs11-wasm/pkcs11-gateway-adapter/harness`
- `wasm-cm/hosts/wasmos` (wasmcm-provider)

Per crate: add `[features]` block with `adapter-*` variants +
change the `wasmos-runtime-select` dep to `default-features =
false, features = ["sync-facade"]`. Same shape as vtpm-wasm's
`14537f9e0`.

**Estimated size:** 1 commit per crate (~small — hours total).

**Prerequisites:** none. Landings independent of A1 status —
the scaffolding is inert until an adapter is chosen.

**Side finding:** likely `pkcs11-gateway-adapter/harness` and
possibly `wasm-cm/hosts/wasmos` are already WASI-free — those
can smoke on wamr-cm NOW, before A1 lands. First candidate for
positive consumer-level cross-adapter falsification.

---

## Tier B — Path B execution

### B1. Path B Slice 3 infrastructure bringup

**Value:** first component-model call through a browser
runtime (spec-conformant `WebAssembly.instantiate`). The
strongest possible falsification of the abstraction — a
non-Rust-native, non-wasmtime, non-C-native engine satisfying
the same `wasmos-runtime-api::Runtime` trait.

**Two named blockers** (revised down from three after
retracting the phantom web-sys blocker — see `second-adapter-
path-b-arc.md` for the retraction note):

1. **`wasm-pack test` harness for the workspace.** Nearest
   precedent is `wasm-continuity-engine-browser` but it's
   host-rlib-only (no browser-execution surface). Adding
   `wasm-pack test --headless --chrome` (or `--firefox`) as a
   workspace-wide CI-integrated tool is its own small arc.
2. **`@tegmentum/wasmos-browser` npm/pnpm workspace
   cooperation.** wit-js-bindgen'd bindings live at
   `wit-js-bindgen/examples/wasmos-browser/` and are consumed
   by vela via `link:` protocol. The `runtime/browser` adapter
   needs the same access — either as a sibling pnpm workspace
   member or self-contained via a build script that materialises
   the JS glue.

**Retracted blocker (3):** an earlier draft named a `web-sys`
pin bump as a third blocker (allegedly needed for a
`FinalizationRegistry` binding used by recon Q4's JS-GC
resource-handle release path). Wrong crate:
`FinalizationRegistry` is a JS built-in exposed via
`js_sys::FinalizationRegistry`, not web-sys. Workspace
transitive js-sys pin (0.3.104+) already covers it.

**Estimated size:** 1-2 weeks for all three blockers + Slice 3
first roundtrip landing on top.

**Prerequisites:** none — independent of Tier A.

### B2. Path B Slices 4-6

**Slice 4 — differential extension.** Browser-hosted
differential test needs headless-browser CI (Playwright or
`wasm-bindgen-test --headless`). Once Slice 3 lands, this is
mostly infra plumbing.

**Slice 5 — selector integration.** ~1 hour. Add `browser`
feature to `wasmos-runtime-select`, extend the mutex
compile_error alternation (currently 3 adapters × 2-combos = 3
arms; grows to 4 adapters × 2-combos = 6 arms), add the
`SelectedRuntime` type alias.

**Slice 6 — cross-adapter smoke.** Needs a WASI-free consumer
so we can demonstrate the pattern. Same candidate list as A3's
WASI-free subset.

**Estimated size:** 2-3 weeks total, after B1 lands.

**Prerequisites:** B1 fully closed.

---

## Tier C — Adapter completeness (workload-triggered)

### C1. wamr-cm preemption + fuel + execution-deadline

**Current state:** `install_preemption_handler` /
`call_export_preemptible` / `with_fuel` / `with_deadline` all
return `CapabilityUnavailable` on wamr-cm.

**Value:** consumers needing cooperative preemption or
time-boxed execution can't use wamr-cm today. WAMR has its own
timeout mechanism (`wasm_runtime_set_max_thread_num` and
`wasm_runtime_terminate_call_wasm`) that's shape-different from
wasmtime's epoch — wiring it to wasmos-runtime-api's
`PreemptionHandler` shape is nontrivial.

**Estimated size:** medium (~1-2 weeks). Blocked on a specific
consumer asking; punt until then.

### C2. wamr-cm HostImports `consumer_state` thread

**Current state:** `HostCallCtxImpl::consumer_state()` returns
None for wamr-cm-dispatched host callbacks — Slice-4 wamr-cm
follow-on.

**Value:** consumers who bridge their own store data into
wasmos host callbacks (the `sync_bridge_resource` pattern from
wasmtime v48) can't do the same on wamr-cm.

**Blocker:** wasmcm-runtime's `HostCallbackDispatch` signature
doesn't carry a consumer-state slot. Upstream tweak needed
first (~small, own arc); then wamr-cm's dispatch closure can
route it through.

**Estimated size:** small — hours per side (wasmcm-runtime
upstream + wamr-cm side), if the upstream lands.

### C3. Cross-instance sync reentry in wamr-cm

**Current state:** wasmtime v48 has
`SyncCrossInstanceHandle`; wamr-cm's sync-facade doesn't
expose one.

**Value:** low — only workloads reaching for cross-instance
reentry through a sync consumer path need this. None known
today.

**Estimated size:** small — port `runtime/wasmtime/v48/src/
sync_runtime.rs`'s `SyncCrossInstanceHandle` shape onto
wamr-cm. Punt until a workload asks.

---

## Tier D — Verification / hygiene

### D1. ADR-0034 conformance-suite audit

**Value:** the capability-taxonomy convention landed in
ADR-0034; the conformance suite currently has ONE check
(`call_wasi_command_on_empty_guest_missing_import` — closed via
`1ac676714`) that accepts both `MissingImport` and
`CapabilityUnavailable`. Other checks may also legitimately
answer with either — audit + extend.

**Estimated size:** small — a grep-then-review sweep across
`runtime/conformance/src/checks/*.rs`. Half a day.

**Prerequisites:** none.

### D2. Non-wasmtime perf benchmarking

**Value:** the abstraction proves semantic parity but says
nothing about performance. Comparing wamr-cm vs wasmtime-lts
on real workloads would concretely surface interpreter-vs-JIT
costs. Feeds consumer-adapter-choice guidance ("use
wamr-cm-on-x when...").

**Estimated size:** own arc, own bench framework — could reuse
`runtime/perf/` shape.

**Prerequisites:** at least one non-trivial WASI-free consumer
running through wamr-cm (probably needs A1 or a specific
WASI-free workload).

---

## Dependency graph + recommended sequencing

```text
     A2 (upstream fix)  ─── opportunistic (unblocks nothing critical
                            but simplifies wamr-cm)

     A3 (adapter flags) ─── independent; do in parallel

     A1a (WAMR WASI-preview1)
        └── unblocks: A1b, D2, most real consumer smokes
            └── A1b (native WASI-preview2)

     B1 (Slice 3 infra) ─── independent of A tier
        └── B2 (Slices 4-6)

     C1/C2/C3           ─── workload-triggered; punt until asked

     D1                 ─── independent post-hoc hygiene
     D2                 ─── waits on A1a for real workloads
```

**Recommended immediate next arcs (this month):**

1. **A1a** — highest single-item leverage. Opens the vtpm-wasm
   smoke gate + all preview1-friendly consumers.
2. **A2 + A3** — small parallel cleanups. A2 upstream tidies
   the wamr-cm workaround; A3 rolls out feature-flag
   scaffolding across the 4 remaining migrated crates so
   consumers can swap adapters instantly once A1a lands.
3. **D1** — half-day sweep; keeps the ADR-0034 convention
   coherent across the conformance suite before drift accretes.

**Explicit deferrals:**

- **B1/B2 (Path B execution)** — valuable but independent of
  the A tier. Open when browser-facing consumers surface.
- **C1/C2/C3** — genuinely workload-triggered; don't
  speculatively land.
- **D2 (perf)** — waits on A1 for meaningful workloads.
- **tvm-wasm selector migration** — external, waits on
  a wasmos release cut. Unchanged from selector-migration arc's
  original deferral.

## Cross-references

- Second-adapter arc Path A: `second-adapter-arc.md`
- Second-adapter arc Path B: `second-adapter-path-b-arc.md`
- Engine-independence arc: `engine-independence-arc.md`
- Selector-migration arc: `selector-migration-arc.md`
- ADR-0029: `docs/adr/ADR-0029-runtime-abstraction-wasmtime-versioning.md`
- ADR-0034: `docs/adr/ADR-0034-adapter-capability-taxonomy.md`
- state-of-the-abstraction: `state-of-the-abstraction.md`
- friction ledger: `docs/design/database-api/friction-ledger.md`

## Ledger of arcs opened + closed (2026-09-26 session)

| Arc | Status | Closing commit range |
|---|---|---|
| Selector migration | COMPLETE | `89a274e4d..1f722f7be` |
| Engine-independence | COMPLETE | `e2a4e121d..505c5c1df` |
| Second-adapter Path A | COMPLETE | `866fac4d5..fc27707a8` |
| Second-adapter Path B | Slice 0/1/2 landed | `1c4c62ed3`, `5c69b20f6`, `fc27707a8` |
| WASI in wamr-cm (A1a) | OPEN — Slices 0/1/2 landed + Slice 3 auto-injection + version-agnostic dispatch + trap-stubs | See `wasi-on-wamr-cm-arc.md`; MissingImport wall closed for vtpm-wasm; end-to-end blocked on the wamr-cm-host cross-module `CoreFunc/Sdk` gap (new friction-ledger entry) which is orthogonal to WASI |
| WASI in wamr-cm (A1b) | **COMPLETE 2026-09-26** — Slices 1-7 all landed | Resource-plumbing sub-arc closed (`HostResourceMinter` + name→TypeIdx resolver + ctx trait wiring); 18 preview2 interfaces natively handled; real stdio inheritance from `WasiEnvironment`; **vtpm-wasm E2E smoke green** on wamr-cm (§25 Test E demonstrated for a real cargo-component workload). See `wamr-cm-resource-plumbing-arc.md`. |
| Wasmcm-runtime import fix (A2) | COMPLETE | See `wasmcm-runtime-import-fix-arc.md` |
| Consumer adapter flags (A3) | COMPLETE | See `adapter-flag-rollout-arc.md` |
| ADR-0034 conformance audit (D1) | COMPLETE | See `adr-0034-conformance-audit-arc.md` |
| Path B browser adapter (B1/B2) | **B2 Slices 4a/5/6 CLOSED 2026-09-28** (`d82fc6f19`, `01795503d`); Slice 4b browser-side consumption follow-on tracked as workload-triggered | Slice 0/1/2 landed pre-roadmap; Slice 3 usable state landed 2026-09-27; Slice 4a snapshot parse/diff pipeline `d82fc6f19`; Slice 5 (browser variant in SelectedRuntime) verified landed via earlier commit; Slice 6 native-side v48 snapshot self-diff `01795503d` (proves pipeline end-to-end + acts as format canary) |
| Preemption / fuel / deadline (C1) | DEFERRED — workload-triggered | Per roadmap §Tier C explicit deferral |
| consumer_state HostImports (C2) | DEFERRED — workload-triggered | Per roadmap §Tier C explicit deferral |
| Cross-instance sync reentry (C3) | DEFERRED — workload-triggered | Per roadmap §Tier C explicit deferral |
| Perf bench (D2) | COMPLETE 2026-09-26 (Slices 0/1/2/2b/3) | See `non-wasmtime-perf-bench-arc.md`. Slice 2b CM-shaped mirror landed same-day; wamr-cm now reports real numbers on the `-cm` workload variants and WINS on `startup-cm` vs wasmtime. |
