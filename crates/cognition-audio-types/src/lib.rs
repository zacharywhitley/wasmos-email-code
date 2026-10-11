//! Audio-domain type surface for the Cognition Component
//! Pipeline Framework §17 task interfaces.
//!
//! Sibling of `cognition-vision`, deliberately engine-neutral.
//! No dependency on any audio-model runtime — the types are the
//! WIT-shaped edge shapes consumers stamp against.

#![warn(missing_docs)]
#![forbid(unsafe_code)]

use core::fmt;

/// The WIT package identifier every type in this crate lives
/// under.
pub const PACKAGE: &str = "tegmentum:cognition-audio@0.1.0";

/// The WIT interface identifier that carries the types.
pub const INTERFACE: &str = "types";

/// PCM sample format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
#[non_exhaustive]
pub enum SampleFormat {
    /// Signed 16-bit PCM, native endian.
    S16,
    /// 32-bit float, `[-1.0, 1.0]` range.
    F32,
}

impl fmt::Display for SampleFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SampleFormat::S16 => "s16",
            SampleFormat::F32 => "f32",
        })
    }
}

/// A decoded audio frame — raw PCM samples.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Audio {
    /// Samples per second (44100, 48000, 16000).
    pub sample_rate: u32,
    /// Channel count (1 = mono, 2 = stereo).
    pub channels: u16,
    /// Sample format — S16 or F32.
    pub format: SampleFormat,
    /// Interleaved PCM samples.  Length = `frames * channels *
    /// bytes_per_sample(format)`.
    pub data: Vec<u8>,
}

impl Audio {
    /// Build the [`TypeTag`] for an audio edge
    /// (`pipeline-types`-gated).
    ///
    /// [`TypeTag`]: cognition_pipeline_types::TypeTag
    #[cfg(feature = "pipeline-types")]
    pub fn type_tag() -> cognition_pipeline_types::TypeTag {
        cognition_pipeline_types::TypeTag::new(PACKAGE, INTERFACE, "audio")
    }
}

/// One word in a transcript with timing + confidence.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Word {
    /// The word text.
    pub text: String,
    /// Start time in milliseconds from the audio's beginning.
    pub start_ms: u32,
    /// End time in milliseconds.
    pub end_ms: u32,
    /// Confidence in `[0.0, 1.0]`.
    pub confidence: f32,
}

/// Transcription output from an ASR model.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Transcript {
    /// The full transcribed text.
    pub text: String,
    /// Per-word timing + confidence.  May be empty when the
    /// model doesn't emit per-word timing.
    pub words: Vec<Word>,
    /// Language code (`"en-US"`, `"ja-JP"`).  Empty when
    /// unknown.
    pub language: String,
}

impl Transcript {
    /// Build the [`TypeTag`] for a transcript edge.
    #[cfg(feature = "pipeline-types")]
    pub fn type_tag() -> cognition_pipeline_types::TypeTag {
        cognition_pipeline_types::TypeTag::new(PACKAGE, INTERFACE, "transcript")
    }
}

/// Classification hit for audio classification (bark / speech /
/// music).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AudioClassification {
    /// Numeric class id — model argmax.
    pub class_id: u32,
    /// Human-readable label.
    pub label: String,
    /// Confidence in `[0.0, 1.0]`.
    pub score: f32,
}

/// Top-k audio classification result.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AudioClassificationList {
    /// Per-hit entries, typically ordered descending by score.
    pub classifications: Vec<AudioClassification>,
}

impl AudioClassificationList {
    /// Build the [`TypeTag`] for an audio-classification-list
    /// edge.
    #[cfg(feature = "pipeline-types")]
    pub fn type_tag() -> cognition_pipeline_types::TypeTag {
        cognition_pipeline_types::TypeTag::new(PACKAGE, INTERFACE, "audio-classification-list")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_format_display() {
        assert_eq!(format!("{}", SampleFormat::S16), "s16");
        assert_eq!(format!("{}", SampleFormat::F32), "f32");
    }

    #[test]
    fn transcript_default_is_empty() {
        let t = Transcript::default();
        assert!(t.text.is_empty());
        assert!(t.words.is_empty());
        assert!(t.language.is_empty());
    }

    #[cfg(feature = "pipeline-types")]
    #[test]
    fn type_tags_pin_package_and_name() {
        assert_eq!(Audio::type_tag().name, "audio");
        assert_eq!(Transcript::type_tag().name, "transcript");
        assert_eq!(
            AudioClassificationList::type_tag().name,
            "audio-classification-list"
        );
    }
}
