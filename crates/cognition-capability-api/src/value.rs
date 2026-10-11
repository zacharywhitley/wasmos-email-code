//! Semantic input types — spec §4.
//!
//! The [`Value`] enum is the top-level input handle for every
//! capability-API call.  Each arm carries semantic + physical
//! metadata (dimensions, format, dtype) alongside an opaque
//! [`Buffer`] handle.  The buffer is a view, not an owned blob —
//! zero-copy execution (spec §23) requires that the same
//! underlying memory can be CPU / GPU / shared-Wasm / mmap without
//! losing the type surface above it.
//!
//! Buffers here are byte-shaped.  Above them the enum arms carry
//! the *semantic* type (image dimensions, pixel format, audio
//! sample rate, tensor dtype+shape).  Adapters at the runtime
//! boundary (spec §19) translate between this semantic form and
//! the tensor form runtimes actually execute.

use bytes::Bytes;
use serde::{Deserialize, Serialize};

use crate::operation::Modality;

/// Opaque byte-shaped memory handle.  Owns cheap-to-clone
/// reference-counted bytes today; future revisions may extend the
/// enum with GPU / shared-memory / mmap arms without touching the
/// [`Value`] surface above.
///
/// The handle is deliberately shape-agnostic — the enclosing enum
/// arm ([`Image`], [`Audio`], [`Tensor`], ...) carries dimensions,
/// dtype, and format.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Buffer {
    /// Reference-counted host bytes.  Cheap to clone (Arc-shared).
    Host(Bytes),
    /// Placeholder — a caller-supplied identifier for a buffer
    /// that lives outside this process (device memory, shared
    /// memory region, memory-mapped file).  Adapters resolve to
    /// concrete storage at runtime; the API surface remains
    /// engine-agnostic.  The interned string is a scheme-qualified
    /// URI, e.g. `"gpu:1/tensor-3"` or `"shm:cog-42#offset=1024"`.
    External(String),
}

impl Buffer {
    /// Return a byte slice view of the buffer.  `External` handles
    /// return `None` — the caller is expected to resolve those via
    /// the runtime adapter (spec §19) rather than reading raw
    /// bytes from the semantic type.
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Buffer::Host(b) => Some(b.as_ref()),
            Buffer::External(_) => None,
        }
    }

    /// Byte length when known.  Returns `None` for `External`
    /// handles whose backing storage isn't accessible from the
    /// semantic-type layer.
    pub fn len(&self) -> Option<usize> {
        match self {
            Buffer::Host(b) => Some(b.len()),
            Buffer::External(_) => None,
        }
    }

    /// Convenience constructor from an owned byte vec.
    pub fn from_vec(v: Vec<u8>) -> Self {
        Buffer::Host(Bytes::from(v))
    }

    /// Convenience constructor from a `Bytes` handle without an
    /// intermediate copy.
    pub fn from_bytes(b: Bytes) -> Self {
        Buffer::Host(b)
    }
}

/// Pixel-encoding format for [`Image`] values.  Callers pick the
/// format they have on hand; adapters route conversions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PixelFormat {
    /// 8-bit-per-channel RGB, tightly packed, row-major.
    Rgb8,
    /// 8-bit-per-channel RGBA, tightly packed, row-major.
    Rgba8,
    /// 8-bit-per-channel BGR (OpenCV default).
    Bgr8,
    /// 8-bit-per-channel BGRA.
    Bgra8,
    /// 8-bit single-channel greyscale.
    Gray8,
    /// 16-bit single-channel greyscale (medical imaging default).
    Gray16,
    /// 32-bit float per channel (radiometric / HDR).
    Rgb32F,
    /// 32-bit float grayscale — depth maps, single-channel scalar
    /// fields.
    Gray32F,
}

/// Color-space annotation for [`Image`] values.  Metadata only —
/// pixels themselves live in `Buffer` in the declared
/// [`PixelFormat`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ColorSpace {
    /// sRGB with the standard transfer function (most consumer
    /// images).
    SRgb,
    /// Linear-light RGB (rendering / physically-based pipelines).
    LinearRgb,
    /// BT.709 (HD video).
    Bt709,
    /// BT.2020 (HDR / wide-gamut video).
    Bt2020,
    /// Unspecified color space — treat as sRGB unless the caller
    /// declares otherwise downstream.
    Unknown,
}

/// Human-language text — UTF-8, no format-specific structure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Text {
    /// The text content.
    pub content: String,
    /// Optional BCP-47 language tag (e.g. `"en"`, `"fr-CA"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

/// Raster image — spec §4 example.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Image {
    /// Pixel bytes in the declared [`PixelFormat`].
    pub data: Buffer,
    /// Pixel encoding.
    pub format: PixelFormat,
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Channel count (redundant with `format` for the built-in
    /// arms, but useful when `format` is `Extension`-shaped).
    pub channels: u16,
    /// Color space annotation.
    pub color_space: ColorSpace,
}

/// Time-domain audio.  Sample interleaving follows the standard
/// convention: for stereo, samples are `L R L R L R ...`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Audio {
    /// Raw sample bytes.  Sample width and float/int-ness are
    /// declared by `sample_format`.
    pub data: Buffer,
    /// Samples per second per channel (e.g. 16000, 22050, 44100,
    /// 48000).
    pub sample_rate: u32,
    /// Channel count (1 = mono, 2 = stereo, 6 = 5.1, ...).
    pub channels: u16,
    /// Sample-format wire tag.  Kept as an interned string rather
    /// than an enum to leave room for domain-specific formats
    /// (e.g. clinical `ECG-mV`).
    pub sample_format: String,
}

/// Video — sequence of frames + optional audio track.  Frame data
/// is compressed by default; adapters decode on demand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Video {
    /// Encoded video bytes (or raw frame stream for `raw` codecs).
    pub data: Buffer,
    /// Codec wire name (e.g. `"h264"`, `"h265"`, `"vp9"`, `"raw"`).
    pub codec: String,
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
    /// Frames per second — carried as a rational (num, den) pair to
    /// preserve exact NTSC rates like 30000/1001.
    pub fps: (u32, u32),
    /// Frame count when known ahead of time (streams may omit).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_count: Option<u32>,
    /// Optional embedded audio track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<Audio>,
}

/// Structured document — carries layout + text + optionally
/// embedded images.  Compressed bytes; adapters extract as needed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Document {
    /// Encoded document bytes.
    pub data: Buffer,
    /// MIME type — `application/pdf`, `text/html`,
    /// `application/vnd.openxmlformats-officedocument.wordprocessingml.document`,
    /// etc.
    pub mime: String,
    /// Optional page count when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pages: Option<u32>,
}

/// Rectangular tabular data — rows of typed cells.  Wire encoding
/// is opaque bytes with a MIME/format tag; adapters decode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Table {
    /// Encoded table bytes (CSV, Parquet, Arrow IPC, ...).
    pub data: Buffer,
    /// Wire format — `"csv"`, `"parquet"`, `"arrow-ipc"`.
    pub format: String,
    /// Optional row count when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<u32>,
    /// Optional column count when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cols: Option<u32>,
}

/// 3D volumetric data (CT / MR / occupancy grids).  Voxel data is
/// row-major z-slice-order by default.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Volume {
    /// Voxel bytes.
    pub data: Buffer,
    /// Voxel dtype wire name — `"u8"`, `"i16"`, `"f32"`, ...
    pub dtype: String,
    /// Extent along X.
    pub width: u32,
    /// Extent along Y.
    pub height: u32,
    /// Extent along Z.
    pub depth: u32,
    /// Voxel spacing (physical units per voxel) — carried as
    /// (dx, dy, dz).  DICOM / medical volumes rely on this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spacing: Option<(f32, f32, f32)>,
}

/// Raw tensor — escape hatch when the semantic input isn't
/// naturally one of the other modalities (e.g. a pre-tokenized
/// input vector).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tensor {
    /// Element bytes.  Layout is row-major by default.
    pub data: Buffer,
    /// Element dtype wire name — `"f32"`, `"f16"`, `"i32"`, `"u8"`.
    pub dtype: String,
    /// Shape (any rank).
    pub shape: Vec<u64>,
}

/// Structured data with a schema — records, graphs, JSON-shaped
/// values.  Wire encoding is JSON by default; other structured
/// formats declare their MIME/format tag.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructuredValue {
    /// Encoded structured payload.
    pub data: Buffer,
    /// Wire format — `"json"`, `"cbor"`, `"msgpack"`.
    pub format: String,
    /// Optional schema URI for validation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
}

/// Top-level input value for every capability-API call, spec §4.
///
/// Each arm carries the semantic + physical metadata specific to
/// its modality alongside an opaque [`Buffer`] handle.  The
/// [`Value::modality`] method routes an unknown value to its
/// modality enum for descriptor matching.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "modality", rename_all = "kebab-case")]
pub enum Value {
    /// Human-language text.
    Text(Text),
    /// Raster image.
    Image(Image),
    /// Time-domain audio.
    Audio(Audio),
    /// Sequence of frames + optional audio.
    Video(Video),
    /// Structured document (PDF/DOCX/HTML).
    Document(Document),
    /// Rectangular tabular data.
    Table(Table),
    /// 3D volumetric data.
    Volume(Volume),
    /// Raw tensor (escape hatch).
    Tensor(Tensor),
    /// Structured value with a schema.
    Structured(StructuredValue),
}

impl Value {
    /// The [`Modality`] this value belongs to.  Used by
    /// descriptor-matching to route candidate values to the right
    /// capability + adapter.
    ///
    /// Extension modalities (spec §3.2) don't appear in this enum
    /// today — they use one of the built-in arms as their carrier
    /// (`Image` for medical raster, `Volume` for CT/MR, `Audio`
    /// for waveforms) and register through the descriptor
    /// [`crate::descriptor::InputDescriptor::modality`] field
    /// instead.
    pub fn modality(&self) -> Modality {
        match self {
            Value::Text(_) => Modality::Text,
            Value::Image(_) => Modality::Image,
            Value::Audio(_) => Modality::Audio,
            Value::Video(_) => Modality::Video,
            Value::Document(_) => Modality::Document,
            Value::Table(_) => Modality::Table,
            Value::Volume(_) => Modality::Volume,
            Value::Tensor(_) => Modality::Tensor,
            Value::Structured(_) => Modality::Structured,
        }
    }
}

// ── Convenience `From` impls so callers can pass an owned
// semantic type wherever a `Value` is expected ────────────────
macro_rules! impl_from {
    ($($ty:ty => $arm:ident,)*) => {
        $(
            impl From<$ty> for Value {
                fn from(v: $ty) -> Self {
                    Value::$arm(v)
                }
            }
        )*
    };
}

impl_from! {
    Text          => Text,
    Image         => Image,
    Audio         => Audio,
    Video         => Video,
    Document      => Document,
    Table         => Table,
    Volume        => Volume,
    Tensor        => Tensor,
    StructuredValue => Structured,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_rgb_image() -> Image {
        Image {
            data: Buffer::from_vec(vec![255, 0, 0, 0, 255, 0, 0, 0, 255, 128, 128, 128]),
            format: PixelFormat::Rgb8,
            width: 2,
            height: 2,
            channels: 3,
            color_space: ColorSpace::SRgb,
        }
    }

    #[test]
    fn value_modality_routes_each_arm_to_its_enum() {
        let cases: Vec<(Value, Modality)> = vec![
            (Text { content: "hi".into(), language: None }.into(), Modality::Text),
            (tiny_rgb_image().into(), Modality::Image),
            (
                Tensor {
                    data: Buffer::from_vec(vec![0; 16]),
                    dtype: "f32".into(),
                    shape: vec![4],
                }
                .into(),
                Modality::Tensor,
            ),
        ];
        for (v, expected) in cases {
            assert_eq!(v.modality(), expected);
        }
    }

    #[test]
    fn buffer_as_bytes_returns_none_for_external_handles() {
        let ext = Buffer::External("gpu:1/tensor-3".into());
        assert!(ext.as_bytes().is_none());
        assert!(ext.len().is_none());
    }

    #[test]
    fn buffer_host_reports_byte_length() {
        let host = Buffer::from_vec(vec![1, 2, 3, 4, 5]);
        assert_eq!(host.len(), Some(5));
        assert_eq!(host.as_bytes(), Some(&[1u8, 2, 3, 4, 5][..]));
    }

    #[test]
    fn value_serde_round_trips_via_kebab_tag() {
        let img: Value = tiny_rgb_image().into();
        let json = serde_json::to_string(&img).unwrap();
        assert!(json.contains("\"modality\":\"image\""));
        let back: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(back, img);
    }

    #[test]
    fn text_language_is_optional_and_elides_when_absent() {
        let t = Text { content: "hello".into(), language: None };
        let json = serde_json::to_string(&t).unwrap();
        // Optional field with skip_serializing_if — absent in JSON
        // when None.
        assert!(!json.contains("language"));
        let back: Text = serde_json::from_str(&json).unwrap();
        assert_eq!(back, t);
    }
}
