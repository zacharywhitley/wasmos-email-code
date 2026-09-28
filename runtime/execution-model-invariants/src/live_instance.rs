//! Slice 6 (2026-09-27) — invariant I13 mechanised against a
//! live instance.
//!
//! The Slice 1d checker takes a synthetic
//! `Vec<HeldCapability>` — useful for testing the graph
//! walk, but doesn't actually confirm what a running
//! wasmos instance holds. Slice 6 adds the seam that lets a
//! consumer wire a real instance's held capabilities into
//! the invariant check.
//!
//! ## Why a trait, not a Runtime API change
//!
//! Adding a `held_capabilities()` method to
//! [`wasmos_runtime_api::runtime::Instance`] would force
//! every adapter to implement it — a breaking change to the
//! object-safe trait surface. Instead we define
//! [`InstanceCapabilities`] here as an optional, consumer-side
//! contract. An adapter (or a consumer wrapping an Instance)
//! implements it once for its own type; the invariant test
//! runs the same walk over any type that satisfies the
//! contract.
//!
//! This keeps the runtime-api boundary stable while still
//! giving Slice 6 a real end-to-end test path.
//!
//! ## Shape
//!
//! ```ignore
//! use wasmos_execution_model_invariants::{
//!     check_live_instance, InstanceCapabilities, InvariantI13Verdict,
//! };
//! use wasmos_runtime_api::AuthorityGraph;
//!
//! struct MyInstance { /* … */ }
//!
//! impl InstanceCapabilities for MyInstance {
//!     fn held_capabilities(&self) -> Vec<HeldCapability> {
//!         // Ask the adapter (or the WASI ctx, or …) what
//!         // capabilities the running instance actually
//!         // holds today.
//!         self.walk_adapter_state()
//!     }
//! }
//!
//! let verdict = check_live_instance(&my_instance, &authority_graph);
//! assert_eq!(verdict, InvariantI13Verdict::Held);
//! ```

use wasmos_runtime_api::authority::AuthorityGraph;

use crate::{HeldCapability, InvariantI13Verdict, check_invariant_i13};

/// A type that can report the capabilities its instance holds
/// right now. Slice 6 opt-in contract for wiring invariant
/// I13's live-check against a real adapter.
///
/// Implementors typically walk the adapter's internal state
/// (wasmtime's `WasiCtx.env`, wamr-cm's registration map, a
/// consumer's own manifest) and translate each entry into a
/// [`HeldCapability`] whose identity matches the string a
/// [`ServiceGrant`] or [`InstanceGrant`] recorded on the
/// [`AuthorityGraph`].
///
/// [`ServiceGrant`]: wasmos_runtime_api::ServiceGrant
/// [`InstanceGrant`]: wasmos_runtime_api::InstanceGrant
pub trait InstanceCapabilities {
    /// The full list of capabilities this instance currently
    /// holds — WASI preopens, granted resource handles,
    /// active socket allowlist entries, transitively-delegated
    /// storage/network authority, everything. Consumers
    /// order the list however is convenient; the invariant
    /// check does not depend on order.
    fn held_capabilities(&self) -> alloc::vec::Vec<HeldCapability>;
}

extern crate alloc;

/// Check invariant I13 against a live instance: for every
/// [`HeldCapability`] the instance reports, the
/// [`AuthorityGraph`] must contain a matching record
/// (declared by the consumer OR delegated by a bound
/// service).
///
/// Sugar over [`check_invariant_i13`] that snapshots the
/// instance's state first.
pub fn check_live_instance<I: InstanceCapabilities>(
    instance: &I,
    authority: &AuthorityGraph,
) -> InvariantI13Verdict {
    check_invariant_i13(authority, &instance.held_capabilities())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HeldCapability, categorise_held};

    /// A test instance that holds an explicit list of caps.
    /// In real code this would be an adapter's Instance
    /// wrapper walking WASI ctx / resource table state.
    struct FakeInstance {
        held: alloc::vec::Vec<HeldCapability>,
    }
    impl InstanceCapabilities for FakeInstance {
        fn held_capabilities(&self) -> alloc::vec::Vec<HeldCapability> {
            self.held.clone()
        }
    }

    #[test]
    fn live_instance_with_declared_only_holds() {
        let mut graph = AuthorityGraph::new();
        graph.record_declared("network:api.example.com:443");
        let inst = FakeInstance {
            held: vec![HeldCapability::new("network:api.example.com:443")],
        };
        assert_eq!(
            check_live_instance(&inst, &graph),
            InvariantI13Verdict::Held
        );
    }

    #[test]
    fn live_instance_with_delegated_capability_holds() {
        let mut graph = AuthorityGraph::new();
        graph.record_declared("wasmos:sqlite/database:x");
        graph.record_delegated("storage:blob:x", "wasmos:sqlite/database:x");
        let inst = FakeInstance {
            held: vec![
                HeldCapability::new("wasmos:sqlite/database:x"),
                HeldCapability::new("storage:blob:x"),
            ],
        };
        assert_eq!(
            check_live_instance(&inst, &graph),
            InvariantI13Verdict::Held
        );
    }

    #[test]
    fn live_instance_with_ambient_capability_violates() {
        let mut graph = AuthorityGraph::new();
        graph.record_declared("network:example.com");
        // The instance reports a filesystem cap the spec
        // never granted — invariant I13 rejects it.
        let inst = FakeInstance {
            held: vec![
                HeldCapability::new("network:example.com"),
                HeldCapability::new("fs:preopen:/etc"),
            ],
        };
        match check_live_instance(&inst, &graph) {
            InvariantI13Verdict::Violated { unjustified } => {
                assert_eq!(unjustified, vec!["fs:preopen:/etc".to_string()]);
            }
            _ => panic!("must catch ambient filesystem"),
        }
    }

    #[test]
    fn live_instance_holds_when_empty_on_empty_graph() {
        let inst = FakeInstance { held: vec![] };
        let graph = AuthorityGraph::new();
        assert_eq!(
            check_live_instance(&inst, &graph),
            InvariantI13Verdict::Held
        );
    }

    #[test]
    fn categorise_over_live_instance_split_declared_and_delegated() {
        let mut graph = AuthorityGraph::new();
        graph.record_declared("service:a");
        graph.record_delegated("child:a", "service:a");
        let inst = FakeInstance {
            held: vec![
                HeldCapability::new("service:a"),
                HeldCapability::new("child:a"),
            ],
        };
        let held = inst.held_capabilities();
        let cats = categorise_held(&graph, &held);
        assert_eq!(cats.declared.len(), 1);
        assert_eq!(cats.delegated.len(), 1);
        assert!(cats.unjustified.is_empty());
    }
}
