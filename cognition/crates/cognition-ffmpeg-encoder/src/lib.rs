//! `AudioEncoder` impl that shells out to the system
//! `ffmpeg` binary.
//!
//! # Why subprocess
//!
//! - Every OS package manager has an `ffmpeg` build with
//!   the codecs configured (mp3, opus, flac, aac, vorbis,
//!   pcm, wav, …). One system dep buys the whole codec
//!   matrix.
//! - Avoids linking libavcodec / libavformat / etc. — those
//!   drag GPL/LGPL and a substantial C build.
//! - Matches the pattern already established in this
//!   codebase: `EspeakCliPhonemizer` shells out to
//!   `espeak-ng`; ffmpeg-wasm's `--tg-backend native` mode
//!   shells out the same way.
//! - Rust encoder crates (`mp3lame-encoder`, `opus`,
//!   `hound`) can still slot in as separate
//!   `AudioEncoder` impls in their own crates for
//!   deployments that don't want a system dep. The trait
//!   is the join point.
//!
//! # Wire
//!
//! For each `encode` call we spawn:
//!
//! ```text
//! ffmpeg -hide_banner -loglevel error \
//!        -f s16le -ar <sample_rate> -ac <channels> -i - \
//!        -f <container> -c:a <codec> - \
//! ```
//!
//! PCM samples flow into stdin as 16-bit little-endian;
//! encoded audio streams out of stdout; captured stderr
//! surfaces on failure. The subprocess runs once per
//! `encode()` — for high-throughput scenarios add a caller-
//! side pool; typical TTS is one call per response.
//!
//! # Format mapping
//!
//! Format tag → ffmpeg (-f <container>, -c:a <codec>) +
//! MIME:
//!
//! | tag    | -f          | -c:a           | mime           |
//! |--------|-------------|----------------|----------------|
//! | mp3    | mp3         | libmp3lame     | audio/mpeg     |
//! | opus   | ogg         | libopus        | audio/opus     |
//! | ogg    | ogg         | libvorbis      | audio/ogg      |
//! | flac   | flac        | flac           | audio/flac     |
//! | aac    | adts        | aac            | audio/aac      |
//! | wav    | wav         | pcm_s16le      | audio/wav      |
//! | pcm    | s16le       | pcm_s16le      | audio/pcm      |
//!
//! Unknown tags surface as an err naming the tag. Callers
//! that already handle wav/pcm inline via `WavEncoder`/
//! `PcmEncoder` in a `ChainEncoder` mostly hit this encoder
//! for the compressed formats.

use std::io::Write as _;
use std::process::{Command, Stdio};

use cognition_audio::{AudioEncoder, SynthesizedAudio};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum FfmpegEncoderError {
    #[error("ffmpeg io: {0}")]
    Io(#[from] std::io::Error),
    #[error("ffmpeg exited with status {status:?}: {stderr}")]
    Subprocess { status: Option<i32>, stderr: String },
    #[error("no ffmpeg mapping for format {0:?}")]
    UnsupportedFormat(String),
}

/// Configuration for the ffmpeg subprocess.
#[derive(Debug, Clone)]
pub struct FfmpegEncoderConfig {
    pub binary: std::path::PathBuf,
    /// Extra args prepended before the `-i -` flag (mostly
    /// for hardware-accel selection or custom loglevel).
    pub extra_input_args: Vec<String>,
    /// Extra args between the -c:a codec spec and the `-`
    /// output. Common use: `-b:a 128k` to set bitrate.
    pub extra_output_args: Vec<String>,
}

impl Default for FfmpegEncoderConfig {
    fn default() -> Self {
        Self {
            binary: "ffmpeg".into(),
            extra_input_args: Vec::new(),
            extra_output_args: Vec::new(),
        }
    }
}

/// `AudioEncoder` that shells out to `ffmpeg` per call.
///
/// Cheap `Clone` — the config is small; the subprocess is
/// what actually costs anything.
#[derive(Debug, Clone, Default)]
pub struct FfmpegEncoder {
    config: FfmpegEncoderConfig,
}

impl FfmpegEncoder {
    /// Uses `ffmpeg` in `$PATH`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Custom binary path (Homebrew, sandboxed builds).
    pub fn with_binary(mut self, binary: impl Into<std::path::PathBuf>) -> Self {
        self.config.binary = binary.into();
        self
    }

    /// Set a bitrate for the compressed codecs — passed as
    /// `-b:a <bitrate>` (e.g. `"128k"`, `"192k"`).
    pub fn with_bitrate(mut self, bitrate: impl Into<String>) -> Self {
        self.config
            .extra_output_args
            .push("-b:a".into());
        self.config.extra_output_args.push(bitrate.into());
        self
    }

    /// Verify the configured binary is invokable. Runs
    /// `<binary> -version` and swallows the output.
    pub fn probe(&self) -> Result<(), FfmpegEncoderError> {
        let out = Command::new(&self.config.binary)
            .arg("-version")
            .stderr(Stdio::piped())
            .stdout(Stdio::piped())
            .output()?;
        if !out.status.success() {
            return Err(FfmpegEncoderError::Subprocess {
                status: out.status.code(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        Ok(())
    }
}

/// Format tag → (ffmpeg `-f` container, ffmpeg `-c:a` codec,
/// output MIME type). Returns `None` for unknown tags.
fn format_mapping(tag: &str) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match tag {
        "mp3" => ("mp3", "libmp3lame", "audio/mpeg"),
        "opus" => ("ogg", "libopus", "audio/opus"),
        "ogg" => ("ogg", "libvorbis", "audio/ogg"),
        "flac" => ("flac", "flac", "audio/flac"),
        "aac" => ("adts", "aac", "audio/aac"),
        "wav" | "" => ("wav", "pcm_s16le", "audio/wav"),
        "pcm" => ("s16le", "pcm_s16le", "audio/pcm"),
        _ => return None,
    })
}

impl AudioEncoder for FfmpegEncoder {
    fn encode(
        &self,
        samples: &[f32],
        sample_rate: u32,
        channels: u16,
        format: &str,
    ) -> Result<SynthesizedAudio, String> {
        let (container, codec, mime) = format_mapping(format)
            .ok_or_else(|| FfmpegEncoderError::UnsupportedFormat(format.into()).to_string())?;

        // Serialize the f32 samples into 16-bit LE PCM
        // upfront — we need to hand contiguous bytes to
        // ffmpeg's stdin.
        let mut pcm: Vec<u8> = Vec::with_capacity(samples.len() * 2);
        for s in samples {
            let clipped = s.clamp(-1.0, 1.0);
            let i = (clipped * i16::MAX as f32) as i16;
            pcm.extend_from_slice(&i.to_le_bytes());
        }

        // Build the argv. Explicit stream configuration on
        // both sides — ffmpeg auto-detects otherwise but
        // being explicit avoids surprises.
        let mut cmd = Command::new(&self.config.binary);
        cmd.arg("-hide_banner")
            .arg("-loglevel")
            .arg("error");
        for a in &self.config.extra_input_args {
            cmd.arg(a);
        }
        cmd.arg("-f")
            .arg("s16le")
            .arg("-ar")
            .arg(sample_rate.to_string())
            .arg("-ac")
            .arg(channels.to_string())
            .arg("-i")
            .arg("-")
            .arg("-f")
            .arg(container)
            .arg("-c:a")
            .arg(codec);
        for a in &self.config.extra_output_args {
            cmd.arg(a);
        }
        // Output on stdout — the trailing "-" tells ffmpeg
        // to write to fd 1.
        cmd.arg("-");
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .map_err(|e| FfmpegEncoderError::Io(e).to_string())?;
        // Feed PCM to stdin in a scoped block so the pipe
        // closes and ffmpeg sees EOF before we wait().
        {
            let mut stdin = child
                .stdin
                .take()
                .ok_or_else(|| "ffmpeg stdin unavailable".to_string())?;
            stdin
                .write_all(&pcm)
                .map_err(|e| FfmpegEncoderError::Io(e).to_string())?;
        }
        let out = child
            .wait_with_output()
            .map_err(|e| FfmpegEncoderError::Io(e).to_string())?;
        if !out.status.success() {
            return Err(FfmpegEncoderError::Subprocess {
                status: out.status.code(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            }
            .to_string());
        }
        Ok(SynthesizedAudio {
            bytes: out.stdout,
            content_type: mime.into(),
        })
    }

    fn supported_formats(&self) -> Vec<&'static str> {
        vec!["mp3", "opus", "ogg", "flac", "aac", "wav", "pcm"]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_mapping_covers_known_tags() {
        for tag in ["mp3", "opus", "ogg", "flac", "aac", "wav", "pcm", ""] {
            let m = format_mapping(tag);
            assert!(m.is_some(), "no mapping for {tag:?}");
        }
    }

    #[test]
    fn format_mapping_returns_none_for_unknown_tag() {
        assert!(format_mapping("not-a-real-codec").is_none());
    }

    #[test]
    fn encode_unknown_format_returns_err_without_spawning_ffmpeg() {
        // A missing binary would normally IO-error; unknown
        // format short-circuits before we spawn. Point the
        // config at a definitely-missing binary to make sure
        // the "unknown format" branch fires first.
        let enc = FfmpegEncoder::new().with_binary("/definitely/not/a/real/binary");
        let err = enc.encode(&[0.0], 22050, 1, "not-a-real-codec").unwrap_err();
        assert!(err.contains("not-a-real-codec"), "err: {err}");
    }

    #[test]
    fn supported_formats_covers_the_common_codecs() {
        let f = FfmpegEncoder::new().supported_formats();
        for want in ["mp3", "opus", "flac", "aac", "wav", "pcm"] {
            assert!(f.contains(&want), "missing {want:?} in {f:?}");
        }
    }

    #[test]
    fn with_bitrate_appends_ba_flag() {
        let enc = FfmpegEncoder::new().with_bitrate("192k");
        assert_eq!(
            enc.config.extra_output_args,
            vec!["-b:a".to_string(), "192k".to_string()]
        );
    }

    /// Opt-in end-to-end. Requires `ffmpeg` on the PATH.
    #[test]
    #[ignore]
    fn encode_pcm_to_mp3_end_to_end() {
        let enc = FfmpegEncoder::new();
        if enc.probe().is_err() {
            eprintln!("skipping — ffmpeg not on PATH");
            return;
        }
        // 100 ms of a 440 Hz sine at 22050 Hz mono. Enough
        // for lame to produce at least one frame.
        let sample_rate = 22_050u32;
        let dur = 0.1f32;
        let n = (sample_rate as f32 * dur) as usize;
        let mut samples = Vec::with_capacity(n);
        for i in 0..n {
            let t = i as f32 / sample_rate as f32;
            samples.push((t * 440.0 * std::f32::consts::TAU).sin() * 0.3);
        }
        let out = enc.encode(&samples, sample_rate, 1, "mp3").expect("encode");
        assert_eq!(out.content_type, "audio/mpeg");
        // MP3 frame sync magic: 0xFF followed by 0xF? or
        // 0xE?. First frame typically starts within the
        // first 512 bytes (id3 header may precede).
        assert!(!out.bytes.is_empty(), "no mp3 bytes returned");
        let has_sync = out
            .bytes
            .windows(2)
            .any(|w| w[0] == 0xFF && (w[1] & 0xE0) == 0xE0);
        assert!(has_sync, "no mp3 frame sync found in output");
    }
}
