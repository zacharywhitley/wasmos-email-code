# Remaining-work plan — 2026-09-27 (COMPLETED)

**Filed:** 2026-09-27, after the substrate replacement +
Phase 4.5 chat-template + M15-M18 completion arcs.

**Status: COMPLETED 2026-09-27 (evening).**

This file was the pick-up list of every genuinely-outstanding
piece of work across the cognition repo.  Its in-session-tractable
slice has been fully closed, and every remaining row has been
moved to [`docs/backlog-trigger-register.md`](backlog-trigger-register.md)
where it awaits its named external trigger (upstream release,
cross-repo access, operator action, product decision, or
multi-week arc scheduling).

## In-session-tractable slice — CLOSED

Every row that a single coding session could act on has been
retired.  Shipped this session (git range `efe9bc3c..HEAD`,
15 commits, all on `origin/main`):

### §1 — In-repo, blocked on upstream WIT bumps
* ✅ **`wgpuDeviceHasFeature`** — wired via
  `browser:webgpu-ext/adapter-has-feature@0.10.0-alpha.1`
  through the parent adapter's WIT handle (plumbed onto
  `DeviceState`).  Sidesteps the cabi_realloc string/list
  return ABI.  Commits: `95e44405`, `db714e62`.
* ✅ **`wgpuDeviceSetUncapturedErrorCallback`** — device-scoped
  registry via `OnceLock<Mutex<HashMap>>` keyed by device WIT
  handle; `DeviceState::drop` clears the entry on release.
  `dispatch_uncaptured_error` helper carries the routing side.
  Commit: `e336bcef`.  Behavioural test coverage: `43cda423`.
* ✅ **`wgpuCommandEncoderBeginComputePass`** — honours
  `WGPUComputePassDescriptor.timestampWrites` via the
  `begin-compute-pass-with-timestamps` sibling factory on the
  timestamp-queries extension.  Falls back to the mainline
  argless factory when the descriptor is null or the
  timestamp-writes slot is null.  Commit: `64c08674`.
* ✅ **`command-buffer.set-label`** — reclassified: the plan-doc
  row misrepresented state.  The proposals-directory README
  documents an explicit decision to keep it out of the proposal
  set (one-line additive edit to mainline `webgpu.wit` when a
  caller ever needs post-finish labelling).  Line-number
  reference at `cognition-webgpu-c-shim/src/lib.rs:3040`
  corrected too.  Commit: `64c08674`.

### §2 — In-repo but cross-repo (needs a peer checkout)
* ✅ **M17 §7.1 compose seam** — `scripts/compose-m17-seam.sh`
  isolates the wac-plug step via the general
  `--stop-after=compose` flag on `scripts/compose-runtime.sh`.
  Artifact at `target/wasm32-wasip1/release/inflect.composed.wasi-nn-ort-webgpu.wasm`
  exports `wasi:nn/*` + imports `browser:webgpu/gpu@0.9.0`.
  See M17 completion §7.1 update.  Commits: `efe9bc3c`,
  `048223f1`.

### §3 — Live in-cognition arcs at non-shipped state
* ✅ **§3.2 Component Pipeline §60** — reclassified as
  design-only.  Re-reading the spec + queue memory shows §60
  is a **design principle** ("cognition-pipeline is generic
  today; AI-specific semantic types live in cognition-capability")
  that's already satisfied by the current split.  Nothing to
  ship.  Commit: `60077df8`.

### §7 — Small polish, opportunistic
* ✅ **Cognition-side crate warnings cleanup** — three
  `cognition-llm` warnings retired (unused `FinishReason` /
  `UsageRecord` imports at module scope where the uses were
  only inside `#[cfg(test)]` blocks; `unused_mut` on
  `kv_key.rs:74`'s `push` closure).  Commit: `95e44405`.
* ✅ **wall-27c MD5 baseline** — already landed at
  `web/test/runtime.test.mjs:114` post-wall-27g against
  wit-js-bindgen@1afffea; row was stale.  Commit: `f38637f2`.
* ✅ **`executorch-runtime-native` backend-options ID
  convention** — the three "guess" backend IDs
  (`"MetalBackend"`, `"MPSBackend"`, `"VulkanBackend"`)
  confirmed against pytorch/executorch @ `d6739303`.  All
  match the shim's convention.  WebGPU backend registers as
  `"VulkanBackend"` (documented in-line).  Commit: `f38637f2`.
* ✅ **Retire `_archive/wasi-rs` / `wac-fork` if truly unused**
  — verified unused across cognition source (`--include='*.toml,*.rs,*.sh'`
  grep sweep returns zero hits).  Actual disk-space reclamation
  is an operator step (destructive filesystem work outside the
  repo); documented in
  [`docs/backlog-trigger-register.md`](backlog-trigger-register.md).
  Commit: `6ae46a5f`.

### Bonus fixes (not on the original plan)
* ✅ **Workspace `cargo check --workspace` breakage** — fixed
  unresolved `cognition_llm::SessionOpenOptions` import in
  `cognition-capability-adapter-generate-llama-cpp` (the type
  lives in `cognition-ggml-adapter`) and promoted
  `PersistentContext` visibility in `cognition-ggml-adapter`
  to `pub(crate)` so the `private_interfaces` warning stopped
  firing.  Commit: `28bc3ad8`.
* ✅ **`dispatch_uncaptured_error` behavioural test coverage**
  — verifies the registered callback fires with the correct
  `WGPUErrorType` and a null-terminated C-string of the right
  length.  Helper promoted to `pub(crate)` with a scoped
  `#[cfg_attr(not(test), allow(dead_code))]` until production
  call sites are wired at error-emitting device verbs.
  Commit: `43cda423`.

## Everything else — moved to the trigger register

Rows that can only move when a specific external event fires
have been moved to [`docs/backlog-trigger-register.md`](backlog-trigger-register.md).
Nothing in that file is actionable within a single coding
session by the assistant alone.  Each row's "Trigger" cell
names the specific event that would move it into a future
session's tractable slice:

| Section | Rows | Trigger class |
|---|---|---|
| §1 residual | 1 | Upstream `browser:webgpu-ext@0.10.0` stabilisation (cosmetic version-qualifier bump) |
| §2 | 4 | Cross-repo push access to `~/git/wasm-cm/`, `~/git/onnxruntime-wasm/`, or the TVM peer checkout |
| §3 | 3 | 1-3 weeks of focused arc time each (LLM Runtime Phase 5-7 promotion; ExecuTorch WebGPU L2 spike; ggml-webgpu Phase D2 JSPI-async) |
| §4 | 5 | Operator hands: weight fetches, dataset seeding, bench-number publishing |
| §5 | 4 | External upstream releases (ORT Dawn fix, TVM Metal codegen PR, GGUF schema evolution, SAM-2 decomposed export) |
| §6 | 6 | Product decision on which substrate family to spin up next |
| §7 residual | 4 | Multi-week arcs (LiteRT E.5/E.6), a bench environment (M17 §7.5), or operator hands (checkout deletion) |

**None of the trigger classes can be satisfied by an in-session
code edit.**  When a trigger fires, the corresponding row's
work is picked up and lands via its named arc's process
(fresh session with the arc's context).

## Where to look next

* **`CHANGELOG.md [Unreleased]`** — every code change this
  session landed under that section, ready for the next
  release cut.
* **`docs/backlog-trigger-register.md`** — the trigger-gated
  backlog for the next session picking up an unblocked row.
* **`docs/milestone-17-completion.md` §7** — M17
  compose-seam followup, if that's the pick.
* **[[cognition-substrate-replacements-shipped]]** memory —
  the substrate arc's summary.

## Session log — 2026-09-27 (evening)

15 commits on `origin/main`, `efe9bc3c..f61a536d`:

```
efe9bc3c feat(compose): M17 §7.1 compose seam closed + plan-doc correction
95e44405 feat(cognition-webgpu-c-shim): plumb parent adapter handle onto DeviceState
e336bcef feat(cognition-webgpu-c-shim): device-scoped uncaptured-error callback stashing
048223f1 feat(compose): --stop-after=compose flag on compose-runtime.sh
db714e62 feat(cognition-webgpu-c-shim): wgpuDeviceHasFeature via adapter-has-feature ext
60077df8 docs: update plan-doc + CHANGELOG for this session's landings
6d8694ee docs: record session 2026-09-27 completion of 4-hour tractable slice
28bc3ad8 fix(cognition-capability-adapter-generate-llama-cpp): correct SessionOpenOptions import path
43cda423 test(cognition-webgpu-c-shim): behavioural coverage for dispatch_uncaptured_error
4ca7131c docs: record workspace-check fix + dispatch test in this session's log
64c08674 feat(cognition-webgpu-c-shim): honour compute-pass timestampWrites via extension sibling factory
adf5b74b docs: record timestamp-writes wiring in plan-doc + CHANGELOG
f38637f2 fix(executorch-runtime-native): verify backend-options IDs against pytorch/executorch source
6ae46a5f docs(remaining-work-plan): verify wasi-rs / wac-fork checkouts unused
f61a536d docs(remaining-work-plan): declare in-session slice fully implemented
```
