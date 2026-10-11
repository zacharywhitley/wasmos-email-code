# executorch-adopt-xnnpack warm-vs-cold — blocked by peer tree constraint

**Status:** blocked 2026-08-25. Same warm-vs-cold pattern as #5
(`tvm-mobilenet-webgpu-adopt`) would apply, but the guest runner lives
in peer's tree and cannot be touched per `~/.claude/projects/-Users-
zacharywhitley-git-cognition/memory/`.

## The gap

`scripts/bench-runtime-executorch-xnnpack.sh` dispatches
`web/test/executorch-adopt-xnnpack.headless.mjs`, which drives
`web/public/runtime/executorch-adopt-xnnpack.wasm`. That composed
component is built by `scripts/compose-executorch-xnnpack-smoke.sh`
from `~/git/executorch-wasm/examples/smoke-wasi-sdk-xnnpack/build/
smoke.wasm` — **peer's tree**.

The row's aggregator numbers (75.7ms median, 73.5ms min vs
`executorch` native at 9.5ms = ~8x overhead) reflect boot + first-
inference cost every iteration, not per-compute cost.

Applying the #5 pattern (loop inside main() reading INFLECT_INNER_
RUNS + per-iter clock_gettime) would drop the visible number
dramatically — but that surgery lives in peer's C++ smoke runner at
`~/git/executorch-wasm/examples/smoke-wasi-sdk-xnnpack/runner.cpp`,
which memory says READ ONLY.

## Concrete unblock

Peer edits `~/git/executorch-wasm/examples/smoke-wasi-sdk-xnnpack/
runner.cpp` to mirror the pattern landed in cognition's TVM adopt
runner (commit `d66201d`):

1. Read `INFLECT_INNER_RUNS` from `getenv()` at start of main().
2. Move Module load + tensor construction OUTSIDE the loop.
3. Loop N times: forward → argmax → print `SMOKE OK: … warm=0/1
   inference_ms=<f>` with per-iter timing via `clock_gettime(CLOCK_
   MONOTONIC)`.
4. Rebuild peer's smoke via `run-smoke-xnnpack.sh` (which cognition's
   compose recipe picks up automatically).

Then cognition's side needs one commit:

- Update `web/test/executorch-adopt-xnnpack.headless.mjs` and
  `scripts/bench-runtime-executorch-xnnpack.sh` to mirror the TVM
  adopt driver + harness. Model on `web/test/tvm-mobilenet-webgpu-
  adopt.headless.mjs` and `scripts/bench-runtime-tvm-mobilenet-
  webgpu.sh`.

Also needs `web/src/runtime/speech.js`'s `_ENV_ALLOWLIST_PREFIXES` to
include `'INFLECT_'` — already landed in commit `d66201d`.

## Expected outcome

Native `executorch` row is 9.5ms warm-median. Adopt-mode with the
same runner-side loop should land at roughly `~10-15ms warm-median`
(matching or slightly slower than native, per the pattern that the
TVM adopt now beats its direct wasm loader once measured as pure
inference). `cold_inference_ms` would be somewhere in the 60-80ms
range (boot + first XNNPACK kernel compile).

## Cross-references

- Commit `d66201d` — TVM adopt sibling pattern.
- `docs/wasi-p2-filesystem-stat-at-gap.md` — sibling "peer edit
  needed" doc.
- `docs/upstream/executorch-patch-stack-rebase.md` — peer-side
  ExecuTorch work.
