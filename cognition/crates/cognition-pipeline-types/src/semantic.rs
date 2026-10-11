//! Semantic metadata layered above WIT structural types (§10).
//!
//! WIT's `list<u8>` and `record image { ... }` fix the ABI contract,
//! but they don't distinguish NCHW from NHWC, RGB from BGR, or a
//! `[0, 1]` normalization from a `[-1, 1]` one.  Those attributes
//! are load-bearing for AI pipelines — connecting an NHWC-producing
//! decode stage to an NCHW-expecting inference stage would compile
//! but produce garbage.  Spec §10 requires the metadata participate
//! in compatibility checks; [`SemanticMetadata::compatible`]
//! implements that check.

use core::fmt;

/// Tensor layout in memory (§10).
///
/// This is the *canonical* set — vendor-specific layouts (Blocked,
/// Depthwise) are additive later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
#[non_exhaustive]
pub enum Layout {
    /// N=batch, C=channel, H=height, W=width.  PyTorch / ONNX / TVM
    /// default.
    Nchw,
    /// N=batch, H=height, W=width, C=channel.  TFLite / MediaPipe /
    /// LiteRT default.
    Nhwc,
    /// Not a tensor (image edges), or the metadata carrier
    /// deliberately declines to specify.
    None,
}

/// Colorspace of image edges (§10).
///
/// Encoded independently of pixel-format so that e.g. RGB8 and RGBA8
/// share `Rgb` while a BGR-swapped stage differs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
#[non_exhaustive]
pub enum ColorSpace {
    /// Standard red/green/blue.
    Rgb,
    /// Blue/green/red — OpenCV's native order.
    Bgr,
    /// Single-channel intensity.
    Gray,
    /// Y'CbCr (video).
    Ycbcr,
    /// Non-image (audio, generic tensor, text).
    None,
}

/// Value range for normalized tensors (§10).
///
/// Two floats picked so the [`PartialEq`] check is safe (both
/// endpoints exact, never derived from floating-point arithmetic).
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Range {
    /// Inclusive low endpoint (e.g. 0.0 or -1.0).
    pub low: f32,
    /// Inclusive high endpoint (e.g. 1.0 or 255.0).
    pub high: f32,
}

impl Range {
    /// `[0.0, 1.0]` — the standard normalized-image range.
    pub const UNIT: Range = Range { low: 0.0, high: 1.0 };
    /// `[-1.0, 1.0]` — the standard signed-symmetric range used by
    /// many vision backbones (ImageNet-style mean subtraction lands
    /// close to this after normalization).
    pub const SYMMETRIC: Range = Range { low: -1.0, high: 1.0 };
    /// `[0.0, 255.0]` — raw 8-bit pixel amplitudes with an f32
    /// carrier.
    pub const U8: Range = Range { low: 0.0, high: 255.0 };
}

/// The bundle of semantic attributes attached to a [`TypeTag`].
///
/// Every field is optional — a stage that genuinely doesn't care
/// about layout (e.g. a passthrough transport component) may leave
/// [`layout`] as [`Layout::None`], and the compatibility check
/// treats `None` on either side as "wildcard, do not compare."
///
/// [`TypeTag`]: crate::TypeTag
/// [`layout`]: Self::layout
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct SemanticMetadata {
    /// Tensor layout — [`Layout::None`] means "not applicable / do
    /// not compare."
    pub layout: Layout,
    /// Colorspace — [`ColorSpace::None`] means "not applicable / do
    /// not compare."
    pub color_space: ColorSpace,
    /// Value range — `None` means "do not compare."
    pub range: Option<Range>,
    /// Fixed spatial shape (e.g. `[1, 3, 224, 224]`).  Empty
    /// vec = "dynamic / do not compare."
    pub shape: Vec<u32>,
    /// Domain hint (e.g. `"image"`, `"audio"`, `"text"`) — free-form
    /// for now, tightened once §17 `cognition:vision` lands.  Empty
    /// string = "do not compare."
    pub domain: String,
}

impl Default for Layout {
    fn default() -> Self {
        Layout::None
    }
}

impl Default for ColorSpace {
    fn default() -> Self {
        ColorSpace::None
    }
}

impl SemanticMetadata {
    /// Are `self` (producer side) and `other` (consumer side)
    /// semantically compatible?
    ///
    /// Each field independently applies the rule:
    ///
    /// - Either side unset (`None` / empty) → skip the check.
    /// - Both sides set → they MUST match exactly.
    ///
    /// This is intentionally strict: `Rgb` producer against `Bgr`
    /// consumer returns `false`, and it's up to the adapter search
    /// (§13) to bridge the gap via a `channel-swap` component.
    pub fn compatible(&self, other: &Self) -> bool {
        self.layout_compatible(other)
            && self.color_space_compatible(other)
            && self.range_compatible(other)
            && self.shape_compatible(other)
            && self.domain_compatible(other)
    }

    /// Enumerate every reason `self` differs from `other`, for use
    /// as the `reasons` payload of
    /// [`Compatibility::Incompatible`](crate::Compatibility::Incompatible).
    /// Returns an empty vec when [`compatible`](Self::compatible)
    /// would return `true`.
    pub fn incompatibilities(&self, other: &Self) -> Vec<crate::CompatibilityError> {
        use crate::CompatibilityError as E;
        let mut out = Vec::new();
        if !self.layout_compatible(other) {
            out.push(E::LayoutMismatch {
                producer: self.layout,
                consumer: other.layout,
            });
        }
        if !self.color_space_compatible(other) {
            out.push(E::ColorSpaceMismatch {
                producer: self.color_space,
                consumer: other.color_space,
            });
        }
        if !self.range_compatible(other) {
            out.push(E::RangeMismatch {
                producer: self.range,
                consumer: other.range,
            });
        }
        if !self.shape_compatible(other) {
            out.push(E::ShapeMismatch {
                producer: self.shape.clone(),
                consumer: other.shape.clone(),
            });
        }
        if !self.domain_compatible(other) {
            out.push(E::DomainMismatch {
                producer: self.domain.clone(),
                consumer: other.domain.clone(),
            });
        }
        out
    }

    fn layout_compatible(&self, other: &Self) -> bool {
        matches!(self.layout, Layout::None)
            || matches!(other.layout, Layout::None)
            || self.layout == other.layout
    }

    fn color_space_compatible(&self, other: &Self) -> bool {
        matches!(self.color_space, ColorSpace::None)
            || matches!(other.color_space, ColorSpace::None)
            || self.color_space == other.color_space
    }

    fn range_compatible(&self, other: &Self) -> bool {
        match (self.range, other.range) {
            (None, _) | (_, None) => true,
            (Some(a), Some(b)) => a == b,
        }
    }

    fn shape_compatible(&self, other: &Self) -> bool {
        self.shape.is_empty() || other.shape.is_empty() || self.shape == other.shape
    }

    fn domain_compatible(&self, other: &Self) -> bool {
        self.domain.is_empty() || other.domain.is_empty() || self.domain == other.domain
    }
}

impl fmt::Display for Layout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Layout::Nchw => "NCHW",
            Layout::Nhwc => "NHWC",
            Layout::None => "unspecified",
        })
    }
}

impl fmt::Display for ColorSpace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ColorSpace::Rgb => "RGB",
            ColorSpace::Bgr => "BGR",
            ColorSpace::Gray => "GRAY",
            ColorSpace::Ycbcr => "YCbCr",
            ColorSpace::None => "unspecified",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_layout_matches_anything() {
        let a = SemanticMetadata { layout: Layout::Nchw, ..Default::default() };
        let b = SemanticMetadata::default();
        assert!(a.compatible(&b));
        assert!(b.compatible(&a));
    }

    #[test]
    fn different_layouts_are_incompatible() {
        let a = SemanticMetadata { layout: Layout::Nchw, ..Default::default() };
        let b = SemanticMetadata { layout: Layout::Nhwc, ..Default::default() };
        assert!(!a.compatible(&b));
    }

    #[test]
    fn incompatibilities_enumerates_multiple_axes() {
        let a = SemanticMetadata {
            layout: Layout::Nchw,
            color_space: ColorSpace::Rgb,
            range: Some(Range::UNIT),
            shape: vec![1, 3, 224, 224],
            domain: "image".into(),
        };
        let b = SemanticMetadata {
            layout: Layout::Nhwc,
            color_space: ColorSpace::Bgr,
            range: Some(Range::SYMMETRIC),
            shape: vec![1, 3, 448, 448],
            domain: "image".into(),
        };
        let reasons = a.incompatibilities(&b);
        assert_eq!(reasons.len(), 4, "expected layout+color+range+shape mismatches");
    }

    #[test]
    fn range_wildcard_side_matches_any_range() {
        let a = SemanticMetadata { range: Some(Range::UNIT), ..Default::default() };
        let b = SemanticMetadata { range: None, ..Default::default() };
        assert!(a.compatible(&b));
    }
}
