//! [`ComponentPin`] and [`AdapterPin`] — the per-decision
//! entries a [`Lockfile`] carries.
//!
//! [`Lockfile`]: crate::Lockfile

use serde::{Deserialize, Serialize};

/// One pinned component — resolver decision for one node.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ComponentPin {
    /// Node identifier the pin applies to (matches
    /// [`Node::id`] in the source graph).
    ///
    /// [`Node::id`]: cognition_pipeline_validate::Node::id
    pub node_id: String,
    /// Component reference — the WIT coordinate the resolver
    /// picked.  Verbatim from
    /// [`ComponentDescriptor::id`](cognition_component_registry::ComponentDescriptor::id).
    pub component_id: String,
    /// Version string.  Free-form SemVer; the lockfile doesn't
    /// parse or compare it.
    pub version: String,
    /// Content-addressed digest pinning the exact wasm bytes.
    /// Reproducibility guarantee: a rebuild with this digest
    /// gets the same bytes.
    pub digest: String,
}

/// One pinned adapter chain — a bridging edge the resolver
/// escalated an Adaptable edge onto (§12 requires user
/// acceptance).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AdapterPin {
    /// Source node id of the bridged edge.
    pub source_node: String,
    /// Source port name.
    pub source_port: String,
    /// Target node id of the bridged edge.
    pub target_node: String,
    /// Target port name.
    pub target_port: String,
    /// Adapter component ids threaded end-to-end, in
    /// producer-to-consumer order.
    pub chain: Vec<String>,
}

impl ComponentPin {
    /// Convenience constructor.
    pub fn new(
        node_id: impl Into<String>,
        component_id: impl Into<String>,
        version: impl Into<String>,
        digest: impl Into<String>,
    ) -> Self {
        Self {
            node_id: node_id.into(),
            component_id: component_id.into(),
            version: version.into(),
            digest: digest.into(),
        }
    }
}

impl AdapterPin {
    /// Convenience constructor.
    pub fn new(
        source_node: impl Into<String>,
        source_port: impl Into<String>,
        target_node: impl Into<String>,
        target_port: impl Into<String>,
        chain: Vec<String>,
    ) -> Self {
        Self {
            source_node: source_node.into(),
            source_port: source_port.into(),
            target_node: target_node.into(),
            target_port: target_port.into(),
            chain,
        }
    }

    /// How many hops in this chain.
    pub fn hops(&self) -> usize {
        self.chain.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn component_pin_carries_every_field() {
        let p = ComponentPin::new("src", "cognition:decode", "1.0.0", "sha256:abc");
        assert_eq!(p.node_id, "src");
        assert_eq!(p.component_id, "cognition:decode");
        assert_eq!(p.version, "1.0.0");
        assert_eq!(p.digest, "sha256:abc");
    }

    #[test]
    fn adapter_pin_carries_chain_and_hops() {
        let p = AdapterPin::new(
            "a", "out", "b", "in",
            vec!["adapter-1".into(), "adapter-2".into()],
        );
        assert_eq!(p.hops(), 2);
        assert_eq!(p.chain[0], "adapter-1");
    }
}
