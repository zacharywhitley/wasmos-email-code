# Milestone 18 — Standalone `wasmtime` host for `browser:webgpu@0.8.0`

Scope: ship a **standalone `wasmtime`-based host** that satisfies
`browser:webgpu@0.8.0` from the **Rust `wgpu` crate**, so any wasm
component importing that WIT can dispatch a real WebGPU workload
without a browser, without Node, without JSPI, without the `webgpu`
npm satisfier. The current cognition browser lane runs

```
wasm-component  →  wasmtime-in-Node  →  JSPI  →  JS satisfier  →  webgpu-npm  →  wgpu-native  →  GPU
```

M18's alternative path is

```
wasm-component  →  wasmtime  →  wgpu-crate satisfier  →  GPU
```

Fewer layers, no promise glue, no Node dep. Cognition's
`browser:webgpu@0.8.0` WIT is spec-lawful and host-agnostic; any host
can satisfy it. M18 delivers a **cross-consumer reference
implementation** of that host — cognition, `onnxruntime-wasm`, VTK,
and anyone else importing the same WIT get a second, simpler seam for
CI, dev-lane iteration, and edge deployment.

This is a plan, not the work itself. Reads on top of
[`milestone-14-plan.md`](milestone-14-plan.md) (the WebGPU compute
path the browser lane satisfies via JS),
[`milestone-15-plan.md`](milestone-15-plan.md) +
[`milestone-15-completion.md`](milestone-15-completion.md) (the
rehoming onto `browser:webgpu@0.8.0` the M18 host implements the
other side of),
[`milestone-16-completion.md`](milestone-16-completion.md) §7.3 (the
WebNN-bridge follow-up that named the "second satisfier" pattern M18
generalizes — a host built for a different environment against the
same WIT), and
[`milestone-17-plan.md`](milestone-17-plan.md) §1c
(browser:webgpu@0.8.0 vendored inside `onnxruntime-wasm` — cognition
is not the only consumer of this WIT and therefore not the only
consumer of the M18 host).

Same discipline as M17: opinionated defaults, open questions flagged,
deliberate compression pressure. M18 has more toolchain-selection
uncertainty than M17 (wasmtime + wasi-p2 + wgpu each move; the
combined stability window is a research question) and no producer-
side dependency (cognition owns every line). Risk sources enumerated
in §5.

---

## 0. Motivation and framing

M14/M15 established a browser-side compute path. `browser:webgpu@0.8.0`
is the WIT surface; the JS satisfier at
[`web/src/runtime/webgpu-host-impl.js`](../web/src/runtime/webgpu-host-impl.js)
(1040 LoC) implements it against `navigator.gpu` in the browser and
against the `webgpu` npm package under Node. That path works — M14.10
+ M15.8 shipped bit-stable audio; M16 layered `wasi:nn` on top; M17
plans the ORT-backed sibling.

But the JS satisfier is the *only* seam. Every non-browser use of a
`browser:webgpu`-importing wasm component today goes through
Node+JSPI+webgpu-npm, which is:

- **Fragile in CI.** Node version + `webgpu` npm version + JSPI
  availability + `--experimental-wasm-jspi` flag must all align. Any
  drift breaks the regression bench.
- **Layered.** Six layers between the wasm and the GPU driver. JSPI
  suspension has measurable per-call cost (M15.10 recorded a
  `mapped-range` per-read overhead line-item); the exact JSPI-tax on
  the full path has never been isolated because there's nothing to
  isolate against.
- **Node-shaped.** Cannot run the same wasm on a wasmtime edge/cloud
  deployment. The wasm is portable; the *host* is not.
- **A dev-lane bottleneck.** Iterating on ORT-wasm (M17), wasi-nn-vits-
  smoke, or a new `adopt-*` compose target requires a browser
  end-to-end trip through JS. A wasmtime standalone would let those
  same wasm artifacts run headlessly.

**M18 delivers a second host, not a replacement for the JS satisfier.**
The cognition browser lane still needs the JS satisfier for actual
browser deployment. M18 is the CI/edge/dev-lane host. The two coexist,
targeting the same WIT.

The wager is small and load-bearing: **if a WIT is spec-lawful and
host-agnostic, it should have more than one host.** The JS satisfier
proves the WIT works in the browser environment; the M18 host proves
the WIT is not covertly browser-shaped. Two independent hosts behind
one WIT prove the interface has real cross-environment portability —
the same claim M17's second wasi:nn satisfier makes for backends,
transposed to hosts.

Reference implementations already partially cover the space:

- **[`~/git/wgpu-wasm`](../../wgpu-wasm/)** — Rust satisfier atop the
  `wgpu` crate, but pins to `wasi:webgpu@0.0.1` — a different WIT
  shape from `browser:webgpu@0.8.0`. Cross-linked as prior art and
  possible adapter target for the resource-handle plumbing pattern.
  Not directly reusable at the WIT surface.
- **Wasmtime's own `wasi:webgpu` support in
  [`bytecodealliance/wasmtime`](https://github.com/bytecodealliance/wasmtime)**
  — in-flight; draft as of last check. Uses the same underlying `wgpu`
  crate. Cross-linked; §5 identifies what cognition needs beyond what
  they ship (mainly: the WIT shape).
- **[`~/git/browser-wit`](../../browser-wit/)** — the WIT source.
  `browser:webgpu@0.8.0` at commit `4570a82`. Vendored into cognition
  at `wit-packages/browser-webgpu/`; M18 host pins the same SHA.
- **The `webgpu` npm package** — uses `wgpu-native` (the C bindings
  over the Rust `wgpu` crate) under the hood. Expect **bit-identical
  GPU dispatch** between the browser lane and the M18 host on
  identical WGSL + dispatch order — same underlying kernels, same
  driver path.

Post-M18 compose graph:

```
consumer wasm (e.g. cognition's wasi-nn-vits-smoke)
  ↓  wasi:nn/*
     cognition wasi-nn-tvm-{hybrid,full} satisfier
       ↓  host:tvm-runtime@0.1.0
          tvm-runtime-component-vits-webgpu{,-full}
            ↓  browser:webgpu/gpu@0.9.0
               M18 wasmtime host + wgpu-crate satisfier   ← new seam
                 ↓
                 GPU  (Metal / Vulkan / DX12 / OpenGL)
```

For ORT-wasm (M17): same shape, `wasi-nn-tvm-*` replaced by
`wasi-nn-ort-*`. For any future consumer of `browser:webgpu@0.8.0`:
same shape, upper half swapped.

Cross-links:
[ADR-0004 (host:compute layered targets)](adr/0004-host-compute-targets.md),
[`docs/architecture.md`](architecture.md) Part II §6/§7/§20,
[`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit) —
the WIT source,
[`web/src/runtime/webgpu-host-impl.js`](../web/src/runtime/webgpu-host-impl.js)
— the JS satisfier the M18 host mirrors per-method,
[`bytecodealliance/wasmtime`](https://github.com/bytecodealliance/wasmtime)
— the wasm runtime,
[`gfx-rs/wgpu`](https://github.com/gfx-rs/wgpu) — the Rust GPU
crate,
[`~/git/wgpu-wasm/`](../../wgpu-wasm/) — prior art at a different
WIT.

---

## 1. Non-goals

Explicit. If any of these looks like an M18 deliverable, that's scope
creep to push back on.

- **Not deprecating cognition's JS satisfier.** Both the M18 host and
  `web/src/runtime/webgpu-host-impl.js` continue to ship as first-class
  siblings. The JS satisfier remains the browser-lane path (browsers
  don't run wasmtime as a subprocess). The M18 host is the
  CI/edge/dev-lane path. Deprecation, if it ever happens, is a
  separate long-term decision — §7.3 files it as a
  `wasmtime.js`-in-browser conditional follow-up. M18 is strictly
  additive.

- **Not implementing WebGPU features beyond what
  `browser:webgpu@0.8.0` declares.** The WIT is the authoritative
  surface. If the wgpu crate exposes something the WIT doesn't (e.g.
  ray-tracing, mesh shaders, wgpu-specific extensions), the M18 host
  ignores it. The WIT changes by browser-wit bumps, not by M18
  extensions.

- **Not shipping under a new WIT.** `browser:webgpu@0.8.0` is the
  only WIT surface. No cognition-authored WIT variant, no
  compute-only sub-interface, no vendor extension. If a shape gap
  surfaces, file against `browser-wit` per M15.5 discipline (never
  fork the WIT).

- **Not implementing `wasi:webgpu@0.0.1` support.** That's what
  `~/git/wgpu-wasm/` targets. Different package name, different
  resource shapes. §7.2 discusses a potential adapter shim in either
  direction; not blocking for M18.

- **Not implementing browser features beyond GPU.** No canvas, no DOM,
  no document, no window, no user input, no timers-that-fire-from-JS.
  Headless GPU only. Consumers that need those surfaces stay on the
  browser lane. Present-mode / swapchain surfaces on `gpu-adapter`
  either stub out with `gpu-error::validation("headless — no canvas")`
  or emit a headless offscreen surface — 18.5 decides per method.

- **Not shipping wasmtime patches.** If a wasmtime-side bug surfaces
  during M18 execution (wasi-p2 component-model integration, async
  model, resource-handle plumbing), file upstream and either
  work around locally or wait. Wasmtime patches are separate work,
  not M18 deliverables.

- **Not shipping a WebGPU frontend for `wasmtime run`.** M18 delivers
  a standalone binary (a small crate that instantiates a specific
  component and satisfies its `browser:webgpu` import). Landing the
  host inside `wasmtime run` as a first-class flag is a §7.4
  upstream-contribution candidate, not an M18 gate.

- **Not implementing `browser:webgpu` methods the JS satisfier
  currently stubs.** Per M15.7c, the JS satisfier no-ops the
  render/canvas/texture-sampler slice cognition doesn't use. The M18
  host matches — stubs where the JS satisfier stubs; implements where
  the JS satisfier implements. Full-render-surface implementation is
  §7.5 (VTK consumer would drive it).

---

## 2. Definition of done

Milestone 18 is done when all of the following hold. Ten gates —
wider than M17 because the toolchain-selection (18.2), the async
model (18.6), and the standalone binary (18.7) are all load-bearing
and independent.

1. **Repo location decided + scaffold landed.** Per §5.1, choose
   between (A) a new `tegmentum/browser-webgpu-host` repo (clean
   single-responsibility), (B) hosted inside `tegmentum/browser-wit`
   as a reference implementation (natural — WIT authors ship a
   reference), or (C) inside cognition. Recommendation: **B if the
   browser-wit maintainer (VTK team) welcomes it, else A. Not C** —
   the cross-consumer benefit argues against cognition ownership.
   Scaffold: `Cargo.toml`, `wit/` symlink to browser-wit's
   `webgpu.wit`, `README.md` recording the SHA pin and the toolchain
   pins, `src/lib.rs` skeleton, license.

2. **Wgpu crate + wasmtime version pinned.** Per §5.3 (toolchain
   stability) and §5.4 (async model), pin to a specific stable
   `wgpu` crate version and a specific stable `wasmtime` version.
   Recommendation: **latest stable `wgpu` (~25.x line as of plan
   time) + latest stable `wasmtime` with mature wasi-p2 support
   (~30+ line as of plan time) — 18.2 resolves the actual pins**.
   Discipline matches browser-wit: SHA-level pins, never track HEAD,
   bumps land explicitly one at a time recorded in a completion doc.

3. **wit-bindgen host bindings generated from
   `browser:webgpu@0.8.0`.** `wasmtime-wit-bindgen` (or the
   equivalent host-side generator wasmtime ships) emits the trait
   the M18 host implements. Trait signature matches the WIT surface
   exactly (all methods declared by `interface gpu` in browser-wit
   commit `4570a82`). No hand-edits to the generated bindings; any
   shape delta lands as a WIT bump upstream.

4. **Resource handle table implemented.** `wgpu` Rust types
   (`wgpu::Device`, `wgpu::Buffer`, `wgpu::CommandEncoder`, etc.) use
   RAII (`Drop`). `browser:webgpu`'s WIT resources use explicit-drop
   per wasi-p2 convention. Bridge: a `HashMap` (or
   `wasmtime::component::ResourceTable`, if the wasmtime API
   provides one at the pinned version) indexed by wit-bindgen
   handles, keyed to owned `wgpu` values, drop-on-`[resource-drop]`
   per resource. Pattern matches `~/git/wgpu-wasm`'s handle-table
   design at a different WIT surface (cross-link for prior art).

5. **All methods declared by `browser:webgpu@0.8.0` implemented.**
   The JS satisfier's per-method structure at
   [`web/src/runtime/webgpu-host-impl.js`](../web/src/runtime/webgpu-host-impl.js)
   is the reference — the M18 host mirrors each method one-for-one,
   swapping `navigator.gpu`-shaped JS calls for the equivalent
   `wgpu` crate calls. Cognition-used slice is the priority (compute
   path — the ~23 core methods TVM's dispatch loop touches);
   render/canvas/texture-sampler slice stubs match the JS satisfier's
   stub set. Full method-by-method coverage matches whatever the JS
   satisfier ships at M18 execution time.

6. **Async model — block-on-completion or async-await.** `wgpu`
   operations are async (`map_async`, `on_submitted_work_done`,
   `request_adapter`, `request_device`). Wasmtime's wasi-p2 supports
   either (a) block-on-completion at the host boundary using
   `pollster` or `tokio::block_on`, or (b) full-async via
   `wasmtime::component::Linker`'s async surface + `wasmtime::Store`
   on an async engine. Per §5.5, **recommendation: block-on-
   completion for M18** — matches the JS satisfier's
   sync-in-WIT-with-Promise-suspending-behind semantic simply and
   without wasmtime-async-shape risk. Full-async is §7.6.

7. **Standalone binary lands.** `wasmtime-browser-webgpu <path/to/
   component.wasm>` (name subject to 18.1 repo choice — could be
   `browser-webgpu-host run`). Instantiates the component, satisfies
   its `browser:webgpu/gpu@0.9.0` import via the trait implementation
   from 18.5, invokes a designated export (18.7 picks the convention:
   either `run: func()` from a small `world` cognition ships alongside
   for host-lane consumers, or `wasi:cli/run@0.2.x`'s `run` if the
   consumer imports it). GPU adapter selection: default
   `PowerPreference::HighPerformance`; env-var overrides
   (`WGPU_BACKEND`, `WGPU_ADAPTER_NAME`) match wgpu convention.
   Prints per-frame or per-dispatch progress to stderr; exit code
   `0` on component exit-0, `1` otherwise.

8. **End-to-end compute pipeline dispatched.** Concrete gate: the
   M18 standalone binary can instantiate a small wasm component
   importing `browser:webgpu/gpu@0.9.0` (author a new
   `crates/webgpu-smoke-consumer/` if one doesn't exist), dispatch a
   trivial compute pipeline (e.g. vector add over two storage
   buffers), read back the result, assert against a known byte
   pattern. Runs headless on all M18 target platforms per §5.8
   (macOS/Metal, Linux/Vulkan, Windows/DX12). If any platform can't
   run headless, downgrade that platform to "runs" and file as
   §5.8 contingency.

9. **Regression parity with cognition JS satisfier.** Hosting
   cognition's `tvm-runtime-component-vits-webgpu{,-full}` composed
   artifacts against the M18 host should produce audio bytes that
   **match cognition's JS-satisfier baseline MD5** (`c6a70e9e...`
   hybrid / `371b01e8...` full, per M15.8, or the M16.9 wasi:nn
   variants) **modulo the M14.6e ConvTranspose flake bounds**.
   Method: standalone binary instantiates the composed wasm,
   satisfies `browser:webgpu`, runs the same phoneme-token input the
   browser-lane bench uses, writes the audio bytes, MD5s. 5/5
   bit-stable at the baseline MD5 is the ideal; MD5 drift within
   M14.6e ConvTranspose flake bounds is acceptable (matches the
   in-browser variance); larger drift is a regression to investigate
   before shipping.

10. **Perf bench recorded.** New script `scripts/bench-standalone-
    tvm-webgpu.sh` (or equivalent in the M18 repo). Standalone-vs-
    Node+JSPI comparison on the same wasm artifact + same input.
    Additional row(s) in `docs/perf-ort-vs-tvm.md` under a new "M18
    standalone host" section. Delta analysis: which fraction of the
    Node/JSPI overhead is JSPI-suspension, which fraction is
    Node-vs-wasmtime engine cost, which fraction is
    webgpu-npm-vs-wgpu-crate marshalling? Framing: **this is what
    the browser lane pays for JSPI on top of wgpu**. Zero-cost is
    not the target; measurement is.

11. **Repo published at chosen location.** Per 18.1 decision.
    README with pinned SHAs (browser-wit + wgpu + wasmtime), quick-
    start (`cargo run --release -- <component.wasm>`), platform
    matrix, license, cross-links to browser-wit + wgpu + wasmtime +
    cognition M18 completion doc.

12. **A completion doc `docs/milestone-18-completion.md`.**
    Reconciles plan vs. actual sub-task-by-sub-task in the shape of
    `milestone-17-completion.md` (or `milestone-16-completion.md`
    when M17 is still in flight). Records: repo location decided at
    18.1 + rationale; wgpu + wasmtime SHA pins at 18.2; async model
    choice at 18.6; standalone binary entry-point convention at
    18.7; which §5 contingencies fired; regression parity MD5
    vs. M15.8 baselines; perf delta table vs. Node/JSPI.

**Non-goals for Milestone 18:** see §1. Not restated here.

---

## 3. Success and failure conditions

### Success

M18 succeeds cleanly when 18.1-18.10 all land ✅ and the regression-
parity gate (2.9) reproduces the cognition JS-satisfier MD5s across
5 runs modulo M14.6e ConvTranspose flake bounds. Time budget target:
**~4-6 weeks focused agent time**. Wider band than M17 because the
toolchain-selection (18.2) + async model (18.6) + repo-location (18.1
if branch A) have execution unknowns beyond cognition's control; the
per-method implementation (18.5) is grinding but mechanical. Signaling
successful landing is a one-commit `docs(milestone-18): completion` +
a `docs/milestone-18-completion.md` sibling to M17's.

### Partial success

If the compute-slice (~23 methods TVM touches) lands cleanly and
dispatches cognition's VITS pipeline end-to-end, but a render-slice
method (or a `browser:webgpu` surface a *different* consumer touches
— e.g. VTK's canvas paths) is missing or broken, M18 ships the
compute-slice host and files M18b for full-surface parity. The
"standalone WebGPU host for `browser:webgpu@0.8.0`" claim survives
compute-slice-only: cognition's + `onnxruntime-wasm`'s CI/edge/dev-
lane goals are met.

If regression-parity MD5 doesn't match the cognition JS-satisfier
baseline but the output is *audibly correct* (audio plays, is
recognizably the same speech, differences are microstructural), that's
partial success — file follow-up to isolate whether the delta is
(a) a genuine `wgpu`-vs-`wgpu-native` numerical difference (unlikely —
both wrap the same underlying kernels), (b) a dispatch-order
divergence at the M18 host boundary, (c) a JSPI-vs-standalone
scheduling difference, or (d) M14.6e ConvTranspose flake amplifying
at the new seam. Ship M18 on audible-parity and drive isolation as a
§7 candidate.

### Failure — kick to M18b

Four failure classes that scope out to a follow-up milestone:

- **Wasmtime's wasi-p2 shape doesn't support the WIT.** If wasmtime's
  current stable wasi-p2 component-model integration can't cleanly
  handle a specific resource pattern `browser:webgpu@0.8.0` uses
  (nested resources, bidirectional resource crossing, async surfaces
  not declared as `future<T>`), stop, negotiate with wasmtime
  upstream or wait for a version that supports it, and kick to
  M18b. §5.7 discusses.

- **Wgpu crate shape divergence from browser:webgpu@0.8.0 large
  enough to require per-method adapter code.** `wgpu`'s Rust API
  wraps `wgpu-core` at a slightly different abstraction level than
  the WebGPU IDL — most methods map 1:1 but some (buffer-mapping,
  device-lost handling, error-scope semantics) differ structurally.
  If a large fraction (>20%) of the M18 methods need real bridging
  code rather than mechanical rename, 18.5 blows past budget; kick
  to M18b for the structural bridge design + implementation. §5.6
  discusses.

- **Async model doesn't fit the block-on-completion pattern.** If
  `wgpu`'s async surfaces + wasmtime's wasi-p2 sync-import surface
  can't be bridged via `pollster::block_on` — e.g. wgpu on some
  backend requires a running `tokio` runtime that conflicts with
  wasmtime's async engine setup — flip to full-async (§5.5 option
  b), which is a scoped-up alternative not currently the plan.
  If flipping requires >1 week of shape work, kick to M18b. §5.5
  discusses.

- **Regression MD5 drifts material.** If the standalone host
  produces audio bytes materially different from the JS-satisfier
  baseline and root-cause isolation identifies a genuine `wgpu`
  crate quirk (e.g. adapter/limits difference, buffer-mapping
  alignment) rather than test-harness noise, M18 stops for
  investigation before shipping — a silent numeric drift here would
  erode the "bit-identical GPU dispatch" motivation (0. — wgpu vs
  wgpu-native under the same WGSL should be bit-identical).

---

## 4. Sub-task ledger

Ten sub-tasks + a completion doc. 18.1 + 18.2 are the load-bearing
setup gates (repo location + toolchain pins); 18.3 + 18.4 scaffold
wit-bindgen + resource-handle plumbing; 18.5 is the per-method grind;
18.6 + 18.7 are async model + standalone binary; 18.8-18.10 are
compute-smoke + regression + perf; 18.11 wraps.

| # | Status | Notes |
| --- | --- | --- |
| 18.1 | ⏸ planned | **Repo location decision + scaffold.** Three options per §5.1: **(A)** new `tegmentum/browser-webgpu-host` repo — clean single-responsibility, cognition doesn't own the cross-consumer artifact; **(B)** hosted inside `tegmentum/browser-wit` as a reference implementation — natural (WIT authors ship a reference), matches the pattern the JS satisfier at `web/src/runtime/webgpu-host-impl.js` implicitly plays for the browser lane; **(C)** hosted inside cognition — closest to a testing artifact, but cross-consumer scope argues against. **Recommendation: B if the browser-wit maintainer (VTK team) welcomes it, else A. Reject C.** Deliverable: repo created at chosen location; `Cargo.toml` naming per §5.9 (recommendation: `browser-webgpu-host` binary + `browser-webgpu-host-lib` library, in one workspace); `wit/` sym-link or git-subtree pointing at browser-wit's `webgpu.wit` pinned to commit `4570a82`; `README.md` recording all pins; `LICENSE` matching browser-wit / cognition (Apache-2.0 unless the host repo carries different). |
| 18.2 | ⏸ planned | **Pin wgpu + wasmtime versions.** Per §5.3 (toolchain stability) + §5.4 (wasi-p2 stability). **Recommended defaults, verify at execution:** `wgpu` crate latest stable (~25.x at plan time) + `wasmtime` latest stable with mature wasi-p2 component-model support (~30+ at plan time). Both track browser-wit's discipline: SHA-level pins, never track HEAD, bumps land explicitly. Cross-check: **the `webgpu` npm package uses `wgpu-native` — a C bindings layer over the same Rust `wgpu` crate — under the hood. If the browser lane runs on `webgpu` npm version X and X is built against `wgpu-native` from `wgpu` commit Y, pin M18's `wgpu` crate to that same Y for maximum bit-identity likelihood.** Deliverable: pinned SHAs in `Cargo.toml` + README; a written record of which browser lane variants (`webgpu` npm version) M18 is trying to match; a note in §5.3 tracking whether `wgpu` HEAD has diverged materially by execution time. |
| 18.3 | ⏸ planned | **wit-bindgen host generation from `browser:webgpu@0.8.0`.** Use `wasmtime::component::bindgen!` (or the equivalent host-side generator wasmtime ships at the pinned version) against `wit/webgpu.wit` from 18.1. Emit the trait the M18 host implements: `GpuHost` trait with a method-per-WIT-method, plus resource-shaped traits for `gpu-adapter`, `gpu-device`, `gpu-buffer`, `gpu-shader-module`, `gpu-compute-pipeline`, `gpu-compute-pass-encoder`, `gpu-command-encoder`, `gpu-command-buffer`, `gpu-bind-group-layout`, `gpu-bind-group`, `gpu-pipeline-layout`, `gpu-mapped-range`, plus the render-side resources cognition stubs. **No hand-edits.** If bindgen emits something the WIT doesn't declare or misses something the WIT does, file at wasmtime + fix by upstream bump. Deliverable: `cargo check` OK on the scaffold with empty method bodies returning `unimplemented!()`. |
| 18.4 | ⏸ planned | **Resource handle table (wgpu Rust → wit-bindgen u32).** `wgpu`'s Rust types use RAII (`Drop` frees the underlying resource); `browser:webgpu`'s WIT resources use explicit drop per wasi-p2 convention (the runtime calls `[resource-drop]X` when the guest drops the handle). Bridge: for each WIT resource, keep the `wgpu` value alive by moving it into a `wasmtime::component::ResourceTable` (or a hand-rolled `HashMap<u32, wgpu::T>` if the wasmtime API at 18.2's pin doesn't provide `ResourceTable`); drop on `[resource-drop]`. Two resources need wrapper types (matching the JS satisfier's design at `web/src/runtime/webgpu-host-impl.js` lines ~60-80): `gpu-mapped-range` (wraps the mapped `wgpu::BufferView` — read/write against it, drop unmaps), and `gpu-pipeline-layout` (thin wrapper — 1:1 with `wgpu::PipelineLayout` but the wasi-p2 seam demands a handle table entry). Prior-art cross-link: `~/git/wgpu-wasm/wit/wasi-webgpu/host.wit` uses the same pattern at a different WIT. Deliverable: handle-table module compiles; unit test: allocate + drop a mock resource, verify no leak (`wgpu`'s `Drop` fires exactly once). |
| 18.5 | ⏸ planned | **Implement per-method bodies, grouped by resource.** The load-bearing sub-task. Mirror the JS satisfier's per-method structure at `web/src/runtime/webgpu-host-impl.js` (1040 LoC) one-for-one; each method: (a) match the JS satisfier's semantic; (b) swap the `navigator.gpu`-shaped JS call for the equivalent `wgpu` crate call; (c) marshal WIT args ↔ `wgpu` types via 18.4's handle table + 18.3's bindgen types. **Groups (roughly, per JS satisfier's structure):** `gpu.request-adapter` (blocks on `wgpu::Instance::request_adapter`, returns handle); `gpu-adapter.{info, features, limits, request-device}` (`request-device` blocks on `wgpu::Adapter::request_device`); `gpu-device.{create-buffer, create-shader-module, create-bind-group-layout, create-bind-group, create-pipeline-layout, create-compute-pipeline, create-command-encoder, queue-write-buffer, queue-submit, on-submitted-work-done, submit, features, limits}`; `gpu-buffer.{map-async, get-mapped-range, unmap, destroy, size, usage}`; `gpu-mapped-range.{read, write}` (see 18.4 wrapper); `gpu-command-encoder.{begin-compute-pass, copy-buffer-to-buffer, finish}`; `gpu-compute-pass-encoder.{set-pipeline, set-bind-group, dispatch-workgroups, end}`; render/canvas/texture/sampler slice: stub matching the JS satisfier's stub set (`_notRouted(name)`-equivalent returning `gpu-error::validation("render surface not routed in standalone host")`). Time budget: **~15-20 method-days**, one method-day covering ~1-3 methods depending on wgpu-vs-WIT alignment. §5.6 tracks the ~20% budget for methods that need real bridging beyond mechanical rename. |
| 18.6 | ⏸ planned | **Async model: block-on-completion or async-await plumbing.** Per §5.5. `wgpu` operations that are async in the JS API (`map-async`, `on-submitted-work-done`, `request-adapter`, `request-device`) are async in `wgpu` Rust too — returning `impl Future`. Wasmtime's wasi-p2 sync-import surface expects a sync return. Two options: **(a) block-on-completion.** Wrap each `wgpu` async call in `pollster::block_on` (or `futures::executor::block_on`) at the host boundary. Matches the JS satisfier's sync-in-WIT-with-Promise-suspending semantic. Simple, no wasmtime-async-engine setup. Downside: blocks the host thread; not suitable for multi-consumer concurrent execution but fine for M18's CI/edge/dev-lane targets. **(b) full-async.** Set up wasmtime on an async engine, declare host functions async, use `wgpu`'s async API directly. More flexible, matches wasmtime's native shape. Downside: async plumbing across the wit-bindgen seam is finickier at the pinned wasmtime version; may not perfectly align with `browser:webgpu@0.8.0`'s sync-import declaration. **Recommendation: (a) block-on-completion for M18; (b) as §7.6 follow-up if a multi-tenant use case emerges.** Deliverable: chosen path implemented; concurrency posture documented in README. |
| 18.7 | ⏸ planned | **Standalone binary entry point.** `wasmtime-browser-webgpu <path/to/component.wasm>` (name per 18.1 repo choice — could be `browser-webgpu-host run <component.wasm>` if repo shape prefers subcommand style). Instantiates the wasm component; adds the M18 host trait (from 18.5) as a linker import satisfying `browser:webgpu/gpu@0.9.0`; invokes the component's designated export. Export convention: **default to `wasi:cli/run@0.2.x`** (the shape most non-cognition consumers ship with), **fall back to a M18-defined `run: func()` in a small `browser-webgpu-host-cli` world** if the consumer imports the browser-webgpu-host CLI world explicitly. Adapter selection: `WGPU_BACKEND` env var (`vulkan`/`metal`/`dx12`/`gl`/`auto`, defaults `auto`); `WGPU_ADAPTER_NAME` env var (name substring match); `WGPU_POWER_PREFERENCE` env var (`high-performance` / `low-power`, defaults `high-performance`). Logging: `RUST_LOG=browser_webgpu_host=info` per env-log convention. Exit code: propagate the wasm component's exit status. |
| 18.8 | ⏸ planned | **End-to-end compute smoke.** New consumer crate under the M18 repo — `examples/compute-smoke/` or `crates/webgpu-compute-smoke/` — importing `browser:webgpu/gpu@0.9.0`; small enough to author from scratch (~200 LoC Rust); dispatches a trivial compute pipeline: allocate two storage buffers, load a small WGSL shader (vector add), bind-group, compute pass, dispatch, read-back, print result. Standalone binary runs it: `cargo run --release --bin browser-webgpu-host -- examples/compute-smoke/target/wasm32-wasip2/release/compute_smoke.wasm`. Assert exit 0 + read-back byte pattern matches expectation. **This is the "M18 host + a wasm component + a WebGPU dispatch happen end-to-end" gate.** Runs on macOS/Metal + Linux/Vulkan + Windows/DX12 per §5.8; any platform that can't run headless downgrades to "runs" per §5.8 contingency. |
| 18.9 | ⏸ planned | **Regression parity: cognition wasi-nn smoke wasms produce baseline-matching output.** Take cognition's composed `inflect.adopt.wasi-nn-tvm-webgpu.wasm` (per M16.9) or `tvm-runtime-component-vits-webgpu.wasm` (per M15.5) — whichever shape the M18 host can directly instantiate at the WIT surface; if the wasi-nn composed shape needs cognition-side glue the standalone binary doesn't have, fall back to hosting the runtime component with a small tvm-driver stub wasm. Standalone runs it against the same phoneme-token input `web/test/adopt-wasi-nn-tvm-webgpu.test.mjs` (M16.9) or `web/test/adopt-tvm-webgpu.test.mjs` (M15.8) uses. MD5 the audio bytes. **Ideal:** matches cognition's JS-satisfier baseline MD5 (`c6a70e9e...` hybrid / `371b01e8...` full, or the M16.9 wasi:nn variants — `d8e3a20e...` / `a01edbe9...`) bit-stable 5/5. **Acceptable:** MD5 drift within the M14.6e ConvTranspose flake bounds cognition already observes in the browser lane. **Regression:** any larger drift triggers investigation before shipping. §5.11 discusses the isolation strategy. |
| 18.10 | ⏸ planned | **Perf bench: standalone vs Node/JSPI comparison.** New script under the M18 repo — `scripts/bench-standalone-vs-jspi.sh` (or Rust `criterion` bench). Same wasm artifact + same input on both hosts; wall-clock delta, breakdown by phase where instrumentation supports it. Additional row(s) in cognition's `docs/perf-ort-vs-tvm.md` under a new "M18 standalone host" section (cross-repo — the M18 repo owns the bench script + methodology; cognition's perf table absorbs the numbers). **Framing questions:** (i) what fraction of the Node+JSPI overhead is JSPI-suspension per host call? (ii) what fraction is Node V8 vs wasmtime execution cost? (iii) what fraction is `webgpu` npm marshalling vs `wgpu` crate direct? The bench does not need to answer all three definitively — measuring the total delta is the primary deliverable; per-phase attribution is bonus. Expected shape: **standalone should be measurably faster** (fewer layers, no JSPI), by an amount interesting to publish (likely 1.5-3× on inference-dominated workloads; smaller on GPU-bound). If standalone is *slower*, that's a diagnostic surprise; §5.12 discusses. |
| 18.11 | ⏸ planned | **Completion doc + repo publish.** `docs/milestone-18-completion.md` in the shape of `milestone-17-completion.md`. Reconcile 18.1-18.10. Record: repo location (18.1 branch A/B/C) + rationale; wgpu + wasmtime pins (18.2) + browser-wit SHA; async model choice (18.6); which §5 contingencies fired; regression parity MD5 vs. baselines (18.9); perf delta vs. Node/JSPI (18.10). Publish the M18 repo at chosen location per 18.1. Cross-link browser-wit + wgpu + wasmtime + cognition's M17 completion for lineage. |

---

## 5. Contingencies and known risks

Enumerate the unknowns. Where M17 §5 hedged against out-of-repo
producer-side shape uncertainty (onnxruntime-wasm), M18 §5 hedges
against toolchain-selection stability (wasmtime + wgpu + wasi-p2 all
moving) + WIT-vs-`wgpu`-crate impedance at the seam + regression-
parity numerics under a differently-scheduled dispatch loop.

### 5.1 — Repo location — A vs B vs C

Three options for where the M18 host repo lives:

- **A: New repo `tegmentum/browser-webgpu-host` (or similar).**
  Clean single-responsibility. Cognition doesn't own the cross-
  consumer artifact — matches the org-wide separation-of-concerns
  browser-wit + wgpu-wasm + onnxruntime-wasm each demonstrate.
  Downside: one more repo to maintain, versioning story needs to
  align with browser-wit bumps.
- **B: Live in `tegmentum/browser-wit` as a reference
  implementation.** Natural — WIT authors ship a reference. Matches
  the pattern cognition's `web/src/runtime/webgpu-host-impl.js`
  implicitly plays for the browser lane (a *cognition-owned* JS
  reference implementation of the WIT). Downside: adds Rust +
  wasmtime + wgpu-crate dependencies to what's currently a
  WIT-only repo; browser-wit maintainer (VTK team) may prefer
  keeping the repo WIT-only.
- **C: Live in cognition.** Closest to a testing artifact — but
  M18's value is cross-consumer (ORT-wasm, VTK, any future
  `browser:webgpu` consumer). Locking the host to cognition erodes
  that value.

**Recommendation: B if browser-wit maintainer welcomes it, else A.
Reject C.** The M18 host is a shared artifact by design;
non-cognition consumers benefit; hosting it in a cognition-owned
repo signals wrong ownership. **18.1's first action is a check-in
with the browser-wit maintainer to decide between A and B.**

### 5.2 — wgpu crate + browser:webgpu shape divergence at method
       granularity

`wgpu`'s Rust API wraps `wgpu-core` at a slightly different
abstraction level than the WebGPU IDL. Most methods align 1:1
with `browser:webgpu@0.8.0`; some don't:

- **Buffer mapping.** `wgpu::Buffer::slice(range).map_async(mode,
  callback)` uses a callback-based completion; the WIT declares
  `buffer.map-async` as a sync-returning function. Bridge via
  `pollster::block_on` on a channel-based future — matches the M18
  §5.5(a) async model.
- **Error scopes.** WebGPU IDL has `pushErrorScope` /
  `popErrorScope` for filtered error catching; `wgpu` exposes
  errors via `on_uncaptured_error` + per-call `Result`. `browser:
  webgpu@0.8.0` may or may not expose error scopes — verify at
  18.3 execution.
- **Device-lost handling.** WebGPU's `device.lost` is a Promise;
  `wgpu` exposes it via `on_device_lost` callback. Bridge as
  needed.
- **Adapter info.** `browser:webgpu@0.8.0` gained `adapter.info()`
  at v0.8; `wgpu` exposes `adapter.get_info()` returning
  `wgpu::AdapterInfo`. Field-mapping matters — verify shapes
  align.

**Contingency:** the ~20% budget in 18.5 covers per-method bridging
beyond mechanical rename. If a specific method's bridge exceeds
2 hours of shape work, factor into a helper module and document.
If a method's shape gap is unbridgeable at the pinned `wgpu`
version, file at `gfx-rs/wgpu` and either wait for the fix or
work around in the M18 host.

### 5.3 — Toolchain stability window: wgpu + wasmtime + wasi-p2 all
       moving

Three moving parts:

- **wgpu crate.** ~25.x stable line at plan time; major bumps
  quarterly. Breaking API changes between majors. Recent additions
  (25.0's device-lost callback API, 26.0's mesh-shader gating)
  won't affect M18's compute-path methods but signal the pace of
  churn.
- **wasmtime.** ~30+ stable at plan time; wasi-p2 component-model
  integration matured through 25/26/27 and is stable at 28+.
  Breaking changes in the `wasmtime::component::bindgen!` output
  shape between majors are possible; each M18 bump requires
  regenerating bindings.
- **wasi-p2.** Component-model preview-2 stabilized end of 2024;
  the guest side is stable; the host-side wasmtime integration
  continued refining through 2025.

**Contingency:** pin all three at 18.2; bump one at a time with a
recorded rationale. If any one bump breaks the M18 build or
regression parity, revert the bump and file the incompatibility.
Do not adopt HEAD anywhere.

### 5.4 — wasmtime's own `wasi:webgpu` support may land first

`bytecodealliance/wasmtime` has draft `wasi:webgpu` integration
in-flight (per last check). If it stabilizes before M18 ships, the
integration would satisfy `wasi:webgpu@0.0.1` — **not**
`browser:webgpu@0.8.0`. Cognition's WIT is different; wasmtime's
integration is not directly reusable.

**Options:**
- **Continue M18 independent.** wasmtime's integration lives at a
  different WIT; M18 is the `browser:webgpu@0.8.0` host. Both
  coexist. Recommended.
- **Contribute M18 upstream.** After M18 ships, propose the shape
  to wasmtime as an alternative WIT they can also satisfy. §7.4
  files it as a follow-up.
- **Adapt wasmtime's integration to browser:webgpu@0.8.0.** Would
  require patching wasmtime; scope-out for M18. §7.4 follow-up.

**Contingency:** if wasmtime's `wasi:webgpu` support lands during
M18 execution, note it in the completion doc; do not derail M18's
own scope.

### 5.5 — Async model: block-on-completion vs full-async

Per 18.6. Two options:

- **(a) block-on-completion.** Wrap each `wgpu` async call in
  `pollster::block_on` at the host boundary. Simple. Matches the
  JS satisfier's sync-in-WIT-with-Promise-suspending semantic
  (the JS satisfier's Promise-returning host functions are
  `await`ed by wasmtime's JSPI shim inside the guest stack — the
  suspension happens transparently at the WIT boundary from the
  wasm's perspective; block-on at the M18 host boundary achieves
  the same transparency).
- **(b) full-async.** Set up wasmtime on an async engine; declare
  host functions async; use `wgpu`'s async API. More flexible,
  supports multi-tenant concurrent execution. Downside: async
  plumbing across the wit-bindgen seam is finickier; may not
  perfectly align with `browser:webgpu@0.8.0`'s sync-import
  declaration.

**Recommendation: (a) block-on-completion for M18.** Ships with
the simpler semantic; matches the JS satisfier's shape;
appropriate for M18's CI/edge/dev-lane use cases (single-tenant
per invocation). §7.6 files full-async as a follow-up when a
multi-tenant use case emerges.

**Contingency:** if `pollster::block_on` conflicts with `wgpu`'s
runtime expectations on some backend (e.g. `wgpu` on Vulkan may
want a running executor for async submission workers), fall back
to (b) or use `tokio::runtime::Handle::block_on` on a dedicated
runtime. Document the choice in the completion doc.

### 5.6 — Per-method bridge cost — beyond mechanical rename

18.5's time budget assumes most methods are mechanical: swap the
JS satisfier's `navigator.gpu.foo.bar(x, y)` for
`self.wgpu_foo.bar(x, y)`. Per §5.2, a fraction needs real bridging
— buffer-mapping, error scopes, device-lost. Budget: **~20% of
methods need >2 hours of bridge work each**.

**Contingency:** if the bridging fraction exceeds 40%, 18.5 blows
past budget; either extend the milestone (adds ~2 weeks) or kick
the render-slice methods to M18b (compute-slice-only success per
§3 partial success). Prefer the second — the compute-slice covers
cognition's + ORT-wasm's use cases.

### 5.7 — Wasmtime wasi-p2 shape supports the WIT

`browser:webgpu@0.8.0` uses ~12 resources, some nested (e.g. a
`compute-pass-encoder` created from a `command-encoder` which is
created from a `device`). Bidirectional resource crossing at the
wit-bindgen 0.44+ dialect works cleanly per cognition M16.9.x
lessons. Wasmtime's host-side handling of the equivalent shape
should be equivalent — but has less production track record than
the guest side.

**Contingency:** if a resource-crossing shape surfaces a wasmtime
host bug (e.g. `ResourceTable` mishandling `own<T>` under a
specific creation ordering, or the bindgen-emitted trait unable
to express nested resource ownership), file upstream and either
work around locally (hand-roll the affected resource's handle
table) or wait for a wasmtime fix. Do not degrade the WIT
surface.

### 5.8 — Cross-platform coverage — headless GPU on all three
       backends

`wgpu` supports Metal (macOS), Vulkan (Linux/Windows), DX12
(Windows), OpenGL (fallback). Same `wgpu-native` the `webgpu` npm
package uses; the drivers are the same; the WGSL compiler is the
same. Should be seamless — but "should" is not "verified."

**Platform-specific risks:**
- **macOS/Metal:** headless works out of the box; validated by
  CI vendors + `wgpu` upstream. Low risk.
- **Linux/Vulkan:** headless requires a working Vulkan ICD without
  a display. CI machines may or may not have one; llvmpipe is a
  software fallback. Medium risk.
- **Windows/DX12:** headless works but CI stories vary. Medium
  risk.

**Contingency:** if any platform can't run headless, downgrade
per §2 gate 8 — that platform is "runs" not "runs in CI"; file
platform-specific CI setup as §7.5 follow-up.

### 5.9 — Repo naming + crate naming

Bikeshed but load-bearing for cross-linking + `cargo install`
UX. Options:

- **`browser-webgpu-host`** — describes the WIT surface being
  hosted. Recommended.
- **`wasmtime-browser-webgpu`** — describes the host runtime.
  Confusing with wasmtime-official `wasi:webgpu` integration.
- **`browser-wit-host-webgpu`** — matches browser-wit's naming.
  Longer.

**Recommendation: `browser-webgpu-host`** as workspace root; two
crates: `browser-webgpu-host-lib` (library — the trait
implementation, resource tables, per-method bodies; consumable
by other Rust runtimes that want to embed a `browser:webgpu`
satisfier without cognition's specific standalone-binary shape)
and `browser-webgpu-host-cli` (the standalone binary
consuming the lib). Deferred to 18.1's repo choice — if branch B
(inside browser-wit), naming aligns with browser-wit's shape.

### 5.10 — Bit-identity claim vs numeric drift

The motivation (§0) claims `wgpu-native` (what `webgpu` npm uses)
and the Rust `wgpu` crate should produce **bit-identical GPU
dispatch** — same underlying C bindings, same drivers, same WGSL,
same kernels. That's the theoretical claim.

**In practice:**
- Same driver + same WGSL + same input = bit-identical output at
  the GPU level. This holds.
- Different scheduling (browser-lane's JSPI-scheduled dispatch
  vs standalone's block-on-completion) can affect **submission
  ordering** if the wasm consumer relies on dispatch-order
  observability. It doesn't for compute-only workloads (compute
  passes don't observe each other's ordering except via barriers).
- M14.6e ConvTranspose flake: cognition already has a known
  microstructural drift bound in the browser lane. The M18 host
  will exhibit the same or wider bounds.

**Contingency:** measure MD5 drift at 18.9; expected drift is
zero on bit-identical inputs; observed drift within M14.6e bounds
is acceptable; larger drift triggers investigation. Root-cause
categories to check: (a) `wgpu` crate feature-mask differences
from `wgpu-native`'s build, (b) submission ordering, (c)
buffer-mapping alignment differences, (d) driver-version drift
between browser-lane and standalone-lane test hosts.

### 5.11 — Regression parity harness — hosting cognition's composed
       wasms directly

M18's standalone binary is designed for consumers importing
`browser:webgpu/gpu@0.9.0` directly. Cognition's composed
artifacts (`inflect.adopt.wasi-nn-tvm-webgpu.wasm` etc.) also
import other capabilities (`wasi:cli/run`, `wasi:io/*`,
potentially cognition-specific `wasmos:*` surfaces).

**Contingency:** two options for 18.9's harness:
- **(a)** M18 binary declares support for the standard wasi:cli/
  io surface via `wasmtime-wasi::add_to_linker_sync` — most
  cognition consumers should Just Work.
- **(b)** M18 binary supports minimal wasi:cli/io only; cognition
  ships a bespoke smoke consumer that imports **only**
  `browser:webgpu` (thin driver stub that composes with
  `tvm-runtime-component-vits-webgpu.wasm` at the WIT surface
  without the full inflect pipeline). More engineering upfront
  but tighter regression scope.

**Recommendation: (a) for M18** — matches what a
non-cognition consumer (e.g. ORT-wasm's smoke) would want too.
If a specific cognition composed artifact needs surfaces beyond
what wasmtime-wasi provides, downgrade 18.9 to run against a
smaller wasm and file the coverage gap as a follow-up.

### 5.12 — Perf bench — standalone slower than Node+JSPI would be
       a surprise

Expected shape per §2 gate 10: standalone measurably faster (fewer
layers). If observed shape is **standalone slower**, the causes to
check:

- Wasmtime engine slower than V8+wasm for compute-heavy paths (V8
  has a wider optimizing compiler; wasmtime is stability-first).
  Possible on interpreter-dominated hot loops.
- Block-on-completion (§5.5(a)) forces synchronization that JSPI's
  Promise-await allows to interleave. May cost on submission-
  latency-bound workloads.
- `wgpu` crate's `pollster::block_on` on some backend serializes
  work the `webgpu` npm package parallelizes internally. Unlikely
  but possible.

**Contingency:** if standalone-slower is observed, isolate to the
above three categories at 18.10; publish the finding as the primary
bench outcome (which is itself valuable — it would motivate the
§7.6 full-async follow-up); do not gate M18 on
"standalone-must-be-faster."

---

## 6. Cross-references

- [`docs/milestone-14-plan.md`](milestone-14-plan.md) — the WebGPU
  compute path M18's host satisfies the WIT-side of.
- [`docs/milestone-15-plan.md`](milestone-15-plan.md) +
  [`milestone-15-completion.md`](milestone-15-completion.md) —
  `browser:webgpu@0.8.0` as the shared WebGPU-WIT surface M18
  hosts. §5.8 records the MD5 baselines M18.9 must reproduce
  (modulo M14.6e flake).
- [`docs/milestone-16-plan.md`](milestone-16-plan.md) +
  [`milestone-16-completion.md`](milestone-16-completion.md) — the
  wasi:nn layer M18 also transitively supports (a wasi:nn consumer
  under M18 host is a valid composition path).
- [`docs/milestone-17-plan.md`](milestone-17-plan.md) — the second
  wasi:nn satisfier plan; §1c notes `browser:webgpu@0.8.0` vendored
  inside `onnxruntime-wasm` — M18 host serves M17 too.
- [`docs/architecture.md`](architecture.md) Part II §6/§7/§20 — the
  compute-target end-game; M18 adds a **second host** for the
  Layer-1 `browser:webgpu` surface, orthogonal to the Layer-2/3
  wasi:nn stack M16/M17 build.
- [ADR-0004 — host:compute layered targets](adr/0004-host-compute-targets.md)
  — the wager M14/M15 settled; M18 doesn't touch the layered-targets
  model, only adds a second host under Layer-1.
- [`docs/perf-ort-vs-tvm.md`](perf-ort-vs-tvm.md) — the perf table
  M18.10 extends with the standalone-vs-Node+JSPI rows. Framing
  question: what does JSPI cost us on the browser lane? M18's
  measurement is the answer.
- [`web/src/runtime/webgpu-host-impl.js`](../web/src/runtime/webgpu-host-impl.js)
  — the 1040-LoC JS satisfier that is the **reference for what a
  `browser:webgpu@0.8.0` satisfier needs to implement**. M18's
  Rust satisfier mirrors it per-method structure.
- [`wit-packages/browser-webgpu/`](../wit-packages/browser-webgpu/)
  — the vendored WIT (`browser:webgpu@0.8.0` at commit `4570a82`),
  unchanged pin M18 shares with cognition.
- **Cross-repo**:
  - [`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit)
    (`~/git/browser-wit/`) — the WIT source. M18 host repo
    location decided at 18.1: possibly *inside* this repo (§5.1
    branch B) as a reference implementation.
  - [`~/git/wgpu-wasm/`](../../wgpu-wasm/) — prior art. Rust
    satisfier atop `wgpu` crate but pins to `wasi:webgpu@0.0.1`
    (different WIT). Cross-link for handle-table pattern (18.4)
    and per-method bridging examples (18.5).
  - [`~/git/onnxruntime-wasm/`](../../onnxruntime-wasm/) — M17's
    producer-side. Imports `browser:webgpu@0.8.0`; M18 host is
    the CI/dev-lane path for ORT-wasm iteration.
- **Upstream**:
  - [`bytecodealliance/wasmtime`](https://github.com/bytecodealliance/wasmtime)
    — the wasm runtime. wasi-p2 component-model integration
    matured through 25/26/27; stable at 28+.
  - [`gfx-rs/wgpu`](https://github.com/gfx-rs/wgpu) — the Rust
    GPU crate. `wgpu-native` (the C bindings the `webgpu` npm
    package uses) is derived from the same crate.
  - [`gpuweb/gpuweb`](https://github.com/gpuweb/gpuweb) — the
    WebGPU spec `browser:webgpu@0.8.0` tracks.

---

## 7. Roadmap / follow-ups

Ordered by proximity to load-bearing paths.

### 7.1 — Adopt M18 host as CI harness for cognition + onnxruntime-
      wasm + VTK

Once M18 is stable, migrate regression tests off Node/JSPI onto
the M18 standalone host where feasible. Immediate targets:
`web/test/adopt-tvm-webgpu.test.mjs`,
`web/test/adopt-wasi-nn-tvm-webgpu.test.mjs`,
`web/test/adopt-wasi-nn-tvm-webgpu-full.test.mjs`. Each becomes
a shell script invoking the M18 binary + MD5-checking the output.

**Value:** simpler CI (no Node version pinning, no JSPI flag,
no `webgpu` npm), faster iteration (no browser start-up), same
regression coverage. Cross-consumer benefit: ORT-wasm's own
regression bench can adopt the same harness once M17 lands.

**Scope:** 1-2 weeks post-M18 stabilization. Not a milestone in
its own right; land as a series of test-migration commits.

### 7.2 — Edge deployment story: wasi:nn inference in wasmtime on
      edge/cloud with GPU acceleration

The M18 host runs anywhere wasmtime runs and there's a GPU + a
supported driver — including edge/cloud deployments (Fastly's
Compute@Edge, Fermyon Spin, Wasmer, self-hosted wasmtime servers).
A cognition-composed wasm artifact + M18 host + a cloud GPU
becomes a "portable inference server" story that wasi:nn's
host-linked backends never enabled from wasm.

**Value:** cognition's wasi-nn-vits-smoke, ORT-wasm's smoke, or
any wasi:nn consumer becomes a deployable inference target
without a browser and without a native runtime rebuild per
platform. The wasm is the artifact; the M18 host is the runtime.

**Scope:** post-M18 exploratory. Depends on GPU availability in
edge/cloud wasmtime deployments (currently limited).

### 7.3 — Retire cognition's JS satisfier if M18 host proves
      browser-viable via wasmtime.js (long-term)

If wasmtime lands robust browser support via `wasmtime.js` (or a
similar wasm-in-wasm wasmtime port), the M18 host could run inside
a browser as-is — satisfying `browser:webgpu` from the browser's
own WebGPU without JSPI, without a hand-rolled JS satisfier. That
would let cognition retire `web/src/runtime/webgpu-host-impl.js`
in favor of a single Rust host that runs everywhere.

**Currently blocked on wasmtime.js maturity.** Bytecode Alliance
has explored the shape but it's not a shipping target today.
Revisit annually. Long-term consolidation opportunity if it
lands.

### 7.4 — Contribute M18 host back to bytecodealliance/wasmtime

Wasmtime's in-flight `wasi:webgpu` integration targets a
different WIT (`wasi:webgpu@0.0.1`). M18's `browser:webgpu@0.8.0`
integration is a parallel option. Post-M18, propose to wasmtime
upstream: (a) accept `browser:webgpu@0.8.0` as a first-class
alternative host, or (b) at minimum, publish M18 as an example
of a non-wasmtime-hosted-but-wasmtime-runnable WebGPU integration
they can reference.

**Value:** stops M18 being a cognition-org-only artifact; joins
the shared wasm-ecosystem story. Precedent: `wasi-nn`'s multiple
backends inside wasmtime cover this pattern for inference.

**Scope:** post-M18 activity; not a milestone. Depends on
wasmtime upstream's receptiveness.

### 7.5 — Full render-surface implementation (VTK-driven)

M18 ships the compute-slice; render/canvas/texture/sampler slice
stubs match the JS satisfier's stub set. VTK's `Rendering/WebGPU`
consumer would drive full render-surface implementation.

**Scope:** VTK-driven. Cross-consumer collaboration; if the VTK
team wants to consume M18 as their standalone host, they'd help
land the render slice. Post-M18 collaboration item.

### 7.6 — Full-async model — flip from block-on-completion (§5.5)

If a multi-tenant use case emerges (e.g. edge deployment serving
concurrent inference requests, per §7.2), the block-on-completion
async model becomes a bottleneck. Flip to wasmtime's full-async
engine + async host functions per §5.5(b).

**Scope:** driven by concrete need. Post-M18 exploratory. Would
be a scoped-up successor milestone if triggered.

### 7.7 — Adapter shim: `wasi:webgpu@0.0.1` ↔ `browser:webgpu@0.8.0`

If `~/git/wgpu-wasm/`'s consumers (or wasmtime's built-in
`wasi:webgpu` support) want the M18 host too, a small adapter
shim wasm component could translate `wasi:webgpu@0.0.1` calls
into `browser:webgpu@0.8.0` calls (or vice versa). The two WITs
cover overlapping GPU surfaces; a mechanical mapping exists
though details would need working through.

**Scope:** speculative. Land only if a concrete consumer asks.
Post-M18 candidate.

### 7.8 — Cross-org WebGPU-on-wasm evangelism

Once M18 ships, cognition + browser-wit own a **complete
cross-environment story** for `browser:webgpu@0.8.0`: browser
lane (JS satisfier), CI/edge/dev lane (M18 standalone host), and
potentially native (VTK path). Blog post, WebAssembly CG note,
Bytecode Alliance presentation. The wager — "spec-lawful
host-agnostic WebGPU-in-wasm-components is real" — is proven
end-to-end.

**Scope:** post-M18 activity. Not a milestone.

### 7.9 — Wasmos continuity: browser→server workload migration

M18's biggest downstream payoff is enabling **workload migration
across the four browser:webgpu hosts** using wasmos's continuity
primitives (`wit-packages/wasmos-continuity/` + `~/git/wasmos/`
s7/browser-delegate-e2e work). Because the wasm-component is
byte-identical across all four hosts (navigator.gpu, webgpu npm,
M18 wgpu-crate, future wasmtime built-in), wasmos's checkpoint /
restore protocol can suspend a workload on one host and resume it
on another — same wasm bytes, same intermediate state, no
re-composition, no re-instantiation from the consumer's POV.

Concrete scenarios this unlocks:

| Scenario | Migration direction | Value |
|---|---|---|
| Browser starts inference, user closes tab | browser → server | Job completes; result delivered async |
| Interactive edit → batch process | browser → server | Cheap draft locally, quality render server-side |
| Fallback when browser GPU insufficient | browser → server | User gets result; browser couldn't finish |
| Server hands off to user for interactive step | server → browser | Interactive step needs user-local data/GPU |
| Progressive enhancement | server → browser | Cheap first-pass server, refine client |

**What M18 needs to enable this**: the M18 wasmtime host must
participate in wasmos's continuity protocol — accept a restored
state as its instantiation input, not just a fresh wasm module.
This is either a sub-task added late in M18 execution (18.11b?)
or the first task of a post-M18 milestone.

**What's already correct across the stack**: the M15 WIT choice
guarantees byte-identical wasm; the M15.7d/f/g and M16.9.1/3
wasm-cm fixes ensure cross-component resource-crossing is stable
under continuity; cognition's wasi:nn satisfiers are stateless
from the consumer POV (session::load + compute are self-contained,
so re-loading against a different host on resume is safe). GPU
state itself is device-local (Metal buffer ≠ Vulkan buffer), but
compute intent — the wasi:nn `graph` resource + input tensors —
is portable.

**Scope:** dependent on wasmos-continuity reaching a stable
protocol. Likely a M19+ milestone. Recording here so the M18
design keeps the migration story in view.

---

## 8. Reference

- [`docs/architecture.md`](architecture.md) Part I §11 — the
  semantic-abstraction invariant M18 preserves (same WIT surface
  across two hosts, consumers unaffected).
- [`docs/architecture.md`](architecture.md) Part II §6/§7/§20 — the
  compute-target end-game.
- [`docs/milestone-14-plan.md`](milestone-14-plan.md) — the WebGPU
  compute path.
- [`docs/milestone-15-plan.md`](milestone-15-plan.md) — the WIT-
  rehoming M18 rides atop.
- [`docs/milestone-15-completion.md`](milestone-15-completion.md) —
  the MD5 baselines M18.9 must reproduce (modulo M14.6e).
- [`docs/milestone-17-plan.md`](milestone-17-plan.md) — the sibling
  wasi:nn satisfier; §1c notes ORT-wasm imports the same
  `browser:webgpu@0.8.0` M18 hosts.
- [`docs/perf-ort-vs-tvm.md`](perf-ort-vs-tvm.md) — the perf table
  M18.10 extends with the standalone-vs-Node+JSPI rows.
- [`web/src/runtime/webgpu-host-impl.js`](../web/src/runtime/webgpu-host-impl.js)
  — the JS satisfier reference (1040 LoC).
- [`wit-packages/browser-webgpu/`](../wit-packages/browser-webgpu/)
  — the vendored WIT, unchanged pin.
- [`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit)
  — the WIT source (commit `4570a82`).
- [`~/git/wgpu-wasm/`](../../wgpu-wasm/) — prior art at a different
  WIT.
- [`~/git/onnxruntime-wasm/`](../../onnxruntime-wasm/) — M17's
  producer-side, also a M18-host consumer.
- [`bytecodealliance/wasmtime`](https://github.com/bytecodealliance/wasmtime)
  — the wasm runtime.
- [`gfx-rs/wgpu`](https://github.com/gfx-rs/wgpu) — the Rust GPU
  crate.
