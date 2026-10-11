# Cognition audio pipeline — wasm-first migration plan

## Motivation

The audio pipeline built out for the realtime API — `cognition-audio`,
`cognition-piper`, `cognition-whisper-cpp`, `cognition-whisper-ort`,
`cognition-silero-vad`, `cognition-webrtc-vad`, `cognition-phonemize`,
`cognition-piper-phonemize`, `cognition-ffmpeg-encoder`,
`cognition-remote-audio` — is a native Rust monolith bolted directly
onto `cognition-openai-server`. Every other semantic subsystem in this
repo (detect, embed, inflect, gliner, ocr) is a wasi-p2 component
exporting a `tegmentum:ai/*` seam. The audio work is the outlier.

The consequences:

- **No browser / edge lane.** Piper via ort, Whisper via whisper-rs,
  Silero via ort — none run in the browser or a wasi-p2 edge runtime
  as written. The rest of the stack (detect, embed, gliner) already
  has browser-adopt artifacts (`*.runtime.wasm` composed via `wac plug`).
- **Subprocess shims are non-portable.** `cognition-ffmpeg-encoder`
  and `cognition-phonemize::EspeakCliPhonemizer` shell to system
  binaries via `Command::new`. Impossible in a wasm sandbox, implicit
  trust boundary on the host, non-existent in restricted deployments.
- **No composition-time swappability.** The Rust adapter registration
  pattern (`ServerState::with_speech_synthesizer(Arc<dyn ...>)`)
  requires a rebuild + relink of `cognition-openai-server` to change
  backends. WIT worlds + `wac plug` let a deployment swap
  Piper→Whisper→WebRTC-VAD by re-running the compose recipe.
- **License isolation is at crate boundaries, not process
  boundaries.** GPL-tainted `cognition-piper-phonemize` protects the
  MIT/Apache posture only because callers don't depend on it —
  brittle. A WIT boundary is a real linker boundary.
- **The wasm-first thesis is violated.** Cognition is supposed to
  demonstrate that AI runs as components with typed seams. A native
  audio pipeline in the middle of that story is a hole.

## Phase layout

### Phase 1 — WIT seams (this doc's landing point)

- `wit/transcribe.wit` — STT (`tegmentum:ai/transcribe`)
- `wit/voice-activity.wit` — VAD (`tegmentum:ai/voice-activity`,
  resource-based)
- `wit/phonemize.wit` — text → phoneme
  (`tegmentum:ai/phonemize`)
- `wit/encode-audio.wit` — PCM → codec bytes
  (`tegmentum:ai/encode-audio`)
- `wit/speech.wit` (existing) — synthesize (unchanged; new
  interfaces `use tegmentum:ai/speech.{audio}` to share the audio
  record)
- `wit/world.wit` — component worlds:
  `piper-tts`, `whisper-cpp-stt`, `whisper-ort-stt`, `silero-vad`,
  `webrtc-vad`, `espeak-phonemizer`, `piper-phonemize-provider`,
  `ffmpeg-encoder-adapter`

Deliverable: `cargo check` on the wit-tree passes; no Rust changes
yet. The native trait crates stay intact so the realtime API doesn't
regress.

### Phase 2 — encoder pilot: `ffmpeg-encoder-adapter`

Smallest concrete migration and highest-leverage: proves the seam
against a real component (`~/git/ffmpeg-wasm/`'s `ffmpeg-component`).

**Step 1 (WIT resolves): landed 2026-08-31.** Upstream
`~/git/ffmpeg-wasm/wit/ffmpeg.wit` refactored to introduce a
shared `interface types` (rational, metadata-entry,
stream-disposition, stream-type, log-level), move
ffmpeg-specific records inside `interface ffmpeg`, and rename
the top-level world from `ffmpeg` to `ffmpeg-component` (avoids
the historic short-name collision with `interface ffmpeg`).
Vendored into cognition at `wit-packages/ffmpeg-component/` +
`wit/deps/ffmpeg-component/`, and the `ffmpeg-encoder-adapter`
world in `wit/world.wit` is now live. 141 ffmpeg-wasm tests
still pass.

Steps 2–6:

- Author `crates/ffmpeg-encoder-adapter/` — semantic-adapter shape,
  same pattern as `crates/ocr-tesseract-adapter/`.
- Compose recipe `scripts/compose-encode-audio.sh` — plug
  `ffmpeg_component.wasm` + `ffmpeg_encoder_adapter.wasm`.
- Embedder in `cognition-openai-server`:
  `EncodeAudioComponent::new(wasm_bytes)` implementing
  `AudioEncoder`, wraps a wasmtime store.
- Delete `crates/cognition-ffmpeg-encoder/` (native subprocess
  version). Keep `WavEncoder` / `PcmEncoder` — pure Rust, no need to
  wasmify.

Gate for success: `/v1/audio/speech?response_format=mp3` produces
byte-identical output vs the current native path (same ffmpeg
version), and the artifact runs in a wasmtime host with no system
`ffmpeg` on the PATH.

Second gate before starting the adapter crate: `ffmpeg-wasm`'s
`build-components/build.py` must produce a working
`ffmpeg-component.wasm` — currently the crate default builds with
stub-only bindings (`ffmpeg-wasm` feature disabled), and enabling
it requires FFmpeg cross-compiled to `wasm32-wasip2` via that
Python build script.

**build.py audit + upstream fix (2026-08-31):**
`~/git/ffmpeg-wasm@b4e0e6a` now produces a working
`ffmpeg-component.wasm` for the first time:

1. **WASI_SDK_PATH fix.** `build-components/build-all.sh` now
   defaults `WASI_SDK_PATH` to the repo-bundled
   `ffmpeg-wasm-build/wasi-sdk-29/` (always available) before
   falling back to `/opt/wasi-sdk-33`. Explicit env var still
   wins.
2. **wit_bindgen wiring.** New `crates/ffmpeg-component/src/component.rs`
   implements `Guest` for all six exported interfaces
   (types, media, codec, filter, progress, ffmpeg), plus the
   `progress-handler` resource. `bindings::export!` gated on
   `#[cfg(target_arch = "wasm32")]` so the native rlib build
   (consumed by ffmpeg-cli) still links.
3. **Honest scoping.** `version()` and `target()` return real
   strings; `run_job`, `probe`, and the codec/filter
   discovery funcs return "not yet implemented in wasm
   component" errors. That is Phase 2 Step 3 — real behind-
   the-seam work behind `--features ffmpeg-wasm` linkage
   against the prebuilt `libav*.a` in
   `ffmpeg-wasm-build/dist/lib/`.

`wasm-tools component wit
target/wasm32-wasip2/debug/ffmpeg_component.wasm` confirms
the full seam surface exports cleanly (5.3 MB debug
artifact). All 142 upstream tests still pass.

**Phase 2 Step 3 (real FFmpeg linkage, landed 2026-08-31):**
ffmpeg-wasm@bb68d15 makes `--features ffmpeg-wasm` actually
link. Two fixes:
- `crates/ffmpeg-sys/build.rs` wires four wasi-emulated
  shims (`wasi-emulated-{process-clocks,getpid,mman,signal}`
  from wasi-sdk's `share/wasi-sysroot/lib/<target>/`). FFmpeg
  references `clock()`/`getpid()`/`mmap()`/signal handlers
  which wasi-libc omits by default; the emulation libs
  satisfy them. build.rs adds the wasi-sdk lib dir to
  `rustc-link-search` (rustc's own sysroot doesn't include
  them).
- `component.rs::Guest::version()` invokes four real FFmpeg
  functions (`av_log_set_level`, `avcodec_find_decoder`,
  `avformat_alloc_context`, `avfilter_graph_alloc`) so LTO
  keeps the surface alive — otherwise a "successful build"
  reveals nothing because dead-code elimination silently
  drops unreachable symbols before the linker gets to them.

Result: 17 MB debug .wasm component with real libavutil,
libavcodec, libavformat, and libavfilter code linked in.
`wasm-tools print` on the output shows real FFmpeg symbols
(`av_get_bytes_per_sample`, `av_image_copy_to_buffer`, ...)
present in the module.

**Phase 2 Step 4 (WIT→internal translation, landed
2026-08-31):** ffmpeg-wasm@0dcede2 wires `Guest::run_job` to
translate every field of every job-shape record from the
bindings side into `crate::types::*` (TranscodeJob,
GlobalOptions, LogLevel, MediaInput, InputOption 9 arms,
MediaOutput, OutputOption 7 arms, OutputStream, StreamCodec,
CodecSpec, VideoParams 16 fields, AudioParams, StreamMapping,
MappingSource, Filtergraph + FilterChain + FilterSpec,
StreamDisposition). Two unit tests validate the mapping
(empty roundtrip + canonical audio-encode job).
`crate::run(args)` is still a stub returning `Ok(0)`, so
run-job succeeds but doesn't actually transcode — real
codec dispatch is the last mile of Phase 2 Step 3+ (pipeline
traits in ffmpeg.rs wired against ffmpeg-sys).

**Phase 2 Step 5 (composition recipe, landed 2026-08-31):**
`scripts/compose-encode-audio.sh` does the `wac plug`:
  - `crates/ffmpeg-encoder-adapter/…` (imports
    ffmpeg:component/*)
  - + `~/git/ffmpeg-wasm/…/ffmpeg_component.wasm` (provides
    ffmpeg:component/*)
  - → `dist/encode-audio.ffmpeg.wasm` (20 MB)

Composed artifact exports `tegmentum:ai/encode-audio` and
imports only `wasi:*` + `tegmentum:ai/speech` (for the
shared `audio` record type — encode-audio `use`s it from
speech). `ffmpeg:component/*` is fully absorbed by the plug.
Adapter's `encode()` body invokes `ffmpeg::version()` once so
wit-bindgen doesn't tree-shake the import (empty imports fail
`wac plug` with "no matching imports for the plugs
provided"). Encode return is still `todo!()` pending real
transcode wiring in the upstream component.

**Phase 2 Step 6 (wasmtime embedder, landed 2026-08-31):**
`crates/cognition-ffmpeg-wasm-encoder/` — new crate that
implements `AudioEncoder` by delegating to the composed
`dist/encode-audio.ffmpeg.wasm` via wasmtime 34 + wasmtime-wasi
34 (matches the `detect-component-wasmos-host` pattern).
Key design choices:
- `wasmtime::component::bindgen!` against a
  `ffmpeg-encode-audio-host` world that `export`s the seam
  (bindgen convention mirrors the wasm side so the accessor
  method gets generated).
- `HostState` wires `WasiCtx` + `ResourceTable` so the
  composed artifact's `wasi:{cli,io,filesystem,random,clocks}`
  imports resolve via
  `wasmtime_wasi::p2::add_to_linker_sync`.
- Reinstantiate per encode call (avoids cross-request ffmpeg
  state leakage; costs ~10ms).
- `Mutex<()>` serializes concurrent encode() calls —
  `wasmtime::Store` is `!Sync`.

Integration test proves the composed 20 MB wasm loads via
wasmtime and satisfies all WASI imports. `encode_silence_to_wav_end_to_end`
is `#[ignore]`d until the last-mile upstream `crate::run`
implementation lands.

Step 7 remains: byte-parity smoke vs native
`cognition-ffmpeg-encoder`, then swap the registration in
`cognition-openai-server` (`with_speech_synthesizer`
registers `Arc<dyn AudioEncoder>` — flip
FfmpegEncoder→FfmpegWasmEncoder under a runtime toggle for
A/B, then delete `crates/cognition-ffmpeg-encoder/` once
byte-parity holds).

**Phase 2 last-mile — WAV/PCM landed, compressed codecs
deferred (2026-08-31).**

**Path taken: purpose-built `encode-pcm` verb** —
ffmpeg-wasm@59dc9be added
`ffmpeg:component/ffmpeg.encode-pcm(samples, sample-rate,
channels, format) -> result<list<u8>, transcode-error>`
as an additive-semver bytes-in / bytes-out verb. WAV and
raw PCM are implemented in pure Rust inside the component
(no ffmpeg-sys needed for either — WAV is a 44-byte
RIFF header + i16le samples; PCM is bare samples). The
cognition adapter's `Guest::encode()` calls encode-pcm
directly, packs the returned bytes + inferred MIME into
the `encoded` record.

Result: `cognition-ffmpeg-wasm-encoder::encode(samples,
sr, ch, "wav")` produces real bytes end-to-end. The
live integration test verifies the 44-byte RIFF header
shape, correct channels/sample-rate fields, and
`audio/wav` content-type.

**Compressed codecs (opus/aac/flac/ogg via native FFmpeg
encoders) still return `CodecNotSupported`** — those need
`avcodec_open2` + `avformat_alloc_output_context2` +
`avio_alloc_context` + `av_write_frame` stitching
directly against ffmpeg-sys.

**Infrastructure landed (ffmpeg-wasm@4e74b60, @70d19ce):**
task #715 de-risking work landed the safety plumbing so
the encoder loops don't need direct AVCodecContext field
pokes:

- `ffmpeg-sys` gained the option-based configuration
  family: `av_opt_set_int`, `av_opt_set_sample_fmt`,
  `av_opt_set_chlayout`, plus `av_channel_layout_default` /
  `_uninit` / `_copy`, `av_samples_alloc` /
  `_array_and_samples` / `_get_buffer_size`,
  `swr_alloc_set_opts2`, and `AV_OPT_SEARCH_CHILDREN`.
  All resolve cleanly against the prebuilt libavutil.a
  (validated by a link-time reference in
  Guest::version()).
- `ffmpeg-component` gained
  `crate::memory_avio::MemoryWriter` — a Rust-side
  Vec<u8> sink with C-ABI `avio_write_cb` +
  `avio_seek_cb` (supports SEEK_SET/CUR/END + AVSEEK_SIZE
  query so muxers can backpatch header sizes, the WAV/FLAC
  pattern). Ownership discipline enforced by
  `MemoryWriter::finish()` which frees the AVIOContext
  before reclaiming the state box. Five native unit
  tests exercise the callback logic directly (bypass the
  FFmpeg allocation side).

**Available encoders in the prebuilt libavcodec.a**
(verified via `llvm-nm`): `ff_flac_encoder` (native
FFmpeg, s16 input), `ff_aac_encoder` (native, fltp),
`ff_opus_encoder` (native FFmpeg encoder added 4.0+, flt
or s16), `ff_vorbis_encoder` (native, fltp). **`mp3` is
NOT available** — needs external libmp3lame which
ffmpeg-wasm-build's static libs don't include.

Remaining work per codec: ~4-8 hours end-to-end for
someone comfortable with the FFmpeg encoder state
machine. The pattern is the same across all four:
alloc + open codec via `av_opt_set_*`, alloc output
context with our MemoryWriter's AVIOContext, allocate
AVFrame at `frame_size` samples, feed via swresample
if the codec wants a non-s16 sample format, drive
`avcodec_send_frame` + `avcodec_receive_packet` +
`av_interleaved_write_frame`, flush + trailer,
`MemoryWriter::finish` → bytes.

**Task #715 remains in_progress**: infrastructure done,
per-codec implementations still pending. Downgrading to
per-format items (`encode-pcm.flac`, `-.aac`, `-.opus`,
`-.vorbis`) is the right decomposition since each is an
independent ~1-day effort.

**Task #717 FLAC — pipeline complete, blocked on runtime
codec init (ffmpeg-wasm@f5a66c4, cognition test in place).**
Full encoder pipeline landed:
`crate::ffmpeg_encoder::{EncoderSpec, encode_compressed,
encode_flac}` with RAII guards for AVCodecContext /
AVFormatContext / AVFrame / AVPacket, MemoryWriter-backed
AVIOContext, and a proper frame loop with
`av_packet_rescale_ts` pts handling. `crate::encode_pcm`
dispatches `format="flac"` through this path.

Failure mode: `avcodec_open2 → AVERROR(-28)`. `-28` in
wasi-libc's remapped errno space is NOT the standard
Linux ENOSPC — the wasi errno enum uses different numeric
values than POSIX, so decoding the error needs either a
wasi-libc lookup or wasm-side eprintln instrumentation via
wasi:cli/stderr so FFmpeg's `av_log` messages surface. The
`cognition-ffmpeg-wasm-encoder` live test
`encode_silence_to_flac_end_to_end` currently fails at
codec init with the -28 error.

Also tried and eliminated:
- av_opt_set_* path (FFmpeg's option-table coverage for
  AVCodecContext is inconsistent — `sample_fmt` in
  particular returns AVERROR(-1414549496) even though the
  option is declared)
- av_channel_layout_copy vs direct av_channel_layout_default
  on ctx.ch_layout (both fail the same way)
- Pre-setting time_base (no change)

Next iteration needs one of:
1. Wire wasi:cli/stderr into the component so FFmpeg's
   own av_log messages surface — probably the fastest
   path to root cause
2. Add `bits_per_raw_sample` to ffmpeg-sys's
   AVCodecContext binding (present only on
   AVCodecParameters today) and set it pre-open
3. Walk FFmpeg's flacenc.c AVERROR(-28) return sites to
   enumerate the state-setup requirement being missed

## Step 7 — production registration

`AudioEncoder` isn't wired into `cognition-openai-server`
directly — the trait lives in `cognition-audio` and is
called from within `SpeechSynthesizer` implementations
(e.g. `PiperSynthesizer::with_encoder(Arc<dyn
AudioEncoder>)`) that combine PCM synthesis with
encoding into the requested container.

To deploy `FfmpegWasmEncoder` in production for the
WAV/PCM path:

```rust
use std::sync::Arc;
use cognition_ffmpeg_wasm_encoder::FfmpegWasmEncoder;

// At startup:
let encoder = FfmpegWasmEncoder::from_path(
    "dist/encode-audio.ffmpeg.wasm",
)?;
let piper = PiperSynthesizer::new(voice, ort_env)
    .with_encoder(Arc::new(encoder));
let state = ServerState::new()
    .with_speech_synthesizer(Arc::new(piper));
```

For the compressed-codec path, keep the native
`cognition-ffmpeg-encoder` as the fallback until task #715
lands. A ChainEncoder combining the wasm encoder for
wav/pcm and the native encoder for mp3/opus/aac/flac is
the safe transitional shape.

The native crate itself doesn't need to be deleted yet —
it stays valuable as (a) the byte-parity oracle for
task #715's mp3/opus/aac/flac implementations, and (b)
the fallback for deployments that don't want to ship the
20 MB composed wasm artifact.

**Adapter scaffold (Phase 2 Step 2, landed 2026-08-31):**
`crates/ffmpeg-encoder-adapter/` compiles both native (rlib) and
wasm32-wasip2 (cdylib). Encode body is `todo!()` pending Step 3
(real transcode-job translation once ffmpeg-component.wasm is
available to compose against).

**Tooling note — wit-bindgen version pin.** All Phase 2/3 wasi-p2
component crates in this repo use `wit-bindgen 0.41` CLI to
generate bindings against `wit-bindgen-rt 0.44` (the workspace's
patched fork at `../wit-bindgen-rt-0.44-jspi/`). wit-bindgen 0.60
generates `wit_bindgen_rt::Resource` trait bounds with a `type
Rep` associated type that the 0.44 fork doesn't define; the 0.41
CLI generates a different resource shape (`GuestT: 'static` with
`_resource_new` / `_resource_rep` static methods) that the 0.44
fork accepts. Same pattern the older `crates/ocr-tesseract-adapter/`
uses. Bump both together when the workspace decides to move to a
newer runtime.

### Phase 3 — VAD pilot: `webrtc-vad`

Pick WebRTC-VAD over Silero as the first VAD component because:

- No ONNX runtime import (Silero would need `inference` — pulls in
  the whole inference-provider composition).
- Small C source, straightforward wasi-sdk cross-compile.
- The resource shape (`detector.analyze(frame)`) exercises the
  component-model resource plumbing end-to-end.

**Step 1 (mock scaffold, landed 2026-08-31):**
`crates/mock-vad-component/` — trivial always-quiet detector,
exists purely to validate the resource-based
`tegmentum:ai/voice-activity` WIT design against wit-bindgen +
wit-bindgen-rt before real backends. Confirmed working:
constructor + `open` static-func + `analyze` + `reset` +
`frame-shape` all round-trip cleanly. Component wasm exports
the resource surface correctly (`wasm-tools component wit` on
the built .wasm shows the full detector shape).

Design finding surfaced by the scaffold: wit-bindgen renders
resource methods as `&self` (immutable borrow). Real backends
(Silero LSTM state, WebRTC-VAD per-band GMMs) will need
interior mutability — RefCell for single-threaded state, or
Cell for POD counters. Not a WIT design bug; component
resources are one-borrower-at-a-time from the caller's
perspective, so `&self` + interior mutability is idiomatic.

**Step 2 (real backend, landed 2026-08-31):**
`crates/webrtc-vad-component/` — real WebRTC VAD backed by
libfvad (the Chromium C source, via the same `webrtc-vad =
"0.4"` Rust crate that `cognition-webrtc-vad` uses natively).
Cross-compiles cleanly to wasm32-wasip2 via
`cc::Build`-driven wasi-sdk clang. 3.5 MB debug artifact,
resource shape identical to the mock. Includes
`build-wasm.sh` helper that points cc at the workspace-
bundled `~/git/ffmpeg-wasm/ffmpeg-wasm-build/wasi-sdk-29/`.

Design choices (mirrored from `cognition-webrtc-vad`):
- Sample rates 8/16/32/48 kHz native; anything else decimated
  to 16 kHz (VAD is envelope-sensitive so decimation is fine).
- 20 ms frame size (the middle of libfvad's 10/20/30 ms
  options). At 16 kHz input that's 320 samples.
- Aggressiveness (libfvad mode 0..3) from
  `vad-config.aggressiveness` if set, else derived from
  `vad-config.threshold` (< 0.25 → 0, ..., ≥ 0.75 → 3).
- `min-silence-ms` gates SpeechEnded transitions — the
  libfvad decision is per-frame; we accumulate silence-run
  length and emit SpeechEnded only after the window closes.
  In-utterance silence stays SpeechContinuing.

RefCell wraps the `Vad + counters` state so the WIT
`&self`-only resource methods can mutate as needed.

Deliverables for Steps 3-6:

- Embedder in `cognition-openai-server`:
  `VadDetectorComponent::new(...)` implementing `VadDetector`.
- Delete `crates/cognition-webrtc-vad/` (native version).

### Phase 4 — Silero VAD via `silero-vad` world

Second VAD component, validates the `inference` import surface for a
VAD workload. Composes against any inference-provider — first cut
against `inference-provider-ort`; the WebGPU browser lane comes for
free once the ExecuTorch or ORT-WebGPU provider is picked at compose
time.

### Phase 5 — Phonemizer: `espeak-phonemizer`

Pattern: same as Inflect's M4.6 phonemizer bundle. Cross-compile
eSpeak-NG's C source with wasi-sdk, embed the phoneme tables via
`include_bytes!`, ship as a self-contained component. `piper-phonemize-provider`
follows as a GPL sibling under the same world.

### Phase 6 — TTS: `piper-tts`

First real workload composed of multiple seams:

- Imports `inference` (for Piper's ONNX voice)
- Imports `phonemize` (from Phase 5)
- Exports `speech`

Composition recipe plugs `piper_tts_component.wasm` +
`espeak_phonemizer_component.wasm` +
`inference_provider_ort.wasm` (or `-tvm`, `-executorch`,
`-litert`). Output is one artifact exporting `speech` with only
`host:*` and `wasi:*` on the import side.

### Phase 7 — STT: `whisper-ort-stt` (then `whisper-cpp-stt`)

`whisper-ort-stt` first because it reuses the existing inference-
provider composition. `whisper-cpp-stt` follows once
`host:whisper-cpp-runtime/` is authored — separate work, gated by
whisper.cpp's wasi-p2 build story landing (currently the C++ template
madness in the `whisper_full` header is a known WIP for the
wasi-sdk / cognition-webgpu-c-shim chain).

### Phase 8 — Retire the native trait crates

After every backend has a wasm component sibling, delete the native
crates:

- `crates/cognition-audio/` — the trait definitions themselves become
  the WIT interfaces; the crate collapses to a thin native adapter
  that dispatches `Arc<dyn ...>` calls into the wasmtime embedder.
- `crates/cognition-piper/`, `-whisper-*`, `-silero-vad`,
  `-webrtc-vad`, `-phonemize`, `-piper-phonemize`, `-ffmpeg-encoder`
  — all deleted.
- `crates/cognition-remote-audio/` — kept; a remote HTTP proxy is
  legitimately native (there's no wasm component for "call OpenAI's
  audio API"; the whole point is to reach it over the network).

## Ownership boundaries

- **The interface** owns the semantic shape (record types, error
  variants, verbs). Additions are additive-semver; changes to
  existing types are semver-breaking.
- **The component** owns the pipeline it runs (preprocessing,
  tokenization, sampling, postprocessing). A caller sees only the
  semantic verb; the pipeline is opaque.
- **The composition** (`wac plug` recipe) owns the backend choice:
  which inference-provider, which phonemizer, which VAD. Rebuilding
  the composition swaps backends without touching the semantic
  component.
- **The host / embedder** owns the wasmtime store, resource
  lifetimes, and the bridge from `Arc<dyn Trait>` in
  `cognition-openai-server` to component calls. Kept thin.

## Open questions (defer)

- **Streaming across a component boundary.** Piper's sentence-split
  streaming synth, whisper streaming decode, TTS chunked delivery
  for `response.audio.delta`. The Component Model doesn't have a
  first-class stream type yet (wasi-io-streams is byte-oriented and
  doesn't carry structured chunks well). Options: (a) one-shot per
  chunk, caller loops; (b) resource with `next-chunk` poll; (c)
  wait for the stream type in the CM roadmap. Punt to v0.2 of each
  interface.
- **Cancellation across a component boundary.** Analogous problem;
  the Rust prototype's `CancelSignal` is a shared `AtomicBool` that
  can't cross a wasm boundary cleanly. Options: (a) short one-shot
  calls; caller drops the resource to signal; (b) an explicit
  `cancel` method on the streaming resource. Punt.
- **f32 PCM vs i16 PCM at the WIT boundary.** Speech models operate
  on f32; the realtime wire format is pcm16 or g711. Currently
  every interface uses f32 for the audio record (matches
  `speech.audio`). If the wasm→component copy cost of the 2x
  expansion becomes measurable, add an `audio-i16` variant as a
  companion type. Not measurable yet.

## Non-goals

- **Migrating `cognition-remote-audio`.** The remote HTTP proxy stays
  native — the whole point is to reach an upstream HTTP endpoint,
  and reqwest inside a wasm component is a losing bet today.
- **Migrating the realtime WebSocket surface.** The realtime API
  driver stays native (axum + tokio); the audio backends behind it
  become wasm components. The seam is at
  `SpeechRecognizer`/`SpeechSynthesizer`/`VadDetector` trait
  boundary, which is where the embedder plugs in.
- **Perfect WIT stability from day one.** Everything here is v0.1.
  Streaming/cancel/tighter error variants will grow the interfaces;
  callers pin the version they compiled against.

## Session state (2026-08-31 rollup)

**Phase 1 — WIT seams**: complete. Four semantic
interfaces (`transcribe`, `voice-activity`, `phonemize`,
`encode-audio`) + eight component-world declarations
resolved through the wit-tree.

**Phase 2 — encoder pilot**: WAV/PCM production-ready via
`crate::encode_pcm` (pure Rust in ffmpeg-component).
Composed `dist/encode-audio.ffmpeg.wasm` (20 MB) exports
`tegmentum:ai/encode-audio`. Compressed codecs
(FLAC/Opus/AAC/Vorbis via native FFmpeg encoders in the
prebuilt libavcodec) all BLOCKED on task #722 —
regenerate ffmpeg-sys via rust-bindgen against the
vendored FFmpeg 7 headers (`LIBAVCODEC_VERSION_MAJOR=61`).
The encoder pipeline (`crate::ffmpeg_encoder`) is fully
written; only the config-time struct writes fail because
of ABI drift. Debug narrative in `ffmpeg_encoder.rs`.

Consumer-side helper `default_wasm_backed_encoder(path)`
in `cognition-ffmpeg-wasm-encoder` returns a
`ChainEncoder(WavEncoder + PcmEncoder + FfmpegWasmEncoder)`
ready for `PiperSynthesizer::with_encoder(...)`. Live test
confirms wav round-trip end-to-end.

**Phase 3 — VAD pilot**: complete for WebRTC-VAD.
`crates/webrtc-vad-component/` (real libfvad backend
cross-compiled via wasi-sdk-29) +
`crates/cognition-webrtc-vad-wasm-detector/` (wasmtime
embedder implementing `VadDetectorFactory`) both live and
tested. Registration pattern:
```rust
let factory = WebrtcVadWasmFactory::from_path(
    "target/wasm32-wasip2/debug/webrtc_vad_component.wasm",
)?;
let state = ServerState::new()
    .with_vad_factory(Arc::new(factory));
```

**Phases 4-8 — not started.** In queue:
- Phase 4 — Silero VAD as wasm component (needs
  `inference` import against a composed inference-provider)
- Phase 5 — espeak/piper phonemizer components (espeak-ng
  data via `include_bytes!`; piper-phonemize GPL sibling)
- Phase 6 — Piper TTS component (composes speech + phonemize
  + inference)
- Phase 7 — Whisper STT (whisper-ort-stt first, whisper-cpp-stt
  after `host:whisper-cpp-runtime` Layer-1 primitive)
- Phase 8 — retire native trait crates once phases 3-7
  have shipped and byte-parity holds

Each is a 4-8h scaffolding + integration arc, mostly
sibling-crate copy work off the existing patterns:
- `webrtc-vad-component` for wasi-sdk C cross-compiles
  (Silero if it has C bindings; alternatively use ORT
  runtime the same way inference-provider-ort does)
- `cognition-webrtc-vad-wasm-detector` for the wasmtime
  embedder shape
- `cognition-ffmpeg-wasm-encoder::default_wasm_backed_encoder`
  for the consumer-facing helper convention
