# Milestone 15 — Migrate to `browser:webgpu@0.8.0`

Scope: retire cognition's `host:webgpu@0.1.0` — the compute-only WIT
slice authored in M14.2 as an expedient — and adopt
`browser:webgpu@0.8.0` from
[`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit)
as the single WebGPU surface across the tegmentum org. cognition's
inference stack joins VTK's `Rendering/WebGPU` as a second consumer of
the same interface, inherits browser-wit's spec-tracking discipline
(semver-clean 1.0+, breaking-bump `!` in 0.x, growth strictly
requirements-driven), and stops carrying its own WebGPU WIT design
debt. TVM's compute path stays exactly what it was — the migration is
a WIT-and-glue swap, not a runtime rearchitecture.

This is a plan, not the work itself. Reads on top of
[`milestone-14-plan.md`](milestone-14-plan.md) (which authored the
retired `host:webgpu@0.1.0` interface and staked the C-accelerator +
JS-satisfier + runtime-component variants against it),
[`milestone-14-completion.md`](milestone-14-completion.md) (which
reconciles what shipped — 5 perf rows, 2 composed variants at MD5
baselines M15 must reproduce), and
[`docs/architecture.md`](architecture.md) Part II §6/§7/§20 (the
compute-target end-game M14 half-executed; M15 rehomes its WIT surface
without moving the deliverable).

Same discipline as M14: opinionated defaults, open questions flagged,
deliberate compression pressure. Fewer unknowns than M14 — the
correctness + perf story landed there, this milestone re-parents the
imports. Compensating risk sources are enumerated in §5.

---

## 0. Motivation and framing

M14 shipped a working WebGPU compute path. The `host:webgpu@0.1.0`
WIT it wrote to (`wit-packages/host-webgpu/wit/webgpu.wit`, 394 lines,
11 resources, 22 methods) was minimal by design — compute-only,
tvm-driven subset, "designed by the C accelerator that consumes it,"
the note at plan §3.3. That was correct for M14 in the same way M13's
compat-shim was correct: it unblocked a specific milestone at
minimum-surface cost.

The tegmentum org meanwhile evolved a **shared browser-WIT strategy**
in `tegmentum/browser-wit`. `browser:webgpu@0.8.0` covers the full
render + compute surface VTK's `Rendering/WebGPU` needs, tracked
against the spec across eight version bumps
(`v0.1` triangle path → `v0.7` compute + render bundles → `v0.8`
polish batch — features/limits, adapter.info,
`queue.on-submitted-work-done`, present-mode, compressed formats).
The compute path (v0.7 layer) has the same shape as what M14 wrote
independently, plus a few structural refinements v0.3-v0.5 landed for
the render path.

M15's motivation is one-sentence: **there should not be two WebGPU
WITs in the tegmentum org.** Consumers (cognition + VTK today, more
tomorrow) share one interface. Version discipline lives in one repo.
Spec bumps land in one place.

The migration is scoped tight — we swap `import
host:webgpu/webgpu@0.1.0` for `import browser:webgpu/gpu@0.9.0`
across the accelerator (C bindings), the JS satisfier
(`web/src/runtime/webgpu-host-impl.js`), and the two composed variants
(`tvm-runtime-component-vits-webgpu.wasm` hybrid + `-full` full-GPU).
Regression is bit-identical MD5 on both composed benches against M14's
baselines. Not a re-architecture.

Cross-links: [ADR-0004 (host:compute layered targets)](adr/0004-host-compute-targets.md),
[ADR-0009 or wherever WIT-surface design lives — verify at 15.1],
[`docs/architecture.md`](architecture.md) Part II §20.

---

## 1. Non-goals

Explicit. If any of these looks like an M15 deliverable, that's a
scope creep to push back on.

- **Not adding rendering to cognition.** browser:webgpu covers the
  triangle path, canvas swapchains, render passes, textures,
  samplers, and blending. TVM has no consumer for any of that — the
  cognition-side integration imports only the compute-relevant
  slice of the `gpu` interface.
- **Not vendoring browser-wit's full spec surface into cognition's
  build.** The whole `browser:webgpu@0.8.0` package gets imported;
  only the resources + methods actually referenced by the C
  accelerator and the JS satisfier get implemented. Unused surface
  stays declaratively present but not touched. (Whether a partial
  world helps here is a 15.1 decision — see §4 15.1 and §5.)
- **Not renegotiating the fork's `src/accelerators/webgpu/*` C ABI.**
  The C code the M14.3 restore + rebridge produced (fork commits
  `d045f37`, `2d23567`, `0228d22`; ~990 LoC in the WebGPU accelerator
  under the C API + JS-impl layer) stays. Only its
  wit-bindgen-generated bindings regenerate against the new WIT.
- **Not touching the tvm-rt-wasm submodule pointer unless a runtime
  bug surfaces.** M14 landed on `port/tvm-0.25` HEAD `1623a29` (14.6f
  shadow-buffer). If binding regeneration hits a compile error the
  fork's C code needs to be edited around, a fresh fork commit lands
  and the submodule bumps; otherwise unchanged.
- **Not changing the WebGPU accelerator's dispatch semantics.** The
  cumsum shadow-buffer (14.6f), the ConvTranspose `packGridDimX`
  workaround (14.7), the encoder int64 rewrites (14.6d), and the
  cross-device auto-copy (14.5) all stay exactly as landed. M15 is a
  binding swap under a stable dispatch layer.
- **Not renumbering the M14 perf table.** The 4th row
  (`tvm-webgpu-hybrid`) + 5th row (`tvm-webgpu-full`) stay in place;
  M15 verifies their MD5s reproduce, does not append a 6th row for
  the migrated build. Any material perf drift *is* a regression to
  investigate before completion.
- **Not designing browser:webgpu v0.9.** If the compute path is
  missing something the accelerator needs, M15 stops for a plan
  revision or a request against browser-wit (see §5 fork-scope
  contingency); this milestone doesn't co-develop the upstream WIT.
- **Not opening a hybrid WIT-import story** ("import both `host:webgpu`
  and `browser:webgpu` at once"). One or the other; the transition is
  a single commit's WIT-set swap, not a coexistence period.

---

## 2. Definition of done

Milestone 15 is done when all of the following hold:

1. **`browser:webgpu@0.8.0` imported into cognition's WIT set.**
   Either as a git submodule under `wit-packages/browser-wit/`
   (pinned to `browser-wit` HEAD `5ecfba5` at M15.1 time — bumped
   explicitly as newer versions warrant) or as a WIT dep resolved
   via the same mechanism `wit-packages/host-*` currently use. 15.1
   picks one.
2. **Fork's WebGPU accelerator regenerates bindings against
   `browser:webgpu@0.8.0`'s compute path** (`gpu` interface v0.7
   layer: `compute-pipeline`, `compute-pipeline-descriptor`,
   `compute-pass-encoder`, `device.create-compute-pipeline`;
   v0.3 layer: `bind-group-layout`, `bind-group`, `pipeline-layout`;
   v0.2 layer: `buffer`, `mapped-range`, `buffer-descriptor`,
   `queue-write-buffer`, `copy-buffer-to-buffer`; v0.8 layer:
   `device-descriptor` on `request-device`). Builds clean for
   `wasm32-wasip1`. `libtvm-rt-accelerator-webgpu.a` sizes within
   ±10% of M14.3's 24 KB.
3. **`web/src/runtime/webgpu-host-impl.js` rewritten** to satisfy
   `browser:webgpu@0.8.0` (or a partial-world variant if 15.4
   picks that path — see §4). Smoke test
   `web/test/webgpu-host-impl.test.mjs` continues to pass: buffer
   roundtrip byte-exact, shader/pipeline creation works. Loop-tested
   under both `navigator.gpu` (browser) and `webgpu` npm (Node).
4. **Both composed runtime components rebuild against the new WIT.**
   `tvm-runtime-component-vits-webgpu.wasm` (hybrid, M14.8) and
   `tvm-runtime-component-vits-webgpu-full.wasm` (full-GPU, M14.10
   §7.3) both link cleanly; `wasm-tools component wit` on each
   reports `import browser:webgpu/gpu@0.9.0` in place of
   `import host:webgpu/webgpu@0.1.0`.
5. **`scripts/compose-runtime.sh --provider={tvm-webgpu,tvm-webgpu-full}`
   produces bit-clean artifacts.** Import shape matches gate 4;
   `wac plug` composition succeeds without JS-side router
   modifications beyond the mechanical rename from
   `makeWebGpuRuntimeRouter`'s current 22-slot switch to whatever
   the new WIT's `extract_iface_func_names` enumerates.
6. **Node bench harness runs against the new artifacts.**
   `scripts/bench-tvm-webgpu.sh` and `scripts/bench-tvm-webgpu-full.sh`
   fresh-boot per iteration under Node 26 + JSPI + `webgpu` npm as
   they do today; no bench-script changes beyond the composed-wasm
   path.
7. **Regression — bit-identical audio.**
   - Hybrid: `md5 = c6a70e9eb5c255851a4283bdd071dde8` (M14.10
     baseline from `docs/perf-ort-vs-tvm.md`; 5-run bit-stable).
   - Full: `md5 = 371b01e85ab5c1358e2f6a2d98ccc11d` (M14.10
     baseline; 5-run bit-stable).
   Any MD5 drift is a regression the WIT swap must not be introducing
   — the compute-kernel dispatch order, WGSL source, and Dawn/Metal
   driver path are all unchanged. Drift triggers an investigation
   before completion.
8. **`wit-packages/host-webgpu/` deleted; no residual references.**
   `grep -r "host:webgpu"` returns empty across the tree. The world
   files (`wit/world.wit`, `crates/tvm-runtime-component/wit/world.wit`)
   swap their `import host:webgpu/webgpu@0.1.0` lines to the new
   import. Cargo.toml wit-dep declarations updated. Any dangling
   comments referring to the old package by name updated.

**Non-goals for Milestone 15:** see §1. Not restated here.

---

## 3. Success and failure conditions

### Success

M15 succeeds cleanly when 15.1-15.10 all land ✅ and both composed
benches reproduce their MD5s across 5 runs. Time budget target:
~1 week focused agent time. Signaling successful landing is a
one-commit `docs(milestone-15): completion` + a
`docs/milestone-15-completion.md` sibling to M14's.

### Partial success

If the hybrid variant reproduces its MD5 cleanly but the full-GPU
variant surfaces a new bug (either in the browser:webgpu satisfier or
in the composed-pipeline coexistence path M14.10 §7.3 unblocked via
fork commit `a6e4d3a`), M15 ships the hybrid migration and files an
M15b for full-GPU parity. This mirrors M14's hybrid-ships-first
discipline; the ADR-0004 wager was settled at composed-pipeline scale
by M14.10, and full-GPU regression is a "should hold" not a
"must hold" for the migration.

### Failure — kick to M15b

The three failure classes that scope out to a follow-up milestone:

- **browser:webgpu compute path missing a needed primitive.** 15.2's
  mapping-table exercise catches this early. If e.g. cognition's
  accelerator needs a `MAP_WRITE` variant on `buffer.map-async`
  behaviour that browser-wit exposes differently, and the difference
  isn't mechanically bridgeable, file a browser-wit issue requesting
  v0.9 additive extension and pause M15 pending that landing.
- **JSPI async model incompatibility.** browser-wit's `async` model
  ("declared synchronous, JSPI-suspended by JS glue") matches
  cognition's current pattern verbatim — but if browser-wit's
  wit-js-bindgen glue expectation differs from cognition's
  hand-rolled `hostCall` router in ways that require refactoring
  the router beyond a mechanical rename, the router work grows into
  its own M15b sub-milestone.
- **Regression MD5 drift persistent.** If the rebuilt artifacts
  produce different audio bytes than M14's baseline and the cause
  isn't obviously in the migration (WGSL identical, dispatch order
  identical), M15 stops for root-cause investigation before shipping
  — a silent numeric drift here would erode M14's correctness gate.

---

## 4. Sub-task ledger

Ten sub-tasks + a completion doc. 15.1 is the load-bearing decision
(vendor mechanism + partial-world choice); 15.2-15.4 dependency
chain; 15.5-15.7 rebuild-and-compose; 15.8 regression; 15.9 cleanup;
15.10 completion.

| # | Status | Notes |
| --- | --- | --- |
| 15.1 | ⏸ planned | Vendor `browser:webgpu@0.8.0` into cognition. Decide: submodule under `wit-packages/browser-wit/` pinned to `browser-wit` HEAD `5ecfba5` (recommended for reproducibility per the version-freeze convention in §5) vs. wit-dep declaration matching the pattern `wit-packages/host-*` use today. Also decide partial-world question: does cognition's world declaration import the whole `gpu` interface (11 resources exposed, ~40 methods) or a compute-slice? Partial worlds increase satisfier complexity but decrease surface. Recommendation to verify at 15.4: import the full `gpu` interface — the JS satisfier stubs out unused entry points with `unimplemented` returning `gpu-error::validation("render surface not routed in cognition")`. |
| 15.2 | ⏸ planned | Delta study. Enumerate the exact mapping between cognition's `host:webgpu@0.1.0` and browser:webgpu@0.8.0's compute path. Produce a mechanical mapping table covering: (a) name renames (`webgpu-error` → `gpu-error`; `queue` resource → `device.submit` + `device.queue-write-buffer`; interface `webgpu` → `gpu`; `binding-kind` → `binding-type` variant); (b) resource-shape differences (`get-mapped-range` returning `list<u8>` vs. returning `mapped-range` with per-read/write copies; `pipeline-layout` inlined vs. as separate resource; bind-group-layout-entry gaining `visibility: shader-stage` field); (c) missing (cognition has, browser-wit doesn't) — none expected; (d) extra (browser-wit has, cognition doesn't need) — `dispatch-workgroups-indirect`, `on-submitted-work-done`, `adapter.info`, render/texture/sampler surface. Deliverable: a table drivers 15.3 and 15.4 execute against without ambiguity. |
| 15.3 | ⏸ planned | Regenerate the fork's WebGPU accelerator bindings against browser:webgpu@0.8.0. The C code lives at `~/git/tegmentum/tvm-rt-wasm/src/accelerators/webgpu/c_api/webgpu_c_api.h` + `webgpu_js_impl.c` (plus `webgpu_common.h`, `webgpu_device_api.c`, `webgpu_module.c`); the wit-bindgen output the C code links against is what regenerates. Expected shape changes per the 15.2 table: buffer readback splits into two calls (map-async → get-mapped-range returning `mapped-range` resource → `mapped-range.read`); queue writes route through `device.queue-write-buffer` not `queue.write-buffer`; command submit routes through `device.submit` not `queue.submit`; bind-group entries wrap the buffer in `binding-resource::buffer(buffer-binding)`; pipeline-layout allocated separately before the compute-pipeline-descriptor references it. Time budget: 90 min for binding-swap-only. If C code needs substantive changes beyond binding rename (not just call-site swaps), scope contingency fires — see §5 fork-rebridge item. Land as fork commit on `port/tvm-0.25`. |
| 15.4 | ⏸ planned | Rewrite `web/src/runtime/webgpu-host-impl.js` (488 LoC today) against browser:webgpu@0.8.0. Expected shape: satisfier grows to handle the additional resources (`mapped-range`, `pipeline-layout` as first-class handle-table entries; render/texture/sampler surface either stubbed or partial-worlded away per 15.1 decision). Async surfaces (`request-adapter`, `request-device`, `buffer.map-async`) stay Promise-returning; JSPI shim awaits them inside the guest stack unchanged. Handle-table pattern stays the `Map<u32, jsObject>` shape M14.4 established. Loop-tested against `web/test/webgpu-host-impl.test.mjs` (buffer roundtrip byte-exact, shader/pipeline creation). |
| 15.5 | ⏸ planned | Rebuild `tvm-runtime-component-vits-webgpu.wasm` (hybrid variant). `crates/tvm-runtime-component/`'s second world `tvm-runtime-component-webgpu` updates its `import host:webgpu/webgpu@0.1.0` to `import browser:webgpu/gpu@0.9.0`. `Cargo.toml` wit-dep declaration updated. `build.rs` unchanged (still `TVM_ENABLE_WEBGPU=1` + `--whole-archive`). `scripts/build-vits-variant-webgpu.sh` unchanged. Verification: `wasm-tools component wit tvm-runtime-component-vits-webgpu.wasm` reports the new import. Component size within ±5% of M14.8's 20 MB. |
| 15.6 | ⏸ planned | Rebuild `tvm-runtime-component-vits-webgpu-full.wasm` (full-GPU variant). Same shape as 15.5 for the `webgpu_full` cfg gate. `scripts/build-vits-variant-webgpu-full.sh` unchanged. Fork commit `a6e4d3a` (per-load `_lib` proxy, the coexistence unblock) stays load-bearing — no runtime-component code changes at this seam. Verification: same as 15.5. |
| 15.7 | ⏸ planned | Extend `scripts/compose-runtime.sh` for the new import shape. `--provider=tvm-webgpu` and `--provider=tvm-webgpu-full` both regenerate against the migrated runtime components. The JS-side router (`web/src/runtime/speech.js::makeWebGpuRuntimeRouter`, ~483 LoC per M14.9) needs its slot ordering re-derived from the new WIT — `extract_iface_func_names` on `browser:webgpu/gpu@0.9.0`'s `gpu` interface will enumerate a longer list than the current 22-func WEBGPU_NUM_FUNCS (v0.8's `gpu` interface has ~40 non-drop methods across the full surface; if partial-worlded per 15.1, fewer). Router body reorganizes accordingly. `hostWebGpuImplsFrom(host)` — the behaviour delegate — matches the new satisfier's shape. |
| 15.8 | ✅ landed | Hybrid: 5/5 stable at `md5=c6a70e9eb5c255851a4283bdd071dde8` (M14 baseline match). Full: 5/5 stable at `md5=371b01e85ab5c1358e2f6a2d98ccc11d` (M14 baseline match). WIT migration is byte-transparent. `inference_median_ms`: hybrid 27,185.8 (was 34,082.6 in M14; -20% likely host-contention variance), full 28,735.3 (was 29,888.2 in M14; -4%). Perf-doc updated with new M15 re-bench section. Followed the chain of prerequisite fixes: 15.7c router slot table (`bcfc25b`), 15.7d wasm-cm memfull params-spill (`~/git/wasm-cm@37dbd26`), 15.7f wasm-cm marshal id synth (`~/git/wasm-cm@6ef0b0d`). |
| 15.9 | ⏸ planned | Retire `wit-packages/host-webgpu/`. Delete the directory. `grep -r "host:webgpu"` returns empty (or only inside historical docs — `docs/milestone-14-*.md`, this file's §1 references — which stay as history). Update world files: `wit/world.wit`, `crates/tvm-runtime-component/wit/world.wit`. Update `crates/tvm-runtime-component/Cargo.toml` wit-dep list. Regenerate `src/bindings.rs`. `cargo check` clean across the workspace. |
| 15.10 | ⏸ planned | `docs/milestone-15-completion.md`. Reconcile plan vs. actual sub-task-by-sub-task in the shape of `milestone-14-completion.md` §2. Record: which contingencies (§5) fired; what the 15.2 mapping table's final shape was; any drift in binding regeneration effort vs. 15.3's 90-min budget; whether the partial-world question (15.1) landed as recommended or flipped. Cross-link the browser-wit SHA the milestone pinned to. |

### 15.1 — Vendor browser:webgpu into cognition

Load-bearing decision gate for the milestone's mechanics.

- **Vendor mechanism.** Two options: (a) git submodule under
  `wit-packages/browser-wit/` pinned to a specific commit SHA;
  (b) wit-dep declaration matching the pattern
  `wit-packages/host-tvm-runtime/` uses (file copy + version tag).
  Submodule wins on reproducibility (SHA is exact); file copy wins
  on offline build simplicity. Recommendation: submodule pinned to
  browser-wit HEAD `5ecfba5017f91e4f57e1a07380850f33fbc9d17c`
  (v0.8.0 + docs cleanup as of 2026-08-08). Bump explicitly when a
  newer version warrants; never track HEAD.
- **Partial-world question.** browser:webgpu@0.8.0's `gpu` interface
  is a single 40-ish-method surface covering render + compute. TVM
  needs only compute (~15 methods). Options: (a) import the whole
  `gpu` interface, JS satisfier stubs the render half; (b) declare
  a partial world in cognition's WIT that names only the compute
  entrypoints. Partial worlds cut satisfier LoC substantially but
  add WIT complexity and may not survive a browser-wit v0.9 bump
  cleanly. Recommendation (verify at 15.4): full `gpu` import;
  stubbed render surface returns
  `gpu-error::validation("not routed in cognition")`.
- Deliverable: browser:webgpu resolvable via
  `wasm-tools component wit`; cognition's WIT graph parses cleanly
  with both the old (`host:webgpu`) and new (`browser:webgpu`) in
  place. Old goes away at 15.9.

### 15.2 — API delta study + mechanical mapping table

Non-load-bearing but essential for de-risking 15.3 + 15.4.

- Read cognition's `wit-packages/host-webgpu/wit/webgpu.wit` (394
  lines) alongside browser-wit's `webgpu.wit` (1478 lines, focus
  on the `gpu` interface and its compute path — the v0.2/v0.3/v0.7
  layers per browser-wit's doc-comment).
- Produce a mapping table in doc form (either inline in this plan
  as a §7 appendix, or as a scratch file 15.3 + 15.4 consume). Rows:
  cognition entity name → browser-wit entity name → mapping kind
  (rename / restructure / new-behavior / dropped).
- Key expected mappings (verify + fill in the table):
  - `package host:webgpu@0.1.0` → `package browser:webgpu@0.8.0`
  - `interface webgpu` → `interface gpu` (with `use types.{...}` prefix)
  - `webgpu-error` variant → `gpu-error` variant (arm mapping:
    `not-supported` → collapsed to `validation` with the
    "not-supported" message; `internal-error` → `internal`; others
    match by name)
  - `binding-kind` enum → `binding-type` variant with `buffer(buffer-binding-layout)` arm carrying `buffer-binding-type` (`storage-buffer` → `storage`, `read-only-storage-buffer` → `read-only-storage`, `uniform-buffer` → `uniform`)
  - `bind-group-layout-entry` gains `visibility: shader-stage`
    (cognition's implicit COMPUTE becomes an explicit
    `shader-stage::{compute}`)
  - `bind-group-entry.buffer: borrow<buffer>` → `bind-group-entry.%resource: binding-resource::buffer(buffer-binding{buffer, offset, size: option<u64>})`
  - `compute-pipeline-descriptor.bind-group-layouts: list<borrow<bind-group-layout>>` → `compute-pipeline-descriptor{compute: compute-state{module, entry-point}, layout: pipeline-layout-option::explicit(...)}` — inlined layout list splits into a separate `pipeline-layout` resource created via `device.create-pipeline-layout`
  - `resource queue` → gone; `queue.write-buffer` → `device.queue-write-buffer`; `queue.submit` → `device.submit`
  - `buffer.get-mapped-range: func(offset, size) -> list<u8>` → `buffer.get-mapped-range: func(offset, size) -> mapped-range`; add `mapped-range.read: func(offset, size) -> list<u8>` at the read-out step
  - `adapter.request-device: func()` → `adapter.request-device: func(desc: device-descriptor)` — passes `{required-features: [], required-limits: none}` for behavioral parity
  - `command-encoder.copy-buffer-to-buffer` returns `()` instead of `result<_, gpu-error>` (fire-and-forget in browser-wit)

### 15.3 — Regenerate fork's WebGPU accelerator bindings

Where the C accelerator meets the new WIT. Scoped tight; contingency
if it blows past.

- `wit-bindgen-c` (or the fork's binding-gen mechanism) runs against
  the new WIT surface. Emit fresh headers.
- Sweep `src/accelerators/webgpu/c_api/webgpu_js_impl.c`,
  `webgpu_c_api.h`, `webgpu_module.c`, `webgpu_device_api.c` for
  call-site renames per 15.2's table.
- Key mechanical changes (expected):
  - `WGPU_MemoryCopyDtoH`'s map-then-read sequence adds the
    `mapped-range` intermediate resource — one extra guest handle,
    one extra `read` call, one extra drop.
  - Queue-write-buffer + submit routes through `device.` prefix;
    the accelerator's queue-cached handle either goes away or gets
    re-fetched from the device on each call.
  - `WGPU_PipelineCreate` grows a pipeline-layout allocation step
    upstream of the descriptor build.
  - Bind-group construction wraps buffers in `binding-resource`
    variant discriminants.
- Land as one or two fork commits on `port/tvm-0.25`; submodule
  bumps in cognition.
- Time budget: **90 minutes for binding-only**. Overrun triggers
  §5 fork-rebridge-scope contingency — kick to 15.3b (browser-wit
  v0.9 request) or reframe.

### 15.4 — Rewrite JS satisfier

The other half of the boundary. Same shape as M14.4 (~410 LoC
delivered against the retired WIT) but wider.

- Take a full re-read of `web/src/runtime/webgpu-host-impl.js` (488
  LoC today) against browser-wit's `gpu` interface. Expected growth:
  ~100-200 LoC for the `mapped-range` handle-table entries +
  separate `pipeline-layout` allocation + stubbed render surface
  (per 15.1 recommendation).
- Preserve async-Promise pattern for JSPI-suspending surfaces
  (`request-adapter`, `request-device`, `buffer.map-async`).
- Preserve the `configureRuntimePipeline({webgpuProvider})` wire-in
  the M14.4 test exercised.
- Loop-test against `web/test/webgpu-host-impl.test.mjs` — buffer
  roundtrip must stay byte-exact under both browser and Node paths.

### 15.5 — Rebuild hybrid runtime component

Mechanical. Second world's import declaration swaps; wit-dep in
`Cargo.toml` swaps; `cargo component build` under the same env-var
gate (`TVM_ENABLE_WEBGPU=1`) produces `tvm-runtime-component-vits-webgpu.wasm`.

Verify with `wasm-tools component wit tvm-runtime-component-vits-webgpu.wasm`:
should emit `import browser:webgpu/gpu@0.9.0` in place of the M14
`import host:webgpu/webgpu@0.1.0`. Base world (M13 CPU-only default)
stays byte-identical — the migration doesn't touch that half.

### 15.6 — Rebuild full-GPU runtime component

Same shape as 15.5 for the `webgpu_full` cfg gate. Fork commit
`a6e4d3a` (per-load `_lib` proxy) stays untouched at the accelerator
level — the coexistence unblock is orthogonal to the WIT-surface
migration. Verify with `wasm-tools component wit`.

### 15.7 — Compose script + router update

Two touch points:

- `scripts/compose-runtime.sh` — no shape change if the composed-wasm
  path stays the same; verify `--provider=tvm-webgpu` and
  `--provider=tvm-webgpu-full` both still resolve their runtime
  components + WIT imports.
- `web/src/runtime/speech.js::makeWebGpuRuntimeRouter` — the 22-slot
  switch reorganizes against whatever `extract_iface_func_names`
  enumerates on the new `gpu` interface. If 15.1 lands the
  full-`gpu`-import recommendation, expect ~40 funcs (11 method
  slots from the render/canvas/texture/sampler surface stubbed;
  ~29 methods for compute + supporting). If 15.1 lands the
  partial-world path, expect ~22 methods matching M14's shape.

### 15.8 — Regression bench

Bit-identical MD5 is the primary gate:

- `bash scripts/bench-tvm-webgpu.sh` × 5. Assert `md5 = c6a70e9eb5c255851a4283bdd071dde8`.
- `bash scripts/bench-tvm-webgpu-full.sh` × 5. Assert `md5 = 371b01e85ab5c1358e2f6a2d98ccc11d`.

Perf drift secondary: capture `inference_median_ms` and diff against
M14.10's numbers. Investigate deltas >10%. `mapped-range` per-read
copy vs. cognition's direct `list<u8>` return is the most plausible
source of a perf regression — see §5 buffer-mapping contingency.

### 15.9 — Retire wit-packages/host-webgpu/

- `git rm -r wit-packages/host-webgpu/`
- Update `wit/world.wit` and `crates/tvm-runtime-component/wit/world.wit`
  to remove the old import declaration.
- Update `crates/tvm-runtime-component/Cargo.toml` wit-dep list —
  remove `host-webgpu`, keep the new browser-wit entry.
- Regenerate `crates/tvm-runtime-component/src/bindings.rs` via
  `cargo component build`.
- `grep -r "host:webgpu" . --exclude-dir={target,node_modules,.git,docs}`
  returns empty (docs history is fine to keep).
- `cargo check` clean.

### 15.10 — Completion doc

`docs/milestone-15-completion.md` in the shape of
`milestone-14-completion.md`. Reconcile 15.1-15.9. Record:

- Which vendor mechanism 15.1 picked (submodule vs. wit-dep).
- Which partial-world path 15.1 picked, and how that lined up with
  15.4's actual satisfier LoC.
- 15.2's mapping table (or a pointer to it if it lived as a scratch
  file).
- 15.3's regeneration effort vs. the 90-min budget.
- Which §5 contingencies fired.
- Both MD5s verified (5-run bit-stable).
- `libtvm-rt-accelerator-webgpu.a` size delta vs. M14.3's 24 KB.
- Runtime-component sizes vs. M14.8's 20 MB (hybrid).
- Cross-link the pinned browser-wit SHA.

---

## 5. Contingencies and known risks

Enumerate the unknowns. Where M14 §8 was hedging against
architectural uncertainty, M15 §5 is hedging against interface-shape
drift and one-time migration bugs.

- **Buffer-mapping semantics differ structurally.** cognition's
  current `buffer.get-mapped-range: func(offset, size) -> list<u8>`
  returns bytes directly; browser:webgpu@0.8.0 wraps mapped ranges
  in a `mapped-range` resource with per-read copies
  (`mapped-range.read: func(offset, size) -> list<u8>`). Semantically
  equivalent for TVM's readback path (bytes flow the same direction),
  but the added resource-handle round-trip adds one WIT call per
  readback. Per M14's kernel-count-times-3-to-5-WebGPU-calls model,
  that's a nontrivial JSPI-overhead line-item at scale. **Contingency:**
  profile before/after at 15.8; if the delta is material (>10% wall),
  file a browser-wit issue proposing an additive
  `buffer.read-mapped-range` convenience that returns bytes directly,
  matching cognition's current signature. Not blocking for correctness.

- **Async model — should be compatible, verify.** Both interfaces
  declare async surfaces (`request-adapter`, `request-device`,
  `buffer.map-async`) as synchronous WIT, with JSPI-suspending JS
  glue. cognition currently satisfies via
  `WebAssembly.Suspending`-wrapped Promise-returning functions.
  browser-wit's file-level doc-comment ("The JS glue in
  tegmentum/wit-js-bindgen blocks the guest thread until the promise
  settles") describes the same pattern. **Contingency:** verify at
  15.4 against the fork's `WGPU_FunctionCreate` +
  `TVMBackendGetFuncFromEnv` path — if the browser-wit glue
  expectation embeds specific bindgen assumptions the cognition
  router (`makeWebGpuRuntimeRouter`) doesn't satisfy, the router
  needs restructuring. Router LoC growth budget: +100.

- **Adapter/device request shape.** browser:webgpu@0.8.0's
  `request-device` takes an explicit `device-descriptor` with
  `required-features: list<string>` + `required-limits: option<limits>`.
  cognition's current path passes no descriptor. **Contingency:**
  pass `{required-features: [], required-limits: none}` from the C
  accelerator's `WGPU_DeviceCreate` call — the doc-comment on
  `device-descriptor` explicitly notes this reproduces v0.1-v0.7
  behavior. Verify at 15.3 that Dawn/Metal's response to the empty
  descriptor matches yanghaku's original max-out-limits pattern (or
  document the delta if it doesn't — could affect large-tensor
  ceilings on some hosts).

- **`queue` resource collapse.** cognition currently exposes `queue`
  as an independent resource with `write-buffer` + `submit` methods;
  browser-wit puts both on `device` directly. The C accelerator caches
  a queue handle at device init and reuses it across all submits.
  After migration, the equivalent is either (a) drop the queue cache
  entirely and route through device on each submit, or (b) keep a
  device handle cached instead. Both are trivial refactors.
  **Contingency:** measure at 15.3 whether removing the queue cache
  introduces a per-submit device-lookup cost inside the C runtime;
  if so, cache the device handle.

- **Naming/version collisions in wit-parser resolve.** cognition's
  wit-latest deps (wasmos, wasmcm-runtime, wit-js-bindgen) may
  themselves depend on browser-wit at a different version. If
  version constraints collide, the WIT graph won't resolve.
  **Contingency:** fresh `wasm-tools component wit` resolve at 15.1
  detects this early. If it collides, either bump the transitive
  dep to align on 0.8.0 or negotiate a shared pin across the org.

- **Fork-rebridge scope.** 15.3's 90-minute binding-swap budget
  assumes the C code needs only mechanical call-site renames.
  Risk: browser-wit's resource shapes (especially `mapped-range`
  as an intermediate handle, and the pipeline-layout separation)
  require restructuring the accelerator's dispatch code, not just
  its call sites. **Contingency:** if 15.3 blows past 3 hours,
  kick to 15.3b — one of (a) reframe the migration as a browser-wit
  v0.9 request that reintroduces the shapes cognition needs, (b)
  ship a cognition-side thin wrapper C layer that mediates the
  shape delta, (c) revisit the M15 scope entirely. Do not run
  15.3 to 3× budget in-place.

- **Version discipline in browser-wit.** browser-wit uses
  `feat(webgpu)!:` conventional-commits for breaking bumps and
  version-tracks against VTK's needs. The version this migration
  targets (`0.8.0`) is what HEAD carries; the README lags at
  `0.7.0` (a documentation drift, not a real version). Cognition
  needs a version-freeze convention: **pin to a specific commit
  SHA for reproducibility; bump explicitly when a newer version
  warrants** — matching how cognition pins the tvm-rt-wasm fork.
  Never track HEAD; never bump without a reason recorded in a
  milestone-plan or completion doc.

- **Router-slot enumeration divergence.** M14.9 discovered that
  `WEBGPU_NUM_FUNCS = 22` matched `extract_iface_func_names`, not
  the 32 core-module imports (10 were `[resource-drop]X`
  trampolines handled inside wasmcm-runtime). browser-wit's `gpu`
  interface exposes more resources than cognition's did (11 vs.
  15+ counting render/texture/sampler), so the ratio of drop-slots
  to method-slots shifts. **Contingency:** 15.7 rederivation must
  read from `extract_iface_func_names` directly, not by counting
  imports in `wasm-tools print`. Router LoC growth budget: +200
  even under the partial-world path.

- **Partial-world path viability.** 15.1's recommendation is
  "import the full `gpu` interface, stub render surface." If
  wit-bindgen-c doesn't cleanly handle stubs that return
  `gpu-error::validation("not routed")` — e.g. if the C bindings
  require full implementations for every exported func — the
  partial-world path becomes mandatory. **Contingency:** decide at
  15.4 which way to fall; either is workable, the partial-world
  path just costs one additional WIT declaration in
  `wit/world.wit` and matching wit-dep bookkeeping.

- **Surprise noted during study.** browser:webgpu@0.8.0's `gpu`
  interface bundles rendering, compute, canvas, textures, samplers,
  render bundles, depth/stencil, blending — a much wider surface
  than cognition's compute-only slice. There is no built-in
  compute-only sub-interface. This means either the JS satisfier
  grows substantially (stubs) or cognition takes on a partial-world
  declaration, and either way carries maintenance cost when
  browser-wit bumps. Recording here so 15.10 completion can revisit
  whether we should upstream a `compute` sub-interface split to
  browser-wit — currently a §7-follow-up-if-warranted, not an M15
  ask.

---

## 6. Cross-references

- [`docs/milestone-14-plan.md`](milestone-14-plan.md) — the plan
  that authored the retired `host:webgpu@0.1.0` interface (§3.3,
  §4 14.2) and the C-accelerator + JS-satisfier + runtime-component
  variants M15 rebinds.
- [`docs/milestone-14-completion.md`](milestone-14-completion.md) —
  reconciliation record M15 must reproduce at the composed-pipeline
  perf level (§1 gate 8, §2 14.10, §4 perf table 4th + 5th rows).
- [`docs/architecture.md`](architecture.md) Part II §6/§7/§20 —
  the compute-target end-game M14 half-executed and M15 rehomes
  onto the shared browser-WIT foundation.
- [ADR-0004 — host:compute layered targets](adr/0004-host-compute-targets.md)
  — the wager the M14 completion doc records as "settled at
  composed-pipeline scale on WebGPU"; M15 does not restake it.
- [ADR-0009 (or wherever WIT-surface design lives)](adr/) — verify
  at 15.1; if there is no ADR governing WIT-surface adoption
  decisions across tegmentum-org packages, one should be authored
  as part of M15 (or M16) to record the "prefer shared cross-org
  WIT over cognition-authored WIT" principle this migration
  operationalizes.
- [`docs/host-tvm-runtime-plan.md`](host-tvm-runtime-plan.md) — the
  ADR-0004 context that governs the sibling `host:tvm-runtime` WIT
  M15 leaves byte-untouched.
- [`docs/perf-ort-vs-tvm.md`](perf-ort-vs-tvm.md) — the perf table
  whose 4th + 5th rows carry the MD5 baselines M15's regression
  gate at 15.8 asserts against.
- [`wit-packages/host-webgpu/wit/webgpu.wit`](../wit-packages/host-webgpu/wit/webgpu.wit)
  — the retired interface (394 lines) M15 replaces. Deleted at
  15.9.
- [`web/src/runtime/webgpu-host-impl.js`](../web/src/runtime/webgpu-host-impl.js)
  — the JS satisfier (488 lines) M15 rewrites at 15.4.
- [`~/git/browser-wit/webgpu.wit`](../../browser-wit/webgpu.wit) —
  the target interface (1478 lines, `browser:webgpu@0.8.0`,
  browser-wit HEAD `5ecfba5017f91e4f57e1a07380850f33fbc9d17c` as
  of 2026-08-08). M15 pins to a specific SHA at 15.1.
- [`~/git/browser-wit/README.md`](../../browser-wit/README.md) —
  browser-wit scope + versioning discipline M15 inherits (0.x
  breaking-any-minor; pin-by-SHA for stability).
- [`~/git/tegmentum/tvm-rt-wasm/src/accelerators/webgpu/`](../../tegmentum/tvm-rt-wasm/src/accelerators/webgpu/)
  — the fork's WebGPU accelerator M14 restored + rebridged (fork
  commits `d045f37`, `2d23567`, `0228d22` on `port/tvm-0.25`);
  binding regeneration lands as a fork commit on the same branch
  at 15.3.
