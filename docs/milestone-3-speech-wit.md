# Milestone 3 — Speech WIT Design Rationale

Scope: docs/architecture.md Part I §18 Milestone 3 — "Implement the
minimal WIT interface required for `synthesize(text) -> audio`. Avoid
unnecessary generalization."

The interface itself lives in [`wit/speech.wit`](../wit/speech.wit). This
doc records the decisions that made it, alternatives considered, and what
was deliberately left out.

Reads on top of [`milestone-1-inventory.md`](milestone-1-inventory.md),
[`milestone-1-baseline.md`](milestone-1-baseline.md), and
[`milestone-2-decomposition.md`](milestone-2-decomposition.md).

---

## 1. The interface, in one line

```wit
synthesize: func(
    text: string,
    options: option<synthesis-options>
) -> result<audio, speech-error>;
```

Two extensible records (`synthesis-options`, `audio`), one three-armed
error variant (`speech-error`), one function. Everything else is
deferred.

---

## 2. Audio representation

**Chosen:** uncompressed 32-bit float PCM, interleaved, with `sample-rate`
and `channels`:

```wit
record audio {
    sample-rate: u32,
    channels: u32,
    samples: list<f32>,
}
```

**Alternatives considered:**

| Option | Pro | Con |
| --- | --- | --- |
| **f32 PCM (chosen)** | What the model actually produces. No lossy transform. Caller picks encoding. Semantically the cleanest thing to name. | ~4× the size of int16 PCM; ~40× the size of opus for typical speech. Copy cost across the WIT boundary. |
| int16 PCM | Half the size. Matches `encodeWavPcm16`'s target. | An extra lossy conversion inside the component (float → clipped int16), and callers that want float samples for DSP have to reverse it. |
| WAV bytes | Matches the current `Blob({type:'audio/wav'})` DX. Ready for `<audio>`. | Bakes an encoding choice into the semantic interface. Bad match for callers that don't want WAV (e.g. anyone feeding a compressed codec). |
| Codec-tagged bytes (WAV / opus / mp3) | Flexible. | Puts a codec catalog into the interface. Every component has to know about every encoding. Wrong scope. |
| Stream resource | Best for long takes (start playing before generation completes). | Heaviest interface, requires the call to be non-blocking, forces the caller into resource lifecycle management. Overkill for the 0.13–0.25s inference budget we measured in `milestone-1-baseline.md`. |

Boundary-cost sanity check for the chosen shape: the baseline test
sentence produces ~3.5s of 22050 Hz mono audio ≈ 77 250 float samples ≈
309 KB per call. One copy of 309 KB is not the shape Part II §25 warns
against — that warning is about *per-tensor-op* copies inside a hot
inference loop, not once-per-`synthesize()`. If long-form synthesis
lands (a paragraph, a page), it'll want streaming anyway, which is a
different call.

Interleaved (not planar) because it's what Web Audio's
`AudioBuffer.getChannelData` expects to see when copying from an
external buffer, and it's what `AudioBufferSourceNode` streams from a
single typed array. Also what WAV's data chunk stores.

The type carries `channels` explicitly even though Inflect v2 is
mono-only. Baking mono into the interface would force a schema
migration the first time a multi-speaker model wants a wider output; the
extra `u32` costs nothing.

---

## 3. Synthesis options

**Chosen:** three optional fields, all matched to knobs the current
Inflect UI already exposes:

```wit
record synthesis-options {
    speed: option<f32>,
    variation: option<f32>,
    seed: option<u64>,
}
```

**Why these three:** the frontend's Advanced panel exposes exactly Speed
/ Variation / Seed as user-tunable synthesis-time controls. Model
selection ("Nano" vs. "Micro") is a *fourth* UI knob but is a WasmOS
composition concern per architecture.md Part II §12–13, not a
synthesis-time parameter — it picks a different *implementation*, not a
different *behavior* from the same implementation.

**Why optional:** the interface doesn't own the defaults. Implementations
document their own (Inflect: speed=1.0, variation=0.667, seed=0). A
caller that only cares about `seed` doesn't have to guess at the other
two.

**What was left out:**

- **Voice / speaker.** Inflect v2 is single-speaker; no live question.
  When a multi-speaker component arrives, a `voice: option<string>` (or
  a resource) is the shape most implementations will want, and adding it
  then is a backward-compatible extension of `synthesis-options`.
- **Language / locale.** Inflect ships en-us espeak-ng only. A future
  multi-language component adds `language: option<string>`; the current
  one ignores it.
- **Progress callback.** Not a "knob" — a channel. See §5.
- **Model-variant hint.** Belongs to WasmOS composition, not the
  semantic API.

---

## 4. Errors

**Chosen:** three variants, each carrying a `string` payload:

```wit
variant speech-error {
    invalid-input(string),
    inference-failed(string),
    unsupported(string),
}
```

**Why so few.** The inventory turned up several concrete failure modes
in the Inflect code — empty input, no speakable tokens after
phonemization, unknown phoneme symbol, decoder truncation at 4000
frames, unrecognized model config, etc. Every one of them fits inside
`invalid-input` or `unsupported`, and none of them (yet) has a caller
that needs to branch on the specific case. Adding variants preemptively
is the "unnecessary generalization" Milestone 3 warns against.

If a caller later needs to distinguish "text too long" from "text
malformed" — for example, a UI that offers "try again with shorter
text" — that becomes a new variant, added when the concrete need
arrives.

**Why the `string` payloads.** The reader that wants
implementation-specific detail (which phoneme was unknown, which
inference-provider error surfaced) can display or log the payload
without the interface having to enumerate causes. WIT variants are
open-set-adjacent; adding richer variants later doesn't remove the
value of the payload for cases that stay generic.

**What was left out:**

- **`model-not-loaded`**, or any error tied to model lifecycle. In the
  minimal interface there is no explicit `load()` — the component
  loads its own model however it likes (from a bundled asset, from a
  WasmOS artifact service, ...). Load failures surface as
  `inference-failed` on the first call. When Milestone 7 (WasmOS
  integration) introduces an explicit lifecycle, this may change.
- **Structured position information** for input errors (character
  offset, chunk index). Real inventive callers can parse the string;
  adding structure without a caller who needs it is speculative
  design.

---

## 5. Deferred

Each of these is a real thing the interface will need. Each is
deliberately out of scope for the "minimal WIT" Milestone 3 asks for.

### Progress reporting

The current worker emits `{ type: 'progress', payload: 0..1 }` during
model download. That's a lifecycle event, not a synthesis event.
Synthesis itself is 0.1–0.3s for one chunk on the current models
(baseline §Results); nothing to report progress on.

**Trigger for reintroduction:** a semantic component whose typical
synthesize call takes long enough for a caller to want a spinner
that fills. That's true for streaming synthesis (§5.2 below), for
long-form (multi-paragraph) synthesis, or for slower models. Shape
options: a callback-style import from the semantic component, or return
a stream resource instead of an `audio` value.

### Streaming synthesis

Same lever: return a stream that the caller drains as samples arrive,
so playback can start before generation completes. Fits naturally as an
alternative return shape (`synthesize-stream: func(...) ->
result<audio-stream, ...>`), not a modification of `synthesize`.

**Trigger for reintroduction:** long-form workloads (a paragraph, a
page) where the current one-shot shape holds the caller for tens of
seconds.

### `transcribe()`

Architecture.md Part I §7 names both `synthesize` and `transcribe` as
first-class speech operations. Milestone 3 covers only the one Inflect
needs. `transcribe` will join this interface (or a companion one) with
Milestone 10, when the second semantic workload lands.

### Voice / speaker / language

Multi-speaker and multi-language TTS are real, common, and out of scope
for Inflect. When they arrive, they extend `synthesis-options` and
introduce introspection ("which voices does this component support?").
The current single-field-per-knob record shape is friendly to that
growth.

### Model-variant selection surfaced to callers

Architecture.md Part II §12 wants WasmOS to pick variants based on host
capabilities, not the application. This interface deliberately gives the
caller no way to ask for "nano" vs. "micro" — that's a composition
concern.

### Boundary-cost optimization for long output

If a real caller shows up whose take is minutes long (thousands of KB
of PCM per call), a resource-shaped audio return (or streaming, per
§5.2) will beat `list<f32>`. Not the current shape's problem.

---

## 6. Determinism guarantee

Verbatim from the WIT doc-comment on `synthesize()`:

> With identical (text, options), a single implementation running against
> a single inference-provider backend produces identical `audio.samples`.
> Output MAY differ within perceptual equivalence when a different
> inference-provider backend executes the same call — CPU and WebGPU
> (and, later, TVM/AOT) legitimately produce different floating-point
> samples for the same seed.

This wording was chosen after the baseline experiment
(`milestone-1-baseline.md` §Bit-exact reproducibility). Both were true
empirically:

- Three CPU runs produced the same MD5. Three WebGPU runs produced the
  same MD5. Backends are internally deterministic.
- The CPU MD5 and the WebGPU MD5 differed. Backends are not
  bit-identical to each other.

The guarantee has to allow for that gap without inviting a lax
implementation to add non-determinism for its own reasons.

**Consequence for Milestone 9** (Part I §11's acceptance test — swapping
ORT Web out for TVM/AOT must not change "Inflect semantic behavior").
Semantic behavior *unchanged* is not bit-exact WAV output; it's the same
words in the same order at the same speed, indistinguishable in blind
listening. Any tests for that milestone need to be written against a
perceptual-equivalence metric, not `md5sum`.

---

## 7. What's NOT in this milestone

The other files under `wit/`:

- `wit/inference.wit` — the inference-provider seam. Milestone 3 does
  not touch it; Milestone 5 is where its revision belongs. The header
  comment now records the known problems Milestone 2 surfaced (tensor
  representation, encoder+decoder chaining, model self-description).
- `wit/world.wit` — `world inflect { import inference; export speech; }`.
  Unchanged; the component still exports speech and still imports
  inference. When speech grows a second interface (progress, streaming,
  transcribe), the world declaration follows.

No `crates/inflect-component` changes. The Rust stub in
`crates/inflect-component/src/lib.rs` is deliberately still empty; it
gets wired to this WIT in Milestone 4 (component build), not here.
