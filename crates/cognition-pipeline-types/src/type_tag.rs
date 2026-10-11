//! WIT-shaped structural identity of a pipeline edge (§9).
//!
//! Every producer or consumer port on a pipeline node MUST carry a
//! [`TypeTag`], and connecting two ports is legal iff
//! [`TypeTag::accepts`] returns [`Compatibility::Direct`] — or
//! iff the downstream adapter-registry search returns
//! [`Compatibility::Adaptable`] via
//! [`TypeTag::accepts_with_adapters`].
//!
//! [`Compatibility::Direct`]: crate::Compatibility::Direct
//! [`Compatibility::Adaptable`]: crate::Compatibility::Adaptable

use crate::adapter::AdapterLookup;
use crate::compatibility::{Compatibility, CompatibilityError};
use crate::semantic::SemanticMetadata;
use core::fmt;

/// A fully-qualified pipeline edge type.
///
/// Combines the three coordinates that pin down a WIT type (package
/// + interface + type name) with an optional semantic-metadata
/// rider (§10).
///
/// The package coordinate is a WIT package identifier
/// (`namespace:name@version`, e.g. `tegmentum:cognition-vision@1.0.0`),
/// carried verbatim so that VelaFlow palette filtering (§46) and
/// the wac-graph composition step can match against it without a
/// separate parse.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TypeTag {
    /// The WIT package this type comes from — `namespace:name@ver`
    /// verbatim.
    pub package: String,
    /// The interface inside that package (e.g. `types`, `detect`,
    /// `crop`).
    pub interface: String,
    /// The record / enum / variant / type-alias name inside the
    /// interface (e.g. `image`, `bounding-box`, `tensor`).
    pub name: String,
    /// Semantic attributes layered above the structural type (§10)
    /// — layout, colorspace, range, shape, domain.
    #[cfg_attr(feature = "serde", serde(default))]
    pub semantic: SemanticMetadata,
}

impl TypeTag {
    /// Construct a bare tag with default (fully-wildcard) semantic
    /// metadata.  Callers layering §10 attributes on top should
    /// mutate `.semantic` afterwards or build via the struct-literal
    /// form.
    pub fn new(
        package: impl Into<String>,
        interface: impl Into<String>,
        name: impl Into<String>,
    ) -> Self {
        Self {
            package: package.into(),
            interface: interface.into(),
            name: name.into(),
            semantic: SemanticMetadata::default(),
        }
    }

    /// The `package:interface/name` identity string (semantic
    /// metadata omitted).  This is the key adapter registries use to
    /// index adapters by `(from, to)`.
    pub fn structural_key(&self) -> String {
        format!("{}/{}/{}", self.package, self.interface, self.name)
    }

    /// Do the WIT-structural halves match?  Package + interface +
    /// name compared as opaque strings — WIT package identifiers
    /// already encode version in the tail, so version drift shows
    /// up as a structural mismatch here (an intentional strict
    /// default).
    pub fn structurally_equal(&self, other: &Self) -> bool {
        self.package == other.package
            && self.interface == other.interface
            && self.name == other.name
    }

    /// The compatibility engine (§11) without adapter search.
    ///
    /// Returns:
    ///
    /// - [`Compatibility::Direct`] when structural key + semantic
    ///   metadata both match,
    /// - [`Compatibility::Incompatible`] otherwise, with a structured
    ///   list of reasons enumerating every axis of divergence.
    ///
    /// This method never returns [`Compatibility::Adaptable`] — that
    /// variant is reserved for [`accepts_with_adapters`].  A caller
    /// with no adapter registry available (raw-IR consumer, unit
    /// test, WIT-only surface) uses this method.
    ///
    /// [`Compatibility::Direct`]: crate::Compatibility::Direct
    /// [`Compatibility::Incompatible`]: crate::Compatibility::Incompatible
    /// [`Compatibility::Adaptable`]: crate::Compatibility::Adaptable
    /// [`accepts_with_adapters`]: Self::accepts_with_adapters
    pub fn accepts(&self, other: &Self) -> Compatibility {
        let mut reasons = Vec::new();
        if self.package != other.package {
            reasons.push(CompatibilityError::PackageMismatch {
                producer: self.package.clone(),
                consumer: other.package.clone(),
            });
        }
        if self.interface != other.interface {
            reasons.push(CompatibilityError::InterfaceMismatch {
                producer: self.interface.clone(),
                consumer: other.interface.clone(),
            });
        }
        if self.name != other.name {
            reasons.push(CompatibilityError::NameMismatch {
                producer: self.name.clone(),
                consumer: other.name.clone(),
            });
        }
        reasons.extend(self.semantic.incompatibilities(&other.semantic));
        if reasons.is_empty() {
            Compatibility::Direct
        } else {
            Compatibility::Incompatible { reasons }
        }
    }

    /// [`accepts`] plus adapter search: if the direct check returns
    /// [`Compatibility::Incompatible`], consult `registry` for
    /// bridging paths.  When the registry returns at least one path,
    /// upgrade the answer to [`Compatibility::Adaptable`]; otherwise
    /// preserve the incompatibility reasons.
    ///
    /// The bounded shortest-path search implementation lives in the
    /// registry (§13); this method just glues the two surfaces
    /// together.
    ///
    /// [`accepts`]: Self::accepts
    /// [`Compatibility::Incompatible`]: crate::Compatibility::Incompatible
    /// [`Compatibility::Adaptable`]: crate::Compatibility::Adaptable
    pub fn accepts_with_adapters<L: AdapterLookup>(
        &self,
        other: &Self,
        registry: &L,
    ) -> Compatibility {
        match self.accepts(other) {
            Compatibility::Direct => Compatibility::Direct,
            Compatibility::Adaptable { candidates } => {
                Compatibility::Adaptable { candidates }
            }
            Compatibility::Incompatible { reasons } => {
                let candidates = registry.paths(self, other);
                if candidates.is_empty() {
                    Compatibility::Incompatible { reasons }
                } else {
                    Compatibility::Adaptable { candidates }
                }
            }
        }
    }
}

impl fmt::Display for TypeTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}#{}", self.package, self.interface, self.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantic::{ColorSpace, Layout, Range, SemanticMetadata};
    use crate::CompatibilityError;

    fn image_rgb_224_nchw() -> TypeTag {
        TypeTag {
            package: "tegmentum:cognition-vision@1.0.0".into(),
            interface: "types".into(),
            name: "tensor".into(),
            semantic: SemanticMetadata {
                layout: Layout::Nchw,
                color_space: ColorSpace::Rgb,
                range: Some(Range::UNIT),
                shape: vec![1, 3, 224, 224],
                domain: "image".into(),
            },
        }
    }

    #[test]
    fn identical_tags_produce_direct() {
        let a = image_rgb_224_nchw();
        let b = image_rgb_224_nchw();
        assert_eq!(a.accepts(&b), Compatibility::Direct);
    }

    #[test]
    fn wit_name_mismatch_is_reason_bearing_incompatible() {
        let mut a = image_rgb_224_nchw();
        let mut b = image_rgb_224_nchw();
        a.name = "image".into();
        b.name = "bounding-box".into();
        match a.accepts(&b) {
            Compatibility::Incompatible { reasons } => {
                assert!(reasons.iter().any(|r| matches!(r, CompatibilityError::NameMismatch { .. })));
            }
            other => panic!("expected Incompatible, got {other:?}"),
        }
    }

    #[test]
    fn semantic_only_mismatch_is_incompatible_not_direct() {
        let a = image_rgb_224_nchw();
        let mut b = image_rgb_224_nchw();
        b.semantic.layout = Layout::Nhwc;
        assert!(matches!(a.accepts(&b), Compatibility::Incompatible { .. }));
    }

    #[test]
    fn structural_key_omits_semantic_rider() {
        let mut a = image_rgb_224_nchw();
        let mut b = image_rgb_224_nchw();
        b.semantic.layout = Layout::Nhwc;
        assert_eq!(a.structural_key(), b.structural_key());
        a.name = "image".into();
        assert_ne!(a.structural_key(), b.structural_key());
    }

    #[test]
    fn accepts_with_adapters_returns_direct_without_consulting_registry() {
        struct PanicLookup;
        impl AdapterLookup for PanicLookup {
            fn paths(
                &self,
                _from: &TypeTag,
                _to: &TypeTag,
            ) -> Vec<crate::AdapterPath> {
                panic!("registry MUST NOT be consulted on the direct-match path");
            }
        }
        let a = image_rgb_224_nchw();
        let b = image_rgb_224_nchw();
        let compat = a.accepts_with_adapters(&b, &PanicLookup);
        assert_eq!(compat, Compatibility::Direct);
    }
}
