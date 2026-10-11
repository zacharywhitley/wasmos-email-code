# Speech browser-lane retrofit — arc plan (2026-09-29)

## What's live now (as of this doc)

`inflect.runtime.wasm` is freshly composed from HEAD at
`web/public/runtime/inflect.runtime.wasm` (3.3 MB) — rebuilt in
this session to drop the pre-2026-08-05 stale artifact that
predated wasmos codec tag 28 (`TAG_LIST_U32_VIEW`).  The
composed component is healthy at parse + instantiate + call-
export entry; it fails deeper inside the ORT router path.

Committed partial progress:

  * `feat(vlm,llama panels): JSPI-optional boot + xet-fetch fixes +
    panel CSS` — landed the VLM demo work and the CSS.
  * `fix(web panels): point 5 driver URLs back at .adopt.wasm
    artifacts` — URL flips for inflect / embed / embed-e5 / gliner
    / opencv.
  * `fix(speech panel): skip @0.2.12 wasi:cli aliases for @0.2.3
    artifact` — first attempt at Speech.

Uncommitted local drift (Speech-only, to be folded into the arc's
first PR):

  * `web/src/runtime/speech.js` — flip Speech's `COMPOSED_URL`
    back to `inflect.runtime.wasm` (the fresh build) + bump
    `ORT_NUM_FUNCS` from 3 to 8 (papered-over instantiate ceiling)
    + add `voice`/`language` fields to the synthesis-options
    record encoder.
  * `web/src/SpeechRuntimePanel.jsx` — `primitivesVariant: 'v2'`
    + `skipInterfaces` for the @0.2.3 wasi:cli aliases.

Both files are pending on `main` — commit them as the first
"in-progress retrofit" checkpoint before starting real work.

## What's blocking Speech end-to-end

The stale `inflect.adopt.wasm` was frozen ~2026-08-05.  Wasmos +
cognition + ORT WIT + wasm-cm all rolled forward since then.  The
JS driver (`web/src/runtime/speech.js`) was maintained for the
frozen artifact.  Rebuilding inflect against HEAD surfaces every
step of that drift as a fresh error.  Landed so far in this
session:

  1. **URL rename** (`refactor 7f7cbe20`) — driver URL swept to
     `.runtime.wasm` but compose outputs still landed as
     `.adopt.wasm`.  Fixed by rebuilding to `.runtime.wasm`.
  2. **Codec tag 28** — wasmos added `TAG_LIST_U32_VIEW` for
     `list<u32>` fast-path.  Old inflect's wit-component shim
     didn't know it and trapped on session.run return values.
     Fixed by the rebuild.
  3. **wasi:cli version bump** — new inflect imports @0.2.12 not
     @0.2.3.  Fixed by flipping the `skipInterfaces` list in
     `SpeechRuntimePanel.jsx`.
  4. **Primitives V1 → V2** — new inflect wants 22 primitives
     slots; default was 19.  Fixed by `primitivesVariant: 'v2'`.
  5. **ORT WIT surface widened** (session gained
     `load-with-options`, `input-schemas`, `output-schemas`) —
     old router only declared 3 slots.  Papered-over with
     `ORT_NUM_FUNCS = 8`.
  6. **synthesis-options gained fields** (`voice`, `language`) —
     `synthesize()` encoder omitted them and canonicalization
     tripped on field count.  Fixed in JS.

## What's still to do

### 1. Retrofit the ORT router in `speech.js` (real work)

`makeOnnxRuntimeRouter` in `web/src/runtime/speech.js:907` only
implements slots 0-2 (`session.load`, `session.input-names`,
`session.run`).  It needs:

  * A wire-order table (like `PRIMITIVES_NAMES_V2` /
    `WEBGPU_NAMES_ORT`) — derive by running `wasm-tools objdump`
    (or `wasm-tools component wit`) against
    `inflect.runtime.wasm` and reading the canon-lower target
    order for `host:onnx-runtime/runtime@0.1.0`.
  * Dispatch arms for the new slots:
    - `session.load-with-options(model-bytes, session-options)`
      — the same as `load` plus threading
      `execution-providers` + `ep-options-json` into the JS-side
      ORT session config (currently the driver ignores the
      options struct; verify what the guest passes).
    - `session.input-schemas() -> list<tensor-schema>` — the
      host-side `hostOnnxRuntimeImpls.Session` needs a
      `.inputSchemas(session)` method that reads the ONNX
      model's input tensor descriptors (dtype + shape) and
      encodes them as the WIT `tensor-schema` record.
    - `session.output-schemas() -> list<tensor-schema>` — same
      shape, output tensors.
    - `[resource-drop]session` — should be a no-op on the JS
      side (the host session table is per-instance and
      garbage-collected on boot end).
  * Remove the `ORT_NUM_FUNCS = 8` papered ceiling and set it
    to the actual slot count once the wire order is known.

### 2. Verify the phonemizer path

`inflect.runtime.wasm` bakes in `phonemizer_provider_piper.wasm`
which reads espeak-ng data files via wasi:filesystem preopens.
`SpeechRuntimePanel.jsx` already stages these through
`buildEspeakMount` + `createFetchFsProvider`.  Confirm the
staged data paths match what the phonemizer expects.  Likely
fine since this piece worked in the pre-freeze state, but
verify.

### 3. Reproduce end-to-end

Land a headless smoke that mirrors the browser panel's boot +
`synthesize('hello world')` → WAV bytes assertion.  Sibling of
`web/test/vlm-webgpu-generate.headless.mjs`.  Should be under
~10 s wall — Speech is small enough to complete on CPU + JSPI
in Node.

**Status:** smoke landed at
`web/test/speech-generate.headless.mjs`.  Verifies boot +
primitives-V2 wire order + ORT router surface end-to-end; the
synthesize call itself hits the residual blocker below.

### 4. Residual blocker — RESOLVED: cognition JS codec missing tag 28

`web/test/speech-generate.headless.mjs` was trapping with
`codec: unknown value tag 28 at offset 80` inside the composed
guest's `session.run` dispatch.

**Root cause found: cognition's own JS codec.** The trap text
came from `web/src/runtime/codec.js:497`, not wasmos.  The
composed inference_provider_ort's shim encodes
`session.run`'s `list<named-tensor>` args, and each named-
tensor's `shape: list<u32>` gets auto-promoted to
`TAG_LIST_U32_VIEW = 28` by the wasmcm-value-codec compiled
into inference_provider_ort.  The result comes back to JS,
`speech.js`'s router uses `decodeFrame` from
`web/src/runtime/codec.js`, and that decoder had arms for
`TAG_LIST_U8_VIEW = 25` / `TAG_LIST_F32_VIEW = 26` /
`TAG_LIST_S64_VIEW = 27` but not `TAG_LIST_U32_VIEW = 28`.

The fix:

  * Add `TAG_LIST_U32_VIEW = 28` to `web/src/runtime/codec.js`
    with a matching decode arm that emits a `Uint32Array` view
    (zero-copy when frame is 4-aligned, else one memcpy) —
    mirrors the existing S64/F32 view arms.
  * `decodeNamedTensor` in `speech.js` gained an `unboxListVal`
    helper so it accepts either the fast-path typed-array shape
    (`Uint32Array` for shape, `Float32Array`/`BigInt64Array` for
    data) OR the slow-path boxed `[{tag,val},...]` shape.

Diagnosis lessons for the next agent that hits a similar
`codec: unknown value tag N at offset M` trap:

  * The error text lives in TWO codecs: `wasmcm-value-codec`
    (Rust, compiled into the runtime-guest wasm) AND
    `web/src/runtime/codec.js` (JS, on the browser boundary).
    Both must be updated in lockstep whenever wasmos adds a
    new fast-path tag.
  * Search order to identify the emit site: patch the Display
    impl in `wasmcm-value-codec/src/codec.rs` with a sentinel
    string, rebuild the runtime-guest, rerun the smoke.  If the
    sentinel appears in the trap, the emit is Rust-side.  If
    not, grep `web/src/runtime/codec.js` for `unknown value
    tag`.

**Historical below — what this session tried before finding
the JS codec:**  ~~The composed `inference_provider_ort` shim
emits `TAG_LIST_U32_VIEW = 28`.  Investigation this session
confirmed:~~

  * `wasmcm-value-codec/src/codec.rs:183` defines
    `pub const TAG_LIST_U32_VIEW: u32 = 28`.  Both the encode
    site (line 383) and decode arm (line 662) are unconditional
    match arms — no feature gates.
  * Wasmos landed tag 28 on 2026-08-30 (`680ae6720`); the
    previously-deployed runtime-guest (pinned at 2026-09-18)
    was built AFTER that add — but its binary's strings
    section contains no `LIST_U32` / `list<u32>` references,
    suggesting LLVM release-mode DCE stripped either the
    match arm or the constant-referenced literal.
  * **Sentinel probe:** patched `codec.rs:773`'s fallthrough
    arm to `Err(CodecError::UnknownTag(other.wrapping_add(N)))`,
    verified `N` as bytes in the built binary, then reran
    the smoke.  Trap text still reads `... tag 28`, NOT
    `... tag {28+N}`.  This falsifies the "arm was DCE'd,
    tag 28 falls through to line 773" hypothesis — SOME
    OTHER code path is emitting `codec: unknown value tag N`
    text with tag=28.  We couldn't locate the second emit
    site inside a bounded session: the runtime-guest binary's
    strings section shows only one `codec: unknown value tag `
    fragment, matching wasmcm-value-codec's `UnknownTag`
    Display impl (`codec.rs:208`).
  * **Runtime-guest bump:** the vendored pin was bumped from
    the 2026-09-18 (1.6 MB, wasm-opt'd) to a 2026-09-29 build
    (1.95 MB, un-wasm-opt'd) against wasmos HEAD `48778640a`.
    The bigger binary was tried in case wasm-opt was the
    culprit — the trap persists, so it isn't.
  * Wasmos maintainers should trace where the second
    `codec: unknown value tag N` emit is coming from — likely
    an inlined specialization of `decode_value` that gets
    aggressively-cloned per call site and where the
    `TAG_LIST_U32_VIEW => …` arm is optimized out separately
    from the master `decode_value`'s.  A `#[used]` marker on
    the decoder function or a `black_box(TAG_LIST_U32_VIEW)`
    inside the codec module would keep it alive.
  * Alternatives, cheapest first:
    - Escalate to wasmos with the sentinel probe evidence
      above.  A `#[inline(never)]` on `decode_value` might
      resolve it without any semantic changes.
    - Downgrade wasmos value-codec to pre-`680ae6720` (retires
      tag 28 entirely; risks breaking anything else that grew
      to depend on the fast path).
    - Add `wasmcm-value-codec` feature `no-list-u32-view` gated
      around the encoder emit only; force the composed guest to
      link against that build flavor.
    - Patch cognition's copy of the composed guest's shim
      post-compile to rewrite tag-28 emits to tag-13
      (`TAG_LIST`) equivalents — brittle, one-shot per
      composed artifact.

Do not attempt (3) or (4) inside this arc.  Escalate to wasmos.

### 4. Extend to sibling panels (out of arc, follow-on)

The same freeze-drift also affects:

  * `embed.adopt.wasm` (nomic-embed)
  * `embed-e5.adopt.wasm` (e5-small-v2)
  * `gliner.adopt.wasm`
  * `opencv.adopt.wasm`

Each needs its own rebuild + driver retrofit.  Scope them as
separate arcs once Speech is landed — the pattern will be the
same.

## Approach

Bottom-up: retrofit the ORT router first (item 1), then verify
end-to-end (items 2 + 3).  Do not touch sibling panels in this
arc (item 4) — they'll each need their own composed rebuild
plus per-driver review, and bundling them here risks the same
whack-a-mole this doc records.

Time estimate: half a session for items 1+2+3, if the wire
order comes out cleanly from `wasm-tools`.  Two sessions if the
ORT WIT has any resource-drop-shaped surprises or if the
phonemizer's mount points drifted too.
