// ffmpeg-encoder-adapter — thin Rust adapter that satisfies the
// `tegmentum:ai/encode-audio` semantic seam by delegating to the
// plugged `ffmpeg:component/ffmpeg` component from
// `~/git/ffmpeg-wasm/`.
//
// The Rust body here does exactly four things:
//
//   1. Translate the caller's `encode(pcm, format, bitrate)` into
//      an ffmpeg `transcode-job` — one input (in-memory PCM), one
//      output (the requested container/codec), no filtergraph, no
//      stream-mapping.
//   2. Call `ffmpeg::run_job(job)`.
//   3. Read the output bytes back and pack them + the inferred
//      MIME type into the semantic `encoded` record.
//   4. Map `transcode-error` variants onto the coarser
//      `encode-audio.encode-error` vocabulary.
//
// Design idioms lifted from `crates/ocr-tesseract-adapter/src/lib.rs`
// so this file reads as a coordinated sibling. Same
// `#[link_section]` provider-manifest custom section, same `Guest`
// trait wiring, same `#[cfg(target_arch = "wasm32")]` gate around
// `bindings::export!` so the native cdylib build (used by
// `cargo test`) still links.
//
// STATUS: Phase 2 Step 2 (scaffold). The encode body is `todo!()`
// pending Step 3 (real transcode-job translation) and Step 4
// (composition against a working ffmpeg-component.wasm — currently
// blocked on ~/git/ffmpeg-wasm/build-components/build.py producing
// one). See `docs/cognition-audio-wasm-migration.md` for the phase
// plan.

#[allow(warnings)]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "ffmpeg-encoder-adapter",
        path: "wit",
        generate_all,
    });
}

// -- WasmOS provider-manifest custom section ---------------------------
// ADR-0001 (Decided #3) shape mirrored from crates/ocr-tesseract-adapter.
// Bytes are the byte-for-byte contents of `provider-manifest.json` at
// the crate root, which is the human-editable ground truth.
#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::encode_audio::{
    Audio, EncodeError, Encoded, Guest as EncodeAudioGuest,
};
use bindings::ffmpeg::component::ffmpeg as ffmpeg_import;
use bindings::ffmpeg::component::ffmpeg::TranscodeError as FfmpegTranscodeError;

struct Component;

impl EncodeAudioGuest for Component {
    fn encode(
        pcm: Audio,
        format: String,
        _bitrate_kbps: Option<u32>,
    ) -> Result<Encoded, EncodeError> {
        // Delegate to ffmpeg::encode-pcm — the bytes-in/bytes-
        // out entry point added post-1.0 (additive) for
        // exactly this purpose. WAV + raw PCM return real
        // bytes today (implemented in pure Rust upstream);
        // compressed codecs (mp3/opus/aac/flac) surface as
        // TranscodeError::CodecNotSupported until the
        // ffmpeg-sys encoder pipeline lands upstream.
        //
        // bitrate_kbps is dropped for now — the WAV/PCM
        // path ignores it and the compressed path isn't wired
        // yet. A future revision of encode-pcm can grow a
        // bitrate parameter to pass through.
        match ffmpeg_import::encode_pcm(
            &pcm.samples,
            pcm.sample_rate,
            pcm.channels,
            &format,
        ) {
            Ok(bytes) => Ok(Encoded {
                bytes,
                content_type: mime_for(&format).into(),
            }),
            Err(FfmpegTranscodeError::CodecNotSupported(m)) => {
                Err(EncodeError::UnsupportedFormat(m))
            }
            Err(FfmpegTranscodeError::InvalidConfig(m)) => {
                Err(EncodeError::InvalidInput(m))
            }
            Err(FfmpegTranscodeError::RuntimeError(m)) => {
                Err(EncodeError::BackendFailed(m))
            }
            Err(other) => Err(EncodeError::BackendFailed(format!(
                "ffmpeg encode-pcm failed: {other:?}"
            ))),
        }
    }
}

fn mime_for(format: &str) -> &'static str {
    match format {
        "wav" | "" => "audio/wav",
        "pcm" => "audio/pcm",
        "mp3" => "audio/mpeg",
        "opus" => "audio/opus",
        "aac" => "audio/aac",
        "flac" => "audio/flac",
        "ogg" => "audio/ogg",
        _ => "application/octet-stream",
    }
}

// wit-bindgen `export!` macro's `#[export_name]` stubs sit inside a
// #[cfg(target_arch = "wasm32")] gate so the native `rlib` build
// used by `cargo test` (which doesn't have export-name plumbing)
// still links. Same pattern the sibling adapters use.
#[cfg(target_arch = "wasm32")]
bindings::export!(Component with_types_in bindings);
