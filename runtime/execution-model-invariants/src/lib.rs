//! WasmOS Execution Model — invariant test suite (Slice 1d).
//!
//! The heavy lifting lives in `tests/*.rs`. This lib provides
//! the shared checker used by those tests + any downstream
//! adapter-specific invariant tests.
//!
//! See `docs/design/runtime-abstraction/wasmos-execution-model.md`
//! for the invariant statement (I13) and the reasoning behind
//! it.

pub mod live_instance;
pub use live_instance::{check_live_instance, InstanceCapabilities};

use wasmos_runtime_api::authority::{AuthorityGraph, GrantSource};

/// A capability held by a running instance, as reported by the
/// adapter under test. Invariant I13 requires every entry here
/// to be justified by an [`AuthorityGraph`] record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldCapability {
    /// Stable identity string — same shape as
    /// [`wasmos_runtime_api::authority::GrantRecord::identity`].
    pub identity: String,
}

impl HeldCapability {
    /// Construct a HeldCapability from any string-convertible
    /// identity.
    pub fn new(identity: impl Into<String>) -> Self {
        Self {
            identity: identity.into(),
        }
    }
}

/// Verdict of an invariant-I13 check against an
/// [`AuthorityGraph`] + a list of held capabilities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvariantI13Verdict {
    /// Every held capability was declared or transitively
    /// delegated on the graph. Invariant holds.
    Held,

    /// One or more held capabilities have no matching record
    /// on the graph. Names the offending identities.
    Violated {
        /// Every capability the instance holds that has no
        /// matching declared or delegated record on the
        /// [`AuthorityGraph`].
        unjustified: Vec<String>,
    },
}

/// Check invariant I13: every held capability must appear on
/// the [`AuthorityGraph`] as either declared or delegated.
///
/// The graph and the held-capability list come from different
/// sources — the graph is what the spec-builder recorded, the
/// held list is what the adapter reports the instance actually
/// has. A divergence means the adapter granted a capability
/// the spec never asked for (ambient authority — the invariant's
/// core concern) or the spec's grant path silently failed to
/// record.
pub fn check_invariant_i13(
    graph: &AuthorityGraph,
    held: &[HeldCapability],
) -> InvariantI13Verdict {
    let mut unjustified: Vec<String> = Vec::new();
    for cap in held {
        if !graph.contains(&cap.identity) {
            unjustified.push(cap.identity.clone());
        }
    }
    if unjustified.is_empty() {
        InvariantI13Verdict::Held
    } else {
        InvariantI13Verdict::Violated { unjustified }
    }
}

/// Diagnostic — separate the held capabilities into
/// (justified-by-declared, justified-by-delegated,
/// unjustified) buckets. Used by tests that want more than a
/// binary pass/fail.
pub fn categorise_held<'a>(
    graph: &AuthorityGraph,
    held: &'a [HeldCapability],
) -> HeldCategorisation<'a> {
    let mut declared = Vec::new();
    let mut delegated = Vec::new();
    let mut unjustified = Vec::new();
    for cap in held {
        let record = graph.records().iter().find(|r| r.identity == cap.identity);
        match record {
            Some(r) => match r.source {
                GrantSource::Declared => declared.push(cap),
                GrantSource::Delegated { .. } => delegated.push(cap),
            },
            None => unjustified.push(cap),
        }
    }
    HeldCategorisation {
        declared,
        delegated,
        unjustified,
    }
}

/// Result of [`categorise_held`] — three buckets over the
/// held-capability slice.
#[derive(Debug)]
pub struct HeldCategorisation<'a> {
    /// Held capabilities that appear on the graph as
    /// consumer-declared grants (the top of the chain).
    pub declared: Vec<&'a HeldCapability>,
    /// Held capabilities that appear on the graph as
    /// service-delegated grants (below the top).
    pub delegated: Vec<&'a HeldCapability>,
    /// Held capabilities that appear NOWHERE on the graph.
    /// Every entry here violates invariant I13.
    pub unjustified: Vec<&'a HeldCapability>,
}
