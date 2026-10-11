# MediaPipe custom-op inventory for B.3 hand-landmark

Roadmap §4 Phase A — enumerate custom operators in the palm-
detect + hand-landmark TFLite fixtures that would need Rust
reimplementation before stock LiteRT can load them.

Referenced from [[docs/multi-session-roadmap-2026-09-22.md]] §4.

## Fixtures inspected

    ~/git/cognition-models/hand-landmark/palm-detect.tflite         (2.34 MB)
    ~/git/cognition-models/hand-landmark/landmarks-model.tflite     (5.48 MB)

Both fetched from Google's MediaPipe asset bucket
(`storage.googleapis.com/mediapipe-assets/`) — the canonical
`palm_detection_full.tflite` + `hand_landmark_full.tflite` files.

Method: `flatc -t --strict-json --no-warnings --raw-binary`
against `LiteRT/tflite/converter/schema/schema.fbs`, then
Python inspection of `operator_codes` + per-operator
`custom_options` presence.

## Inventory — palm-detect.tflite

10 operator_codes, all builtins (index 3 is the default-zero
ADD, which flatc renders as `{}` because both fields default):

| ix | builtin_code |
|----|-------------|
| 0 | CONV_2D |
| 1 | PRELU |
| 2 | DEPTHWISE_CONV_2D |
| 3 | ADD (default-zero, empty in JSON dump) |
| 4 | MAX_POOL_2D |
| 5 | PAD |
| 6 | RESIZE_BILINEAR |
| 7 | RESHAPE |
| 8 | CONCATENATION |
| 9 | DEQUANTIZE |

**Operators with `custom_options` payload: 0.**
**Custom `builtin_code=CUSTOM` entries: 0.**

## Inventory — landmarks-model.tflite

7 operator_codes, all builtins:

| ix | builtin_code |
|----|-------------|
| 0 | CONV_2D |
| 1 | DEPTHWISE_CONV_2D |
| 2 | ADD (default-zero) |
| 3 | MEAN |
| 4 | FULLY_CONNECTED |
| 5 | LOGISTIC |
| 6 | DEQUANTIZE |

**Operators with `custom_options` payload: 0.**
**Custom `builtin_code=CUSTOM` entries: 0.**

## Correction to the framework-roadmap claim

`docs/framework-roadmap.md` states (lines 60-63, 88-90):

> Remaining barrier is model-side: stock LiteRT rejects
> MediaPipe's `TFL_CustomOptions_v3` custom ops (packed
> detection decoder, hand-mesh softmax)

That description does not match the current fixtures.  Both
files use only builtin operators; neither the "packed detection
decoder" nor the "hand-mesh softmax" appears as a TFLite custom
op.  Two possible explanations:

1. **MediaPipe migrated to all-builtin models.**  Older
   `palm_detection.tflite` / `hand_landmark.tflite` versions
   (pre-2023 releases) shipped with a `TFLite_Detection_
   PostProcess` custom op for the SSD-style box decoder.  The
   current `_full.tflite` files fold that logic into the model
   graph (Reshape + Concat + explicit softmax) instead.
2. **The barrier is elsewhere.**  If the plumbing test still
   fails when these fixtures reach `TfLiteInterpreterInvoke`,
   the failure is a builtin-op version mismatch (e.g., PRELU
   version 2 not registered) or a shape / quantization edge
   case, not a custom-op rejection.

## §4 Phase A conclusion

The multi-session plan for §4 was scoped assuming a real
custom-op inventory of 2-4 ops per model.  The actual inventory
is zero.  Phase A is complete; Phases B-E (Rust
reimplementation, wire into hosts, integration test,
end-to-end verb call) are **not applicable** as originally
planned.

## §4 redirection

The framework-side B.3 code (`cognition-hand-landmark-runtime`
+ `cognition-hand-landmark-runner`) is complete per the
roadmap.  If `hand_tracker_concrete.rs` still fails to run
against these fixtures, the failure isn't custom ops — it's
downstream in the LiteRT interpretation of what appear to be
plain builtin models.

## RESOLUTION — 2026-09-22

**§4 is closed.  B.3 hand-tracker runs end-to-end** with real
MediaPipe fixtures producing 21 landmarks per frame:

    $ bash scripts/native-build.sh run --release -p cognition \
          --example hand_tracker_concrete
    concrete driver: 10 components in plan, 10 bindings
    frame 1: 21 landmarks
    frame 2: 21 landmarks
    frame 3: 21 landmarks
    streamed 3 frames through the concrete driver

**Two bugs — ~30 LOC total across two crates:**

1. **`palm-detect-component/src/lib.rs:105` +
   `landmarks-model-component/src/lib.rs:108`** — the model-
   loading path called `wasi:filesystem/types.read(len, offset)`
   ONCE and used whatever bytes came back.  Wasi's `read`
   returns AT MOST `len` bytes; short reads are legal.  The
   fix loops until the full stat.size or EOF.  A single short
   read of ~4 KB out of a 2.3 MB file was passing a truncated
   .tflite to LiteRT, whose flatbuffer header validated but
   whose body was cut off → "The model is not a valid
   Flatbuffer buffer".
2. **`palm-detect-component/src/lib.rs:71` +
   `landmarks-model-component/src/lib.rs:70`** — INPUT_NAME
   const was `"input"`; both MediaPipe models actually name
   their input tensor `"input_1"` (verified via flatc
   inspection: `[0] name='input_1' shape=[1, 192, 192, 3]` for
   palm-detect, `[0] name='input_1' shape=[1, 224, 224, 3]` for
   landmarks-model).

**No custom ops involved.** The framework-roadmap's
"TFL_CustomOptions_v3" description was wrong on the current
MediaPipe fixtures — those files use only builtin ops per the
inventory below.  The actual barriers were mundane byte-
handling bugs in the composed guest crates.

**Update to framework-roadmap.md:**  Track B.3 status should
change from "runtime blocked model-side by LiteRT rejecting
MediaPipe TFLite custom ops" to "**B.3 hand-tracker end-to-end
LIVE, 21 landmarks/frame verified 2026-09-22**".

## Historical: The actual failure — measured 2026-09-22

Running the example:

    source scripts/setup-env.sh
    bash scripts/native-build.sh run --release \
        -p cognition --example hand_tracker_concrete

Produces (partial output):

    concrete driver: 10 components in plan, 10 bindings
    ERROR: The model is not a valid Flatbuffer buffer
    palm-detect-component: graph::load: wasi:nn ErrorCode::
      InvalidEncoding: invalid LiteRT program: TfLiteModelCreate
      returned null — bytes not a valid .tflite flatbuffer
    (repeated per frame)
    frame 1: 0 landmarks
    frame 2: 0 landmarks
    frame 3: 0 landmarks
    streamed 3 frames through the concrete driver

The example COMPLETES (exit 0) — the concrete driver's plumbing
propagates the error and continues streaming empty frames.  But
inference fails at model load.

The error is NOT "custom ops rejected".  It's `TfLiteModelCreate
returned null` with "bytes not a valid flatbuffer".  Yet the
same `palm-detect.tflite` parses cleanly through the flatc-based
inventory above — so the file itself is a valid flatbuffer.

**Root cause candidates** (not diagnosed further this session):

1. **Byte truncation at the wasi:nn boundary** — the composed
   palm-detect-component reads model bytes via
   `wasi:filesystem/types.read` in chunks, then passes to
   `wasi:nn::graph.load`.  If a chunk boundary drops the last
   bytes of the file, LiteRT sees a truncated flatbuffer.
2. **Wrong file path resolution** — the component's guest
   filesystem may resolve `palm-detect.tflite` to a different
   file than the fixture (e.g., an empty placeholder or a
   different .tflite that fails).  The composed guest's
   preopen mount is per-configuration.
3. **wasi-nn LiteRT satisfier delegate wrapper** — if the
   satisfier wraps the file bytes in a different flatbuffer
   header (e.g., prepending a namespace prefix), LiteRT would
   reject.
4. **BOM or leading padding** — the .tflite fetched may have
   an unexpected 4-byte prefix that flatc tolerates but
   TfLiteModelCreate rejects.

**Recommended §4 Phase B (session-scale)**:

1. Instrument the palm-detect-component's `graph.load` handler
   to log `bytes.len()` + `bytes[0..16].hex()` before calling
   `TfLiteModelCreate`.
2. Compare against the file's on-disk size (2339846 bytes) and
   the flatbuffer magic (`b"TFL3"` typically at offset 4-7).
3. If bytes are truncated or empty: fix the read loop in the
   guest, likely a `read` chunk-boundary bug.
4. If bytes are correct but LiteRT still rejects: minimal
   TfLiteModelCreate reproduction — write a native C program
   that reads the same 2339846 bytes and calls
   TfLiteModelCreate directly.  If that succeeds, the wasi:nn
   layer is corrupting bytes in transit; if it fails, the
   LiteRT version being linked has an incompatible flatbuffer
   schema.

## Method reference

Command to reproduce the inventory:

    cd /tmp
    flatc -t --strict-json --no-warnings --raw-binary \
        ~/git/LiteRT/tflite/converter/schema/schema.fbs \
        -- ~/git/cognition-models/hand-landmark/palm-detect.tflite
    python3 -c "
    import json
    d = json.load(open('/tmp/palm-detect.json'))
    for i, oc in enumerate(d['operator_codes']):
        if oc.get('custom_code') or oc.get('builtin_code') == 'CUSTOM':
            print(f'CUSTOM at index {i}: {oc}')
    count = sum(1 for sg in d.get('subgraphs', [])
                for op in sg.get('operators', [])
                if op.get('custom_options') or op.get('custom_options_format'))
    print(f'operators with custom_options: {count}')
    "

Repeat for `landmarks-model.tflite`.
