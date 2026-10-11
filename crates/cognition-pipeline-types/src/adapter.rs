//! [`AdapterPath`] + [`AdapterStep`] — the payload
//! [`Compatibility::Adaptable`] carries, and the [`AdapterLookup`]
//! trait the compatibility engine consults to build one.
//!
//! The bounded shortest-path search that actually populates the
//! candidate list is #2 (§13) and lives in a sibling crate; this
//! module ships only the shapes.
//!
//! [`Compatibility::Adaptable`]: crate::Compatibility::Adaptable

use crate::type_tag::TypeTag;

/// One hop in an adapter chain.
///
/// Each step names the component (§8 component reference — a WIT
/// package + world coordinate) plus the input and output type tags
/// so a chain can be validated end-to-end without re-consulting the
/// registry.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AdapterStep {
    /// The component reference that implements this adapter,
    /// verbatim (e.g. `tegmentum:cognition/image-to-tensor`).
    pub component: String,
    /// The type this adapter accepts as input.
    pub from: TypeTag,
    /// The type this adapter produces as output.
    pub to: TypeTag,
}

/// An ordered chain of [`AdapterStep`]s from a producer type to a
/// consumer type.  A chain of length 0 is illegal in the wild (a
/// direct match wouldn't route through the registry) but is a
/// legitimate empty-set literal in tests.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AdapterPath {
    /// The steps of this chain, in producer-to-consumer order.
    pub steps: Vec<AdapterStep>,
}

impl AdapterPath {
    /// Build a chain from an owned step list.
    pub fn from_steps(steps: Vec<AdapterStep>) -> Self {
        Self { steps }
    }

    /// The type flowing INTO this chain — always the first step's
    /// `from`, or `None` when the chain is empty.
    pub fn source(&self) -> Option<&TypeTag> {
        self.steps.first().map(|s| &s.from)
    }

    /// The type flowing OUT of this chain — always the last step's
    /// `to`, or `None` when the chain is empty.
    pub fn sink(&self) -> Option<&TypeTag> {
        self.steps.last().map(|s| &s.to)
    }

    /// Structural check: does every step's `to` line up with the
    /// next step's `from`?  Doesn't consult semantic metadata (§10)
    /// — that's up to the search that built the chain.  Returns
    /// `true` for a zero- or one-step chain (vacuously well-formed).
    pub fn is_well_formed(&self) -> bool {
        self.steps
            .windows(2)
            .all(|w| w[0].to.structurally_equal(&w[1].from))
    }

    /// How many hops in this chain.
    pub fn hops(&self) -> usize {
        self.steps.len()
    }
}

/// The trait the adapter registry (§13) implements.  Consumed by
/// [`TypeTag::accepts_with_adapters`] so this crate can produce
/// [`Compatibility::Adaptable`] without depending on the registry
/// crate directly.
///
/// [`TypeTag::accepts_with_adapters`]: crate::TypeTag::accepts_with_adapters
/// [`Compatibility::Adaptable`]: crate::Compatibility::Adaptable
pub trait AdapterLookup {
    /// Every adapter chain from `from` to `to` that the registry
    /// can find within its bounded shortest-path envelope.  Empty
    /// vec = "no path found within the bound."
    fn paths(&self, from: &TypeTag, to: &TypeTag) -> Vec<AdapterPath>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image() -> TypeTag {
        TypeTag::new(
            "tegmentum:cognition-vision@1.0.0",
            "types",
            "image",
        )
    }

    fn tensor() -> TypeTag {
        TypeTag::new(
            "tegmentum:cognition-vision@1.0.0",
            "types",
            "tensor",
        )
    }

    fn feature_map() -> TypeTag {
        TypeTag::new(
            "tegmentum:cognition-vision@1.0.0",
            "types",
            "feature-map",
        )
    }

    #[test]
    fn well_formed_chain_transitions_align() {
        let path = AdapterPath::from_steps(vec![
            AdapterStep {
                component: "cognition:image-to-tensor".into(),
                from: image(),
                to: tensor(),
            },
            AdapterStep {
                component: "cognition:tensor-to-feature-map".into(),
                from: tensor(),
                to: feature_map(),
            },
        ]);
        assert!(path.is_well_formed());
        assert_eq!(path.source(), Some(&image()));
        assert_eq!(path.sink(), Some(&feature_map()));
        assert_eq!(path.hops(), 2);
    }

    #[test]
    fn misaligned_chain_is_not_well_formed() {
        let path = AdapterPath::from_steps(vec![
            AdapterStep {
                component: "cognition:image-to-tensor".into(),
                from: image(),
                to: tensor(),
            },
            AdapterStep {
                component: "cognition:image-to-feature-map".into(),
                from: image(), // MISALIGNED with previous .to = tensor
                to: feature_map(),
            },
        ]);
        assert!(!path.is_well_formed());
    }

    #[test]
    fn zero_step_chain_is_vacuously_well_formed() {
        let path = AdapterPath::default();
        assert!(path.is_well_formed());
        assert_eq!(path.source(), None);
        assert_eq!(path.sink(), None);
        assert_eq!(path.hops(), 0);
    }
}
