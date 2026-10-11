//! §74 runtime error taxonomy.
//!
//! Pipeline runtimes (Wasmtime-driven native, xet-wasm-driven
//! wasmos, browser-side) map their per-engine errors into
//! [`RuntimeError`] so downstream consumers see one taxonomy:
//! observability tags rate-limit by variant, diagnostics render
//! by category, retry policies decide by
//! [`Severity`] tier.
//!
//! Deliberately closed — new variants land only when a real
//! failure surface justifies one.  Custom carries a free-form
//! string as the escape hatch until the failure shape earns a
//! variant.

#![warn(missing_docs)]
#![forbid(unsafe_code)]

use core::fmt;

/// Severity classification for runtime errors.
///
/// Guides retry policy + observability behavior:
///
/// - [`Severity::Transient`] — try again may succeed.
/// - [`Severity::Permanent`] — deterministic; retrying without
///   config change won't help.
/// - [`Severity::Fatal`] — the runtime itself is unhealthy;
///   the whole pipeline should be torn down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
pub enum Severity {
    /// Retriable — network blip, rate limit, backoff-friendly.
    Transient,
    /// Deterministic — same input reproduces it; retrying won't
    /// help without changing config.
    Permanent,
    /// The runtime is unhealthy — the whole pipeline should be
    /// torn down.
    Fatal,
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Severity::Transient => "transient",
            Severity::Permanent => "permanent",
            Severity::Fatal => "fatal",
        })
    }
}

/// The canonical pipeline-runtime error taxonomy.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(tag = "kind", rename_all = "kebab-case"))]
#[non_exhaustive]
pub enum RuntimeError {
    /// A component requested a capability the pipeline didn't
    /// grant (§56).  Permanent — the grant set must widen.
    CapabilityDenied {
        /// Node id where the request originated.
        node: String,
        /// The capability that was denied.
        capability: String,
    },
    /// A resource limit was hit (memory, fuel, deadline
    /// budget).  Transient — a retry with a larger budget can
    /// succeed.
    ResourceExhausted {
        /// Node id where exhaustion happened.
        node: String,
        /// Free-form description of the limit
        /// (`"memory: 512 MiB"`, `"fuel: 10s"`, etc.).
        limit: String,
    },
    /// A wasm component trapped (unreachable, div-by-zero,
    /// out-of-bounds load).  Permanent — the component's bytes
    /// are the same on retry.
    ComponentTrap {
        /// Node id where the trap fired.
        node: String,
        /// The wasm-runtime message.  May be empty when the
        /// runtime didn't capture one.
        message: String,
    },
    /// A per-invocation deadline elapsed before the node
    /// completed.  Transient — a longer deadline may succeed.
    DeadlineExceeded {
        /// Node id whose invocation timed out.
        node: String,
        /// Deadline in milliseconds.
        deadline_ms: u32,
    },
    /// The pipeline was cancelled externally (parent stream
    /// closed, session torn down).  Not-an-error semantically
    /// but surfaced through the same taxonomy so observability
    /// sees a uniform close reason.  Permanent per-invocation;
    /// callers may restart the pipeline.
    Cancelled {
        /// Free-form cancellation reason.
        reason: String,
    },
    /// An adapter chain step failed.  Permanent — the chain
    /// itself needs to change.
    AdapterFailed {
        /// Node id inside the adapter chain.
        node: String,
        /// The adapter component id.
        adapter: String,
        /// Runtime error message.
        message: String,
    },
    /// Cross-node communication failed (channel closed, queue
    /// overflow that wasn't handled, backpressure timeout).
    /// Transient by default — the runtime may retry after a
    /// scheduler tick.
    Communication {
        /// Producer node id.
        source_node: String,
        /// Consumer node id.
        target_node: String,
        /// Free-form message.
        message: String,
    },
    /// A configuration value the runtime consumed at start-up
    /// was malformed.  Permanent — the config must change.
    Configuration {
        /// Free-form description of what was wrong.
        message: String,
    },
    /// Escape hatch for runtime-specific errors that don't yet
    /// fit a variant.  New variants land as demand emerges.
    Custom(String),
}

impl RuntimeError {
    /// Classify this variant into a [`Severity`].
    pub fn severity(&self) -> Severity {
        match self {
            RuntimeError::CapabilityDenied { .. } => Severity::Permanent,
            RuntimeError::ResourceExhausted { .. } => Severity::Transient,
            RuntimeError::ComponentTrap { .. } => Severity::Permanent,
            RuntimeError::DeadlineExceeded { .. } => Severity::Transient,
            RuntimeError::Cancelled { .. } => Severity::Permanent,
            RuntimeError::AdapterFailed { .. } => Severity::Permanent,
            RuntimeError::Communication { .. } => Severity::Transient,
            RuntimeError::Configuration { .. } => Severity::Permanent,
            RuntimeError::Custom(_) => Severity::Permanent,
        }
    }

    /// A short stable code observability layers group by
    /// (kebab-case matches serde's tag encoding).
    pub fn code(&self) -> &'static str {
        match self {
            RuntimeError::CapabilityDenied { .. } => "capability-denied",
            RuntimeError::ResourceExhausted { .. } => "resource-exhausted",
            RuntimeError::ComponentTrap { .. } => "component-trap",
            RuntimeError::DeadlineExceeded { .. } => "deadline-exceeded",
            RuntimeError::Cancelled { .. } => "cancelled",
            RuntimeError::AdapterFailed { .. } => "adapter-failed",
            RuntimeError::Communication { .. } => "communication",
            RuntimeError::Configuration { .. } => "configuration",
            RuntimeError::Custom(_) => "custom",
        }
    }
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RuntimeError::CapabilityDenied { node, capability } => write!(
                f,
                "node `{node}` denied capability `{capability}`"
            ),
            RuntimeError::ResourceExhausted { node, limit } => write!(
                f,
                "node `{node}` exhausted resource limit: {limit}"
            ),
            RuntimeError::ComponentTrap { node, message } => {
                write!(f, "node `{node}` trapped: {message}")
            }
            RuntimeError::DeadlineExceeded { node, deadline_ms } => write!(
                f,
                "node `{node}` exceeded {deadline_ms}ms deadline"
            ),
            RuntimeError::Cancelled { reason } => write!(f, "pipeline cancelled: {reason}"),
            RuntimeError::AdapterFailed { node, adapter, message } => write!(
                f,
                "adapter `{adapter}` at node `{node}` failed: {message}"
            ),
            RuntimeError::Communication { source_node, target_node, message } => write!(
                f,
                "edge `{source_node}` → `{target_node}` communication failed: {message}"
            ),
            RuntimeError::Configuration { message } => write!(f, "configuration: {message}"),
            RuntimeError::Custom(s) => write!(f, "{s}"),
        }
    }
}

impl std::error::Error for RuntimeError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn severity_default_pairing() {
        assert_eq!(
            RuntimeError::CapabilityDenied { node: "n".into(), capability: "c".into() }.severity(),
            Severity::Permanent,
        );
        assert_eq!(
            RuntimeError::ResourceExhausted { node: "n".into(), limit: "x".into() }.severity(),
            Severity::Transient,
        );
        assert_eq!(
            RuntimeError::ComponentTrap { node: "n".into(), message: "".into() }.severity(),
            Severity::Permanent,
        );
        assert_eq!(
            RuntimeError::DeadlineExceeded { node: "n".into(), deadline_ms: 1 }.severity(),
            Severity::Transient,
        );
        assert_eq!(
            RuntimeError::Communication {
                source_node: "s".into(),
                target_node: "t".into(),
                message: "".into(),
            }
            .severity(),
            Severity::Transient,
        );
    }

    #[test]
    fn code_matches_kebab_case() {
        assert_eq!(
            RuntimeError::CapabilityDenied { node: "n".into(), capability: "c".into() }.code(),
            "capability-denied",
        );
        assert_eq!(
            RuntimeError::Custom("weird".into()).code(),
            "custom",
        );
    }

    #[test]
    fn display_carries_key_fields() {
        let e = RuntimeError::CapabilityDenied {
            node: "detector".into(),
            capability: "host:camera@1.0.0".into(),
        };
        let s = format!("{e}");
        assert!(s.contains("detector"));
        assert!(s.contains("host:camera@1.0.0"));
    }

    #[test]
    fn severity_display_matches_kebab() {
        assert_eq!(format!("{}", Severity::Transient), "transient");
        assert_eq!(format!("{}", Severity::Permanent), "permanent");
        assert_eq!(format!("{}", Severity::Fatal), "fatal");
    }

    #[test]
    fn error_trait_impl_lets_it_box() {
        let e: Box<dyn std::error::Error> = Box::new(RuntimeError::Custom("test".into()));
        assert_eq!(format!("{e}"), "test");
    }

    #[test]
    fn adapter_failed_carries_adapter_id() {
        let e = RuntimeError::AdapterFailed {
            node: "n1".into(),
            adapter: "cognition:resize".into(),
            message: "boom".into(),
        };
        assert!(format!("{e}").contains("cognition:resize"));
    }
}
