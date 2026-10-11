# TVM sidecar bundle strategy

Resolves the M9 completion §5 followup #6 question: where should compiled TVM `.so` bundles live?

## Context

`crates/inflect-tvm-kernel/scripts/tvm_compile.py` produces a directory of `{encoder.so, decoder.so, config.json, graph-io.json, compile-info.json, tune-info.json, .tune-cache/}`. A bundle is ~17 MB untuned, ~30 MB with tune cache retained. The `.so` files are per-target — `arm64-apple-darwin` today, x86_64/Linux would be separate bundles. Bundles change when the source ONNX changes, when the tune database changes, or when the pinned TVM version bumps. Untuned decoder is 55 s per invoke; tuned drops to 6.4 s but costs ~18 min wall to tune.

## Options

**1. Git LFS in cognition.** Track `crates/inflect-tvm-kernel/bundles/<target>/` via LFS. Pro: single-checkout ergonomics, atomic with the compile script that produced it. Con: LFS setup becomes mandatory for every contributor (breaks shallow/non-LFS clones of a Rust workspace that otherwise has no binary assets), storage bill grows per target and per tune-cache refresh, and pins cognition to a hosting provider's LFS quota.

**2. Companion location under `cognition-models/`.** Sibling directory (`~/git/cognition-models/inflect-tvm/<model>/<target>/`) discovered via `INFLECT_TVM_MODEL_DIR`, which the test harness already honours. Pro: parallels the YOLOv8n and nomic-embed layout the workspace already uses, keeps cognition's git tree lean, per-target subdirectories are natural, and matches the strategy 2 vision named in `README.md`. Con: requires promoting `cognition-models` from unpacked cache to actual git (or LFS/OCI) repo, and cross-machine consumers need an extra checkout step.

**3. On-demand regeneration.** No artifact checked in anywhere; CI installs apache-tvm and regenerates on model or TVM-version change. Pro: no artifact hosting, guarantees freshness. Con: 18-min tune wall per refresh, ~200 MB of TVM Python deps in every CI job, and any cache to avoid re-tuning re-poses the "where do the artifacts live" question this document exists to answer.

## Recommendation

Adopt option 2. Publish bundles under `cognition-models/inflect-tvm/<model>/<target>/`, keyed by TVM version + source-ONNX SHA in `compile-info.json`. Env-var discovery (`INFLECT_TVM_MODEL_DIR`) is already wired; extend it to accept `cognition-models` layout by default, mirroring `YOLOV8N_MODEL_DIR`. Regenerate manually from the compile script on TVM-pin bumps or ONNX-source changes; document the target matrix in the companion repo's README. When a second target (x86_64/Linux) is needed for CI, add the subdirectory rather than a matrix job in cognition.

Reject option 1 because LFS is a big tax on the 95% of contributors who never touch TVM. Reject option 3 because the tune wall makes it a bad fit for per-PR CI and any caching layer collapses into option 2 anyway.

Future work: when the companion repo is promoted to actual git, revisit whether `.tune-cache/` ships with the bundle (helps resume-tuning) or stays local (keeps bundle at 17 MB).
