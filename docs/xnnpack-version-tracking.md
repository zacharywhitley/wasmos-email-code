# XNNPACK version pins across engines

**Status:** initial snapshot 2026-08-25.

XNNPACK ships as a submodule / CMake FetchContent dependency in each
engine that uses it. Each engine's upstream (Google for LiteRT, Meta
for ExecuTorch, upcoming for ORT) pins XNNPACK to a specific commit
based on their own testing cadence. This doc tracks the current pins
so version drift is visible.

## Rationale for tracking (not consolidating)

Consolidating to a single XNNPACK is tempting but has real friction:

- **Different APIs:** LiteRT calls `TfLiteXNNPackDelegateCreate`
  (TFLite delegate); ExecuTorch calls XNNPACK's subgraph API
  (deserializes an AoT-partitioned blob). Same LIBRARY, different
  usage patterns.
- **Version pin drift:** each engine pins a commit that they've
  tested. Bumping one may break the other. Consolidating means
  owning the version bump cadence ourselves.
- **Wasm static-linking model:** each composed .wasm is its own
  linear memory + own symbols. Two composed .wasms with XNNPACK
  = two XNNPACK copies REGARDLESS of source organization.
  Consolidation only saves disk/build time, not runtime footprint.
- **Additional wasm binary size** from N XNNPACK copies is dwarfed
  by model bytes (per user 2026-08-25) — not a shipping concern.

Tracking lets us catch when the drift is wild (e.g., 2 years apart)
vs nominal (a few weeks).

## Current pins (2026-08-25)

| Engine                            | XNNPACK pin (SHA)                             | Source of truth                                                          |
|-----------------------------------|-----------------------------------------------|--------------------------------------------------------------------------|
| ExecuTorch (peer's ~/git/executorch, 2026-08-06) | `1adaa7c709d4839d29e1f219cb962b01c9e6a905`    | `backends/xnnpack/third-party/XNNPACK` submodule                          |
| ExecuTorch (fresh clone at pytorch/executorch HEAD, 2026-08-25) | `92a7ad501b9516f9fecae119e0146dd1f58e54c1`    | same submodule at pytorch/executorch HEAD                                 |
| LiteRT (~/git/LiteRT)             | `8388bd78690515166d59f1b28e593a455a41d580`    | `tflite/tools/cmake/modules/xnnpack.cmake` FetchContent `GIT_TAG`         |
| ORT (~/git/onnxruntime-wasm)      | none — XNNPACK EP not currently enabled       | `onnxruntime_USE_XNNPACK=OFF` by default in ORT's CMakeLists              |

## Drift observations

- **ExecuTorch stale vs HEAD:** peer's checkout is 2.5 weeks behind
  and pins an XNNPACK that's likely months apart from HEAD's pin.
- **ExecuTorch vs LiteRT:** three totally different SHAs. Look up
  dates upstream (`git log 1adaa7c709 -1`, etc.) if the drift matters
  for a specific investigation.
- **ORT:** doesn't use XNNPACK today. Adding it (see #x follow-up
  in inventory) would produce a fourth pin to track.

## When drift matters

- **Version-specific bug**: if we hit a bug in XNNPACK path X that
  was fixed at commit Y, ExecuTorch might have it fixed while LiteRT
  doesn't (or vice versa). Cross-reference the pin dates against the
  fix commit.
- **Feature availability**: if a new XNNPACK feature (say, new op
  kernel or ARM CPU variant) lands after LiteRT's pin, LiteRT won't
  benefit until Google bumps.
- **Wasm-specific patches**: XNNPACK's wasm support has been
  evolving. Older pins may lack recent wasm-related fixes.

## Refresh cadence

Re-run the pin check whenever:
- We add a new XNNPACK-using engine to the aggregator (e.g., landing
  ORT XNNPACK EP).
- A specific engine is upgraded (peer rebases ~/git/executorch/,
  peer's ~/git/LiteRT/ is bumped).
- We hit an XNNPACK-related bug and need to check whether it's fixed
  in a specific pin.

## Cross-references

- `docs/litert-adopt-warm-perf.md` — the XNNPACK enablement discovery
  that motivated this doc.
- Aggregator rows using XNNPACK today: `litert` (native, XNNPACK),
  `litert-adopt-xnnpack` (adopt-mode, XNNPACK via env allowlist),
  `executorch` (native, XNNPACK), `executorch-adopt-xnnpack` (adopt-
  mode, XNNPACK).
