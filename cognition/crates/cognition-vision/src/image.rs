//! [`Image`] and [`PixelFormat`] — the vision-pipeline edge type
//! for raw or decoded frames.
//!
//! Deliberately structural: `width` × `height` × `format` fixes
//! the shape and `data` carries the pixel bytes verbatim.
//! Semantic attributes that the pipeline resolver needs (RGB vs
//! BGR, sRGB vs linear) live either in the pixel format enum here
//! or in the compatibility engine's semantic-metadata rider on
//! the [`TypeTag`] this record is stamped with.
//!
//! [`TypeTag`]: cognition_pipeline_types::TypeTag

use core::fmt;

/// The one-byte channel layout of a decoded image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
#[non_exhaustive]
pub enum PixelFormat {
    /// 8-bit red / green / blue.
    Rgb8,
    /// 8-bit red / green / blue / alpha.
    Rgba8,
    /// 8-bit single-channel intensity.
    Gray8,
    /// 16-bit single-channel intensity (depth maps, medical
    /// imaging).
    Gray16,
    /// 8-bit blue / green / red — OpenCV's native order.  Kept
    /// distinct from `Rgb8` so the pipeline resolver flags a
    /// producer/consumer mismatch instead of silently swapping
    /// channels.
    Bgr8,
}

impl fmt::Display for PixelFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            PixelFormat::Rgb8 => "rgb8",
            PixelFormat::Rgba8 => "rgba8",
            PixelFormat::Gray8 => "gray8",
            PixelFormat::Gray16 => "gray16",
            PixelFormat::Bgr8 => "bgr8",
        })
    }
}

impl PixelFormat {
    /// Byte width of one pixel in this format.  Useful for
    /// stride / length checks in `Image::validate`.
    pub fn bytes_per_pixel(&self) -> u32 {
        match self {
            PixelFormat::Rgb8 | PixelFormat::Bgr8 => 3,
            PixelFormat::Rgba8 => 4,
            PixelFormat::Gray8 => 1,
            PixelFormat::Gray16 => 2,
        }
    }
}

/// A decoded 2D image.  The `data` vector holds `width * height *
/// bytes_per_pixel(format)` bytes in row-major order.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Image {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Channel layout.
    pub format: PixelFormat,
    /// Row-major pixel bytes; exactly `width * height *
    /// format.bytes_per_pixel()` long.  Held as `Vec<u8>` on the
    /// native side; the WIT boundary lifts it as `list<u8>`.
    pub data: Vec<u8>,
}

impl Image {
    /// Construct an image, validating the buffer length matches
    /// the declared shape + format.  Returns `Err` with the
    /// expected vs actual length on mismatch so callers can
    /// surface an actionable error.
    pub fn new(
        width: u32,
        height: u32,
        format: PixelFormat,
        data: Vec<u8>,
    ) -> Result<Self, ImageLengthError> {
        let expected = width as usize
            * height as usize
            * format.bytes_per_pixel() as usize;
        if data.len() != expected {
            return Err(ImageLengthError {
                expected,
                actual: data.len(),
            });
        }
        Ok(Self { width, height, format, data })
    }

    /// The expected buffer length for `width * height * format`.
    /// Doesn't allocate.
    pub fn expected_length(width: u32, height: u32, format: PixelFormat) -> usize {
        width as usize * height as usize * format.bytes_per_pixel() as usize
    }

    /// Check the invariant post-construction — the `data`
    /// vector's length equals `expected_length(width, height,
    /// format)`.  Cheap; call after mutating `data` in place.
    pub fn is_well_formed(&self) -> bool {
        self.data.len() == Self::expected_length(self.width, self.height, self.format)
    }

    /// Build the [`TypeTag`] representing an `Image` edge in a
    /// pipeline graph (feature-gated: `pipeline-types`).
    #[cfg(feature = "pipeline-types")]
    pub fn type_tag() -> cognition_pipeline_types::TypeTag {
        cognition_pipeline_types::TypeTag::new(
            crate::PACKAGE,
            crate::INTERFACE,
            "image",
        )
    }
}

/// The buffer length passed to [`Image::new`] didn't match the
/// expected `width * height * format.bytes_per_pixel()`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageLengthError {
    /// Length the width × height × bytes-per-pixel product
    /// demanded.
    pub expected: usize,
    /// Length actually supplied.
    pub actual: usize,
}

impl fmt::Display for ImageLengthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "image buffer length mismatch: expected {} bytes, got {}",
            self.expected, self.actual
        )
    }
}

impl std::error::Error for ImageLengthError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn well_formed_rgb_image_round_trips() {
        let img = Image::new(2, 3, PixelFormat::Rgb8, vec![0; 2 * 3 * 3]).unwrap();
        assert!(img.is_well_formed());
        assert_eq!(img.width, 2);
        assert_eq!(img.height, 3);
    }

    #[test]
    fn wrong_length_rejected() {
        let e = Image::new(2, 3, PixelFormat::Rgb8, vec![0; 5]).unwrap_err();
        assert_eq!(e.expected, 18);
        assert_eq!(e.actual, 5);
    }

    #[test]
    fn bytes_per_pixel_matches_channel_count() {
        assert_eq!(PixelFormat::Rgb8.bytes_per_pixel(), 3);
        assert_eq!(PixelFormat::Rgba8.bytes_per_pixel(), 4);
        assert_eq!(PixelFormat::Gray8.bytes_per_pixel(), 1);
        assert_eq!(PixelFormat::Gray16.bytes_per_pixel(), 2);
        assert_eq!(PixelFormat::Bgr8.bytes_per_pixel(), 3);
    }

    #[cfg(feature = "pipeline-types")]
    #[test]
    fn type_tag_pins_package_and_name() {
        let t = Image::type_tag();
        assert_eq!(t.package, "tegmentum:cognition-vision@1.0.0");
        assert_eq!(t.interface, "types");
        assert_eq!(t.name, "image");
    }
}
