//! Stateful-node lifecycle types — §21.
//!
//! A pipeline graph node can be one of three lifecycle shapes:
//!
//! - [`NodeLifecycle::Function`] — stateless.  Invoked per
//!   sample with no state carried between invocations.
//!   Downstream can re-instantiate at will.
//! - [`NodeLifecycle::ResourceInstance`] — stateful.  One WIT
//!   `resource` per node, created on graph start, torn down on
//!   graph stop.  Runtime routes every invocation through the
//!   same instance so accumulated state (tracker id map, KV
//!   cache, rolling window buffer) survives.
//! - [`NodeLifecycle::StreamProcessor`] — stateful with implicit
//!   ordering.  The runtime feeds this node a `Sample<T>` at a
//!   time (per §23) and expects a `Sample<U>` back; internal
//!   state is preserved across the stream.  This is the shape
//!   MediaPipe stream calculators exhibit.
//!
//! Each shape carries different creation + destruction ordering
//! rules the runtime honors:
//!
//! - `Function` — created / destroyed with the graph, no
//!   guarantees about ordering vs peers (the runtime may lazily
//!   instantiate on first call).
//! - `ResourceInstance` — created BEFORE the graph's first
//!   sample flows; destroyed AFTER the last downstream stage
//!   drains.  Constructor may fail; a construction error
//!   surfaces as a §32 diagnostic at graph-start time.
//! - `StreamProcessor` — created BEFORE the stream begins;
//!   receives an ordered flush signal ahead of destruction so
//!   in-flight state (e.g. a partial window's samples) can
//!   drain.  Destroyed AFTER downstream drains + flush completes.

use core::fmt;

/// The three lifecycle shapes a graph node can take (§21).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
#[non_exhaustive]
pub enum NodeLifecycle {
    /// Stateless — invoked per sample, no state between calls.
    Function,
    /// Stateful — one instance per node, alive for the graph's
    /// lifetime, receives every invocation.
    ResourceInstance,
    /// Stateful stream — the runtime feeds samples in order and
    /// respects a flush signal before teardown.
    StreamProcessor,
}

impl Default for NodeLifecycle {
    fn default() -> Self {
        NodeLifecycle::Function
    }
}

impl fmt::Display for NodeLifecycle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            NodeLifecycle::Function => "function",
            NodeLifecycle::ResourceInstance => "resource-instance",
            NodeLifecycle::StreamProcessor => "stream-processor",
        })
    }
}

impl NodeLifecycle {
    /// Does this lifecycle require the runtime to preserve state
    /// across invocations?  `Function` returns `false`; the
    /// other two return `true`.
    pub fn is_stateful(&self) -> bool {
        !matches!(self, NodeLifecycle::Function)
    }

    /// Does this lifecycle require an ordered flush signal
    /// before destruction?  Only `StreamProcessor` — the other
    /// two tear down immediately after the last sample.
    pub fn requires_flush(&self) -> bool {
        matches!(self, NodeLifecycle::StreamProcessor)
    }
}

/// Per-node lifecycle spec — the metadata a graph node carries
/// so the runtime knows how to instantiate + drive it.
///
/// This is the annotation the pipeline resolver stamps on a
/// node after consulting the component registry
/// (§14 ComponentDescriptor implementation-metadata).  A
/// resource-instance component contributes
/// [`NodeLifecycle::ResourceInstance`]; a stream calculator
/// contributes [`NodeLifecycle::StreamProcessor`]; every other
/// component defaults to [`NodeLifecycle::Function`].
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct StatefulNodeSpec {
    /// The lifecycle shape (§21).
    pub lifecycle: NodeLifecycle,
    /// The WIT resource type this node instantiates (empty when
    /// [`lifecycle`] is `Function`; a `namespace:package/interface/resource`
    /// coordinate when it's `ResourceInstance` or
    /// `StreamProcessor`).  Used by the runtime to route
    /// resource-handle imports.
    ///
    /// [`lifecycle`]: Self::lifecycle
    #[cfg_attr(feature = "serde", serde(default))]
    pub resource_type: String,
    /// Does the constructor accept a config record?  Some
    /// resources are parameterless (`constructor()`); others
    /// take a `config` record specific to that resource type.
    /// A `true` here signals the runtime to plumb a config
    /// side-packet into the constructor call.
    #[cfg_attr(feature = "serde", serde(default))]
    pub takes_config: bool,
}

impl Default for StatefulNodeSpec {
    /// Default is the stateless case: `Function` lifecycle, no
    /// resource type, no config.
    fn default() -> Self {
        Self {
            lifecycle: NodeLifecycle::Function,
            resource_type: String::new(),
            takes_config: false,
        }
    }
}

impl StatefulNodeSpec {
    /// Build a stateless-function spec.
    pub fn function() -> Self {
        Self::default()
    }

    /// Build a resource-instance spec pointing at the given WIT
    /// resource type.  Assumes no config record — set
    /// [`takes_config`](Self::takes_config) afterward when the
    /// resource does take one.
    pub fn resource(resource_type: impl Into<String>) -> Self {
        Self {
            lifecycle: NodeLifecycle::ResourceInstance,
            resource_type: resource_type.into(),
            takes_config: false,
        }
    }

    /// Build a stream-processor spec pointing at the given WIT
    /// resource type.
    pub fn stream_processor(resource_type: impl Into<String>) -> Self {
        Self {
            lifecycle: NodeLifecycle::StreamProcessor,
            resource_type: resource_type.into(),
            takes_config: false,
        }
    }

    /// Mark this spec as taking a constructor config, for
    /// chained builder usage.
    pub fn with_config(mut self) -> Self {
        self.takes_config = true;
        self
    }

    /// Well-formedness check: a stateful lifecycle MUST name a
    /// resource type; a stateless one MUST NOT.
    pub fn is_valid(&self) -> bool {
        match self.lifecycle {
            NodeLifecycle::Function => self.resource_type.is_empty() && !self.takes_config,
            NodeLifecycle::ResourceInstance | NodeLifecycle::StreamProcessor => {
                !self.resource_type.is_empty()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn function_default_is_stateless_and_flushless() {
        let f = StatefulNodeSpec::function();
        assert_eq!(f.lifecycle, NodeLifecycle::Function);
        assert!(!f.lifecycle.is_stateful());
        assert!(!f.lifecycle.requires_flush());
        assert!(f.is_valid());
    }

    #[test]
    fn resource_instance_is_stateful_but_no_flush() {
        let r = StatefulNodeSpec::resource("cognition:tracker/hand-tracker");
        assert!(r.lifecycle.is_stateful());
        assert!(!r.lifecycle.requires_flush());
        assert!(r.is_valid());
    }

    #[test]
    fn stream_processor_is_stateful_and_flushes() {
        let s = StatefulNodeSpec::stream_processor("cognition:window/rolling-window");
        assert!(s.lifecycle.is_stateful());
        assert!(s.lifecycle.requires_flush());
        assert!(s.is_valid());
    }

    #[test]
    fn stateful_without_resource_type_is_invalid() {
        let s = StatefulNodeSpec {
            lifecycle: NodeLifecycle::ResourceInstance,
            resource_type: String::new(),
            takes_config: false,
        };
        assert!(!s.is_valid());
    }

    #[test]
    fn function_with_resource_type_is_invalid() {
        let s = StatefulNodeSpec {
            lifecycle: NodeLifecycle::Function,
            resource_type: "cognition:tracker/hand".into(),
            takes_config: false,
        };
        assert!(!s.is_valid());
    }

    #[test]
    fn function_with_config_is_invalid() {
        let s = StatefulNodeSpec {
            lifecycle: NodeLifecycle::Function,
            resource_type: String::new(),
            takes_config: true,
        };
        assert!(!s.is_valid());
    }

    #[test]
    fn with_config_builder_flips_flag() {
        let s = StatefulNodeSpec::resource("cognition:tracker/hand").with_config();
        assert!(s.takes_config);
        assert!(s.is_valid());
    }

    #[test]
    fn lifecycle_display_matches_kebab() {
        assert_eq!(format!("{}", NodeLifecycle::Function), "function");
        assert_eq!(format!("{}", NodeLifecycle::ResourceInstance), "resource-instance");
        assert_eq!(format!("{}", NodeLifecycle::StreamProcessor), "stream-processor");
    }
}
