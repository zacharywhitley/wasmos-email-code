//! [`Compatibility`] and [`CompatibilityError`] — the enum surface
//! returned by [`TypeTag::accepts`] (§11).
//!
//! [`TypeTag::accepts`]: crate::TypeTag::accepts

use crate::adapter::AdapterPath;
use crate::semantic::{ColorSpace, Layout, Range};
use core::fmt;

/// Result of a compatibility check between two [`TypeTag`]s (§11).
///
/// The three variants correspond to the three answers the pipeline
/// resolver needs from the type system:
///
/// - Legal to connect as-is → [`Direct`](Self::Direct).
/// - Legal to connect *after* the user accepts one of the adapter
///   paths (§12 forbids silently inserting them) → [`Adaptable`](Self::Adaptable).
/// - Not legal to connect and no adapter path bridges the gap →
///   [`Incompatible`](Self::Incompatible).
///
/// The `reasons` payload on [`Incompatible`](Self::Incompatible)
/// carries structured detail so §32 diagnostics can render every
/// axis of divergence, not just "types don't match."
///
/// [`TypeTag`]: crate::TypeTag
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(tag = "kind", rename_all = "kebab-case"))]
pub enum Compatibility {
    /// Producer and consumer are directly compatible — the WIT
    /// structural halves are identical AND every set semantic
    /// attribute agrees.  No adapter needed.
    Direct,

    /// Direct match failed, but the adapter registry supplied one
    /// or more paths from producer to consumer.  The user MUST
    /// explicitly accept a path before it's inserted (§12
    /// no-silent-scaffolding).
    Adaptable {
        /// Every bridging adapter chain the registry could find,
        /// unranked.  Cost-based ranking is the caller's
        /// responsibility (§13's cost model — `cpu`, `allocation`,
        /// `loss`).  The registry MAY return the ranked list in
        /// cost-ascending order; this type doesn't require it.
        candidates: Vec<AdapterPath>,
    },

    /// Direct match failed AND no adapter path bridges the gap.
    /// The `reasons` list enumerates every axis of divergence
    /// (structural mismatch, semantic mismatch) so §32 diagnostics
    /// can render actionable feedback.
    Incompatible {
        /// Every reason the two tags fail to match.  Never empty
        /// (an empty reason list would collapse to
        /// [`Direct`](Self::Direct)).
        reasons: Vec<CompatibilityError>,
    },
}

impl Compatibility {
    /// Is this the direct-match variant?
    pub fn is_direct(&self) -> bool {
        matches!(self, Compatibility::Direct)
    }

    /// Is this the adapter-required variant?  Note that
    /// `is_adaptable()` returning `true` does NOT mean the
    /// connection is safe to make — the user must accept a specific
    /// path (§12).
    pub fn is_adaptable(&self) -> bool {
        matches!(self, Compatibility::Adaptable { .. })
    }

    /// Is this the no-connection-possible variant?
    pub fn is_incompatible(&self) -> bool {
        matches!(self, Compatibility::Incompatible { .. })
    }
}

/// A single reason two [`TypeTag`]s fail to match.  Structured so
/// downstream diagnostics (§32) can render actionable messages
/// without re-parsing free-form strings.
///
/// [`TypeTag`]: crate::TypeTag
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(tag = "kind", rename_all = "kebab-case"))]
#[non_exhaustive]
pub enum CompatibilityError {
    /// WIT packages differ (`tegmentum:cognition-vision@1.0.0` vs
    /// `mediapipe:vision@0.9.0`).  Version drift shows up here.
    PackageMismatch {
        /// Producer-side package.
        producer: String,
        /// Consumer-side package.
        consumer: String,
    },
    /// WIT interfaces differ within the same package.
    InterfaceMismatch {
        /// Producer-side interface.
        producer: String,
        /// Consumer-side interface.
        consumer: String,
    },
    /// The type name (record / enum / variant / alias) differs.
    NameMismatch {
        /// Producer-side type name.
        producer: String,
        /// Consumer-side type name.
        consumer: String,
    },
    /// Tensor layout differs (§10).
    LayoutMismatch {
        /// Producer-side layout.
        producer: Layout,
        /// Consumer-side layout.
        consumer: Layout,
    },
    /// Image colorspace differs (§10).
    ColorSpaceMismatch {
        /// Producer-side colorspace.
        producer: ColorSpace,
        /// Consumer-side colorspace.
        consumer: ColorSpace,
    },
    /// Normalized value range differs (§10).
    RangeMismatch {
        /// Producer-side range (`None` = unspecified).
        producer: Option<Range>,
        /// Consumer-side range (`None` = unspecified).
        consumer: Option<Range>,
    },
    /// Fixed tensor shape differs (§10).
    ShapeMismatch {
        /// Producer-side shape.
        producer: Vec<u32>,
        /// Consumer-side shape.
        consumer: Vec<u32>,
    },
    /// Semantic-domain hint differs.
    DomainMismatch {
        /// Producer-side domain.
        producer: String,
        /// Consumer-side domain.
        consumer: String,
    },
}

impl fmt::Display for CompatibilityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use CompatibilityError::*;
        match self {
            PackageMismatch { producer, consumer } => {
                write!(f, "package mismatch: producer={producer}, consumer={consumer}")
            }
            InterfaceMismatch { producer, consumer } => {
                write!(f, "interface mismatch: producer={producer}, consumer={consumer}")
            }
            NameMismatch { producer, consumer } => {
                write!(f, "type-name mismatch: producer={producer}, consumer={consumer}")
            }
            LayoutMismatch { producer, consumer } => {
                write!(f, "layout mismatch: producer={producer}, consumer={consumer}")
            }
            ColorSpaceMismatch { producer, consumer } => {
                write!(f, "colorspace mismatch: producer={producer}, consumer={consumer}")
            }
            RangeMismatch { producer, consumer } => {
                write!(f, "range mismatch: producer={producer:?}, consumer={consumer:?}")
            }
            ShapeMismatch { producer, consumer } => {
                write!(f, "shape mismatch: producer={producer:?}, consumer={consumer:?}")
            }
            DomainMismatch { producer, consumer } => {
                write!(f, "domain mismatch: producer={producer}, consumer={consumer}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_is_direct_only() {
        let c = Compatibility::Direct;
        assert!(c.is_direct());
        assert!(!c.is_adaptable());
        assert!(!c.is_incompatible());
    }

    #[test]
    fn adaptable_carries_paths() {
        let c = Compatibility::Adaptable {
            candidates: vec![AdapterPath::from_steps(vec![])],
        };
        assert!(c.is_adaptable());
    }

    #[test]
    fn error_display_is_actionable() {
        let e = CompatibilityError::LayoutMismatch {
            producer: Layout::Nchw,
            consumer: Layout::Nhwc,
        };
        let s = format!("{e}");
        assert!(s.contains("NCHW"));
        assert!(s.contains("NHWC"));
    }
}
