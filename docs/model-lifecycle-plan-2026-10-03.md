# Model lifecycle as a first-class concern — plan 2026-10-03

## Status (updated 2026-10-03)

| Phase | State | Commit |
|---|---|---|
| 0 — time-to-first-inference metrics | ✓ shipped | 92193d24 |
| 1 — ref-based `cognition.load(ref)` facade | ✓ shipped (embed / ner / detect / **segment** wired) | 92193d24, e8ad90d4 |
| 2.a — Pool state (remote/cached/materialized/device-resident/warm) | ✓ shipped (ORT collapses levels) | 3588222b |
| 2.b — OPFS staging for speech | ✓ **shipped** — 117-file espeak-ng-data + inflect-nano auto-stage into real OPFS; end-to-end TTS through the Wit path | 0bcc14d3 |
| 3 — Pressure response + LRU eviction | ✓ shipped (soft cap + storage estimate) | 3588222b |
| 3.b — GPUDevice.lost + navigator.deviceMemory | ✓ shipped (idempotent gpu-lost watcher + adaptive pool cap) | edd7e002 |
| 3.c — Prewarming (`cognition.hint` / `preload`) | ✓ shipped (fire-and-forget hint + tab-select auto-prewarm) | this pass |
| 4 — Benchmark panel | ✓ shipped (cold/cache-hit/steady matrix + CSV) | 3588222b |

Pilot panels on the new API: `EmbedMinilmRuntimePanel.jsx`, `DetectRuntimePanel.jsx`,
`SegmentRuntimePanel.jsx`, `SpeechWitRuntimePanel.jsx` (all route through
`cognition.load(ref)` with the metrics readout inline).

### Remaining scaffolds (follow-up sessions)

* **OCR** — composed artifact at `web/public/runtime/ocr.wit-composed.wasm`
  needs @0.2.12 migration of `text-detect-component` + `trocr-recognize-component`
  (same recipe GLiNER needed in `b227e8e`-adjacent commits).  Also needs a
  text-detection model (CRAFT) + TrOCR encoder/decoder refs added to
  `REF_REGISTRY`.  Panel UX scaffold already in place.
* **Classify** — browser-side LiteRT backend (`host:litert-runtime`) is
  currently trap-stubbed.  Full migration requires wiring LiteRT WebGPU
  bindings into `_bindgen-shared.js` (sibling of `makeOnnxImpls`).
  Separate from the lifecycle plan.

## Thesis

> Browser AI is unnecessarily slow because applications are forced to repeatedly expose and pay model-lifecycle costs that should be infrastructure concerns.

Three costs, only one of which cognition currently makes easy:

| Stage | Current | Target |
|---|---|---|
| **Acquisition** (remote → cached) | xet-model-fetch, OPFS-backed | unchanged, well-covered |
| **Materialization** (cached → runnable session) | ad-hoc per-panel (`warmupSession(bytes)`, SHA-keyed cache in `onnx-runtime-impl.js`) | first-class, cross-capability |
| **Inference** | fast once materialized | fast *and* observably attributed |

The hierarchy below is the lifecycle contract to design toward:

```
REMOTE ─ CACHED ─ MATERIALIZED ─ DEVICE_RESIDENT ─ WARM
          ↑ xet            ↑ parse/alloc    ↑ GPU upload    ↑ allocator/
                                           + shader compile   graph-capture
                                                              (ORT: collapses
                                                               with DEVICE_RESIDENT)
```

## Current state (what's there, what's missing)

- Acquisition is solid: `web/src/runtime/xet-model-fetch.js` handles tree listing, HTTP→OPFS fetch, SHA-256 digest cache, cross-origin reuse via content addressing.
- Materialization is *implicit*: `warmupSession(bytes)` in `onnx-runtime-impl.js` builds an `ort.InferenceSession`, keys it by `contentFingerprint(bytes)`, and the composed guest's `host:onnx-runtime#session.load(bytes)` short-circuits to the pre-warmed instance when the same bytes land again. Works but undocumented and unobservable.
- Device-residence is backend-coupled and opaque. For `onnxruntime-web` on WebGPU, "device-resident" and "warm" collapse into the `InferenceSession` object. For TVM/ExecuTorch (future), they're distinct — graph-capture handles, allocator slabs, compiled shaders.
- No metrics. We cannot answer: "how much of the 8 s was fetch vs materialize vs infer?"
- Facade shape pushes materialization onto the caller: `cognition.detect({onnxBytes, labelsBytes})` means every panel implements fetch+configure manually.

## Phases

### Phase 0 — Time-to-first-inference instrumentation (prerequisite)

Smallest first move. Everything downstream is easier if we can SEE the cost structure.

- `web/src/runtime/metrics.js` — a lightweight timer surface emitting named spans:
  `acquire.remote`, `acquire.cache-hit`, `materialize.parse`, `materialize.session-build`, `prepare.device`, `infer.first`, `infer.steady`.
- Hook sites: `xet-model-fetch`, `warmupSession`, `makeOnnxImpls['[static]session.load']`, each capability's first `infer` call.
- `cognition.metrics.lastRun()` returns the span tree.
- Each new panel grows a `metrics` readout box; existing panels get it later.
- CSV export for benchmarks.

**Cost**: ~1 day. **Value**: unblocks everything.

### Phase 1 — Ref-based facade (model-first API)

Transform the facade's shape so panels are one line.

Before:
```js
const bytes = await fetchModelViaXet({namespace, repo, revision, artifacts});
await warmupSession(bytes.onnx);
const svc = await getDetectService();
await svc.configure({onnxBytes: bytes.onnx, labelsBytes});
const dets = await svc.detect({imageBytes, imageFormat, options});
```

After:
```js
const detector = await cognition.load('salim4n/yolov8n-detect-onnx');
const dets = await detector.detect(imageBytes, 'png', options);
```

Design:
- `cognition.load(ref: string | ModelRef)` → `Model` handle.
- Capability dispatched from the model's manifest (`task` field in HF `config.json`, or an explicit `capability` passed as a second arg).
- `Model` holds: ref, manifest, materialized session handle, residency state.
- Panels keep local-upload path by also accepting raw bytes: `cognition.load({bytes, task})`.

Pilot order (easiest → hardest):
1. **embed** — 3 refs (`e5-small-v2`, `nomic-embed-text-v1.5`, `all-MiniLM-L6-v2`) collapse into one factory.
2. **detect** — 1 ref, but introduces artifact-service seam + labels sidecar.
3. **ner (gliner)** — ref + tokenizer.json dependency.
4. **ocr / segment** — scaffold refs; prove the hook when guests are ready.
5. **speech** — needs OPFS staging layer (Phase 2.b overlap).

**Cost**: ~2-3 days per capability for pilot embed; cheaper after. **Value**: slim panels, obvious API, uniform entry point.

### Phase 2 — Readiness state machine

Formalize the states + per-state costs so eviction has information to work with.

- `cognition.pool` (new module) — maps `ref → ModelHandle` with explicit state:
  ```
  type State = 'remote' | 'cached' | 'materialized' | 'device-resident' | 'warm'
  ```
  Each `Model` carries its current state + a `reconstructionCostMs` estimate for each adjacent transition (populated by Phase 0 metrics).
- `pool.ensure(ref, {level: 'warm'})` — bring a model up to `warm`.
- `pool.demote(handle, 'cached')` — step down one or more levels.
- Backend-specific collapse map: ORT's `materialized === device-resident === warm` collapses to a single transition; TVM/ExecuTorch keep them distinct.
- `cognition.load()` becomes `pool.ensure(ref, {level: 'warm'})` with the handle returned.

**2.a — Pool core**: state tracking, cost model, manual transitions.
**2.b — OPFS-backed MATERIALIZED+**: the speech panel's missing piece — pre-staged bytes live in OPFS, materialization reads from there instead of in-memory. Flows into speech-wit panel becoming functional.

**Cost**: ~1 week. **Value**: enables intelligent eviction and multi-model workloads.

### Phase 3 — Pressure response + policy

- Browser signals: `navigator.deviceMemory`, `estimate.quota()`, WebGPU `GPUDevice.lost`, `OutOfMemory`.
- Eviction policy: LRU within state; prefer demotion over eviction (`WARM → DEVICE_RESIDENT → MATERIALIZED` before dropping to `CACHED`).
- Prewarming: `cognition.hint(ref)` optimistically climbs to CACHED on page load; `preload()` climbs to WARM when the user is likely to need it.
- Shared resource pools: single `GPUAdapter` across backends; allocator reuse where backend permits.

**Cost**: ~1 week. **Value**: multi-model apps stay responsive under memory pressure.

### Phase 4 — Benchmark surface

- `web/bench/time-to-first-inference/` — the 6-stage breakdown per (backend × capability × ref) matrix.
- Runs cold (`clearXetCache` first), warm-cache (fresh page load with cache hit), warm-pool (handle already materialized).
- CSV + minimal viewer page.
- Headless-Chrome runner for CI.

**Cost**: ~3-5 days. **Value**: data-driven backend defaults, regression gate.

## Ordering options

**Fast first-win (recommended)**: Phase 0 → Phase 1 pilot on embed → Phase 4 cold-vs-warm. Gets one capability on the clean API with a published benchmark showing the win in two weeks.

**Infrastructure first**: Phase 0 → Phase 2.a (pool core) → Phase 1 (which becomes thin after 2.a). Slower to visible win, cleaner final shape.

**Speech-driven**: Phase 0 → Phase 2.b (OPFS staging) → Phase 1 speech pilot. Flips the speech-wit scaffold to functional end-to-end, exposes the staging path for everything else.

## Open design questions

1. **Capability inference**: HF repos usually have a `task` field, but it's not universal. Explicit `{capability: 'ner'}` as a fallback is cheap; a manifest declared alongside the model is cleanest but requires us to own distribution.
2. **Handle identity**: `cognition.load(ref)` called twice — same `Model` object or two? Pooled by ref is the obvious answer, but complicates mutable state like per-handle configuration.
3. **WARM/DEVICE_RESIDENT collapse**: do we expose the ladder uniformly and backends mark transitions as no-ops, or hide the collapse behind each backend's own transition map? Hiding is cleaner API; exposing makes eviction policy portable.
4. **ORT WebGPU vs CPU EP**: EP choice is itself a materialization decision with its own cost profile. Does the ladder branch, or does the handle carry an EP constraint and the pool resolve a single path?
5. **Metabolix integration**: the broader "search optimal transition policy under constraints" problem could live in Metabolix, with cognition exposing cost + constraint telemetry. In-scope for Phase 3 or deferred.

## What this plan does NOT include

- Replacing xet-model-fetch (works, is scoped right).
- Backend-specific optimization (ORT fork work, WebGPU graph capture) — orthogonal.
- Model-authoring: this plan is strictly about consumption lifecycle.
- Vela / web-vela custom-element surface — picks up Phase 1 shape when it's stable.
