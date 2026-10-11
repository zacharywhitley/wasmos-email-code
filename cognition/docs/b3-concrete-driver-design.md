# B.3 concrete driver — design + wire-through

Roadmap v4 Track B.3 target: a `HandTracker` implementation
that actually feeds frames through the §18 palm-detect →
landmark composed pipeline, producing real `LandmarkList`
outputs.

The **shape** shipped in
`crates/cognition/examples/hand_tracker_via_typed_plan.rs`
holds the `TypedPlan` from
`cognition_hand_landmark_demo::build_hand_landmark_typed_plan`
and returns an empty per-frame `LandmarkList` stream.  This
doc describes the concrete driver that evolves that example
in place once the wasm components + weights + host wiring
land.

## Components (all live as of 2026-09-17)

Eight wasm components — one per §18 pipeline node —
exporting the shared `tegmentum:cognition-vision/*@1.0.0`
task interfaces so `build_hand_landmark_typed_plan()`
composes them directly:

| Node                | Component crate                       | Export                                                    | Size    |
|:--------------------|:--------------------------------------|:----------------------------------------------------------|:--------|
| `palm-detect`       | `palm-detect-component`               | `tegmentum:cognition-vision/detect@1.0.0`                 | 105 KB  |
| `landmarks-model`   | `landmarks-model-component`           | `tegmentum:cognition-vision/landmarks@1.0.0`              | 104 KB  |
| `nms`               | `nms-component`                       | `tegmentum:cognition-vision/nms@1.0.0`                    | 77 KB   |
| `roi-extract`       | `roi-extract-component`               | `tegmentum:cognition-vision/roi-extract@1.0.0`            | 69 KB   |
| `resize-normalize`  | `resize-normalize-component`          | `tegmentum:cognition-vision/resize-normalize@1.0.0`       | 67 KB   |
| `landmarks-decode`  | `landmarks-decode-component`          | `tegmentum:cognition-vision/landmarks-decode@1.0.0`       | 15 KB   |
| `coord-map`         | `coord-map-component`                 | `tegmentum:cognition-vision/coord-map@1.0.0`              | 15 KB   |
| `tracker`           | `tracker-component`                   | `tegmentum:cognition-vision/tracker@1.0.0`                | 15 KB   |

Each builds cleanly via `cargo component build --target
wasm32-wasip2` and validates under `wasm-tools validate`.
The two ML components (`palm-detect-component`,
`landmarks-model-component`) import `wasi:nn/*@0.2.0-rc-2024-10-28`
+ `wasi:filesystem/*@0.2.3` for weight loading; the six
non-ML components import only wasi:cli/io shim primitives.

Source + sink are handled by the driver harness rather than
being wasm components — the source lives in the driver's
`drive_to_completion` supplier closure, and the sink collects
each round's terminal `landmark-list` off the pipeline's
outbound channel.

## Wire-through

`HandTracker::track(frames, model, max_hands, min_score) →
LandmarkStream` becomes:

1. **Compose the plan.** For each ML node, wire its
   `wasi:nn/*` import against a chosen satisfier component
   (`wasi-nn-litert-component`, `wasi-nn-ort-component`,
   `wasi-nn-executorch-component`, or `wasi-nn-tvm-component`)
   via `wasmos_compose::compose`.  For each non-ML node, no
   satisfier is needed (imports are pure wasi:*).  Compose the
   full §18 graph — 8 real components + the driver-inline
   source/sink — into `dist/hand-landmark.via-<lane>.composed.wasm`.
2. **Prepare the pipeline.** `cognition_pipeline_runtime::
   prepare(&plan, &sources, |node_id| ExecutionContext::default())`
   turns the composed component into a `PreparedPipeline`
   under a `wasmos_runtime_api::Runtime`.  Every node's
   Instance sits in `PreparedPipeline::instances`.
3. **Build channel buffers.**
   `NodeBuffers::from_channel_buffers(&mut ChannelBuffers::from_prepared(...))`
   distributes the per-edge sender + receiver halves.
4. **Feed source frames.** The `source_supplier` closure
   passed to `drive_to_completion` peels one `Image` at a
   time off the caller-supplied `Vec<Image>`.  Source node
   id is `nodes::SOURCE`.
5. **Drive the pipeline.**
   `drive_to_completion(&plan, &prepared, &buffers, &exports,
   source_supplier)` runs topological rounds:
   - Each source node with frames left pushes its next frame
     through its export.
   - Each non-source node whose first input channel is
     non-empty invokes its export.
   - Loop until every source is exhausted and no non-source
     made progress.
6. **Collect per-frame outputs.** The sink node
   (`nodes::SINK`) pushes its `LandmarkList` payload onto the
   returned stream after each round.  `LandmarkStream` is
   built via `tokio_stream::wrappers::ReceiverStream` around
   the sink's receiver half.

## Runtime host wiring

The host running the composed §18 binary needs to satisfy
its outer imports.  Mirrors the pattern
`text-generation-runner::host::ComposedGuestHost` establishes
for the LLM-engine slot:

```rust
let mut linker: Linker<HostState> = Linker::new(&engine);
// wasmos's full linker surface + wasi:preview2.
wasmos_runtime::add_all_to_linker(&mut linker, |s| &mut s.wasmos)?;
wasmtime_wasi::p2::add_to_linker_async::<HostState>(&mut linker)?;
// wasi:nn — chosen at compose time by the satisfier, so
// the host only needs to satisfy its NATIVE-side host
// binding (host:{litert,ort,executorch,tvm}-runtime), which
// wasi-nn-native-host already wires.
wasi_nn_native_host::add_all_wasi_nn_primitives(&mut linker)?;
```

The `wasi_nn_native_host::add_all_wasi_nn_primitives`
helper registers `host:litert-runtime`, `host:ort-runtime`,
`host:executorch-runtime`, and `host:tvm-runtime` on the
linker — the satisfier component picks the lane at compose
time; the linker registers all four so any of them works.

## Blockers preventing "make it real"

1. **Model weights staging — RESOLVED 2026-09-18.**
   `cognition-models/hand-landmark/` now ships with a
   `fetch.sh` that pulls the MediaPipe palm_detection_full +
   hand_landmark_full TFLite files from Google's public
   MediaPipe asset bucket into `palm-detect.tflite` +
   `landmarks-model.tflite` at the directory root.  The
   files are `.gitignore`-d — the directory is a staging
   spec, not a redistribution.  MediaPipe's own license
   terms apply.
2. **Composition risk — CLEARED as of 2026-09-18.**  Probed
   by running
   `scripts/compose-image-classify-litert-native-plan.sh` and
   `scripts/compose-image-classify-executorch-native-plan.sh`
   (both routing through `plan_compose_pair` → cognitionc
   submit-plan → `wasmos_compose::compose`).  Both composed
   cleanly and passed `wasm-tools validate` — the wasi:nn
   type graph is NOT a slice-2b trigger, and the recently
   fixed `kind_counters` gap in `wasmos-compose` pass-4
   (b8379f41) is exactly what covers this shape.  B.3's
   compositional path is unblocked; only weights (blocker 1)
   remain.  The unrelated slice-2b bug still blocks
   `openai-remote-llm-runtime-component`, but that lives on a
   different code path in pass-4 (reencoded outer imports),
   not the outer-instance emit path B.3 exercises.
3. **`hand_tracker_via_typed_plan.rs` still stubs the two
   ML stages.**  Weights + composed guests are staged
   (see 1 + 2 above); the remaining work is the host-side
   wire-up.  For each ML stage:

   - `scripts/compose-hand-landmark-palm-detect-litert-native.sh`
     produces `dist/hand-landmark-palm-detect-litert-native-composed.wasm`
     (palm-detect-component + wasi-nn-litert-component;
     imports wasi:*, host:litert-runtime, wasmos:image,
     tegmentum:cognition-vision/types).
   - `scripts/compose-hand-landmark-landmarks-model-litert-native.sh`
     produces the sibling landmarks-model composed guest.

   Both compose cleanly via wasmos-compose (proven post
   189169b9 slice-2b fix + wasi:nn probe green on the
   sibling image-classify lanes).  The next slice writes a
   `HandTrackerConcreteDriver` that:

   - Hosts each composed guest via wasmtime + `wasi-nn-native-host`
     (which registers `host:litert-runtime` on the linker).
   - Preopens `cognition-models/hand-landmark/` on the
     guest's wasi:filesystem so the components find their
     TFLite files at the fixed names.
   - Replaces `stub_palm_detect` + `stub_landmarks_model`
     with `call_detect` / `call_landmarks` methods invoking
     the composed guests' exports.
   - Keeps the six pure-Rust runtime stages in place (they
     already run against `cognition-hand-landmark-runtime`
     directly, no wasm hop needed).

   That leaves a single-Rust-file wire-up in a follow-on
   session (~200 LoC, structural sibling of
   `text-generation-runner::host::ComposedGuestHost`).

   **Environment block: wsvm-clang PATH leak.**  Verified
   2026-09-18: `cargo build -p wasi-nn-native-host
   --no-default-features --release` fails at link with
   `ld: library 'clang_rt.osx' not found`.  This is the
   pre-existing environment issue documented in the
   `standing_verification_status_2026_09_14` memory.  Any
   concrete-driver wire-up that pulls in `wasi-nn-native-host`
   (needed for `host:litert-runtime`) hits this same link
   failure until the PATH leak is resolved on this Mac.
   Non-Mac / CI environments should work.

## What's shipped that unblocks this

- **Verb surface** (A.2.6): `HandTracker` trait; caller-
  supplied driver.  Once the concrete driver is written,
  callers plug it in via `.backend(Arc::new(concrete_driver))`.
- **Foundation substrate** (B.0): TypedPlan carries the §18
  composition + side-tables; every layer accepts TypedPlan.
- **Runtime scheduler** (B.1): `drive_to_completion` runs
  topological rounds against a `PreparedPipeline`.
- **Composition record** (in-tree):
  `build_hand_landmark_typed_plan()` produces the §18 TypedPlan.
- **Xyflow emit** (B.4): once the pipeline runs, VelaFlow
  renders it live via `TypedPlan::to_xyflow_json()`.
- **All eight §18 wasm components** (2026-09-17): see the
  table above.  Every node has a real component; the
  compose harness (blocked on slice-2b) is what remains to
  wire them end-to-end.
- **Compose pattern** (LLM side reference):
  `text-generation-runner::compose_llm_stack` +
  `ComposedGuestHost` show the compose-then-host recipe for
  the exact framework path (wasmos_compose::compose +
  wasmos_runtime + wasmtime bindgen).  The §18 driver is a
  larger graph but structurally the same shape.

The concrete driver is a **wiring** slice on top of already-
shipped substrate.  As of 2026-09-18 the only remaining
blocker is weight staging (blocker 1); the composition
risk that was blocker 2 was empirically cleared by direct
probe once `wasmos-compose` b8379f41 landed.  Once
`cognition-models/hand-landmark/` has the MediaPipe TFLite
bundle staged, B.3 is a pure cognition-side wiring job.
