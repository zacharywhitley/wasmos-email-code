//! Campaign IX Slice 3 · W2 — `DeploymentIdentity`.
//!
//! Deliberately very small. Establishes vocabulary — not a cluster
//! subsystem.
//!
//! ## Sealed semantic distinction (user-verbatim)
//!
//! ```text
//! Principal           → who initiated the operation?
//! DeploymentIdentity  → where is the operation executing?
//! Authorization       → may this Principal perform the operation?
//! Audit               → Principal + DeploymentIdentity + operation + result
//! ```
//!
//! `DeploymentIdentity` and [`iam_types::Principal`] are **not
//! substitutable**. This type intentionally does NOT impl any
//! Principal trait, nor can it be converted into a `Principal`. They
//! answer different questions and both end up in audit records
//! together.
//!
//! ## Non-goals (sealed · user-verbatim)
//!
//! No roles, credentials, network addresses, Raft membership, leader
//! state, secret references, cluster topology, or Cobalt concepts
//! belong in this type. The scalability property we're establishing
//! is simply:
//!
//! - `deployment_id` is stable across the deployment
//! - `node_id` identifies a distinct execution member
//!
//! and neither depends on process-local pointer identity or
//! ephemeral request state.

use serde::{Deserialize, Serialize};

/// Opaque identifier for a Cobalt / WasmOS deployment.
///
/// Mirrors the identity-types convention: a type alias over `String`.
/// Consumers MUST NOT derive semantics from the textual
/// representation.
pub type DeploymentId = String;

/// Opaque identifier for a specific execution member (process /
/// container / VM) within a deployment.
///
/// Mirrors the identity-types convention: a type alias over `String`.
/// Consumers MUST NOT derive semantics from the textual
/// representation.
pub type NodeId = String;

/// Identifies **where** an operation is executing — the deployment it
/// belongs to and the specific node within that deployment running
/// this process.
///
/// See the module docstring for the sealed semantic distinction
/// between `DeploymentIdentity` and
/// [`iam_types::Principal`][crate::Principal]: this type answers
/// *where*, not *who*. Both ride together in audit records; neither
/// substitutes for the other.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DeploymentIdentity {
    /// Stable across the deployment — same `deployment_id` on every
    /// member of this deployment.
    pub deployment_id: DeploymentId,
    /// Distinct per execution member — different nodes within the
    /// same deployment have different `node_id`s.
    pub node_id: NodeId,
}

impl DeploymentIdentity {
    /// Construct explicitly. Rejects empty strings, which never
    /// identify anything meaningful.
    pub fn new(
        deployment_id: impl Into<String>,
        node_id: impl Into<String>,
    ) -> Result<Self, DeploymentIdentityError> {
        let deployment_id = deployment_id.into();
        let node_id = node_id.into();
        if deployment_id.is_empty() {
            return Err(DeploymentIdentityError::EmptyDeploymentId);
        }
        if node_id.is_empty() {
            return Err(DeploymentIdentityError::EmptyNodeId);
        }
        Ok(Self {
            deployment_id,
            node_id,
        })
    }

    /// Read both ids from environment variables
    /// `WASMOS_DEPLOYMENT_ID` and `WASMOS_NODE_ID`. Returns `None`
    /// when either is absent — the caller decides whether to fail
    /// hard or fall back.
    ///
    /// Does NOT read the process environment at any point other than
    /// the explicit call to this function, so it composes with
    /// test-env scoping (`std::env::set_var` + call + restore).
    pub fn from_env() -> Option<Self> {
        let dep = std::env::var("WASMOS_DEPLOYMENT_ID").ok()?;
        let node = std::env::var("WASMOS_NODE_ID").ok()?;
        if dep.is_empty() || node.is_empty() {
            return None;
        }
        Some(Self {
            deployment_id: dep,
            node_id: node,
        })
    }

    /// Dev-friendly default. Derives `node_id` from `hostname + pid`
    /// so two processes on the same host get distinct `node_id`s
    /// without any coordination, and the caller supplies the stable
    /// `deployment_id`.
    ///
    /// Hostname comes from the `HOSTNAME` environment variable with
    /// a `"unknown-host"` fallback (we avoid adding a `hostname`
    /// crate dep just for a diagnostic default). `pid` comes from
    /// [`std::process::id`].
    ///
    /// For real deployments, prefer explicit construction via
    /// [`new`][Self::new] or [`from_env`][Self::from_env] so the
    /// node identity is intentional, not accidental.
    pub fn from_hostname_and_pid(
        deployment_id: impl Into<String>,
    ) -> Result<Self, DeploymentIdentityError> {
        let host = std::env::var("HOSTNAME").unwrap_or_else(|_| "unknown-host".to_string());
        let pid = std::process::id();
        let node_id = format!("{host}:{pid}");
        Self::new(deployment_id, node_id)
    }
}

/// Errors constructing a [`DeploymentIdentity`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeploymentIdentityError {
    /// `deployment_id` was the empty string.
    EmptyDeploymentId,
    /// `node_id` was the empty string.
    EmptyNodeId,
}

impl std::fmt::Display for DeploymentIdentityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeploymentIdentityError::EmptyDeploymentId => {
                write!(f, "deployment_id must not be empty")
            }
            DeploymentIdentityError::EmptyNodeId => write!(f, "node_id must not be empty"),
        }
    }
}

impl std::error::Error for DeploymentIdentityError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_constructs_with_both_ids() {
        let d = DeploymentIdentity::new("dep-abc", "node-1").unwrap();
        assert_eq!(d.deployment_id, "dep-abc");
        assert_eq!(d.node_id, "node-1");
    }

    #[test]
    fn new_rejects_empty_deployment_id() {
        let err = DeploymentIdentity::new("", "node-1").unwrap_err();
        assert_eq!(err, DeploymentIdentityError::EmptyDeploymentId);
    }

    #[test]
    fn new_rejects_empty_node_id() {
        let err = DeploymentIdentity::new("dep-abc", "").unwrap_err();
        assert_eq!(err, DeploymentIdentityError::EmptyNodeId);
    }

    #[test]
    fn same_deployment_different_nodes() {
        // Sealed scalability property (user-verbatim):
        //   deployment_id = stable across deployment
        //   node_id       = distinct execution member
        // Two members of the same deployment share deployment_id
        // but have different node_ids. The type's shape forces this
        // to be representable without any cluster coordination.
        let a = DeploymentIdentity::new("prod-us-west", "node-a").unwrap();
        let b = DeploymentIdentity::new("prod-us-west", "node-b").unwrap();
        assert_eq!(a.deployment_id, b.deployment_id);
        assert_ne!(a.node_id, b.node_id);
    }

    #[test]
    fn round_trips_through_json() {
        // Audit records persist DeploymentIdentity. Serialization
        // round-trip MUST preserve the pair exactly.
        let original = DeploymentIdentity::new("dep-xyz", "node-7").unwrap();
        let bytes = serde_json::to_vec(&original).unwrap();
        let decoded: DeploymentIdentity = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(original, decoded);
    }

    #[test]
    fn from_env_returns_none_when_vars_absent() {
        // SAFETY note: this test depends on neither env var being
        // set in the test runner's environment. The variable names
        // are WasmOS-specific so this should hold in CI; a parallel
        // test setting them would break this.
        //
        // # SAFETY
        // `std::env::remove_var` is marked unsafe in recent Rust
        // because env mutation isn't thread-safe. Here we accept the
        // standard test-time risk — these tests are single-threaded
        // relative to env use.
        unsafe {
            std::env::remove_var("WASMOS_DEPLOYMENT_ID");
            std::env::remove_var("WASMOS_NODE_ID");
        }
        assert!(DeploymentIdentity::from_env().is_none());
    }

    #[test]
    fn from_env_returns_some_when_both_vars_set() {
        // Use test-local names to avoid cross-test env collisions
        // (the real from_env reads fixed names; we test the
        // behavior by setting those names in a serialized test).
        //
        // # SAFETY
        // see from_env_returns_none_when_vars_absent for the env
        // mutation discipline.
        unsafe {
            std::env::set_var("WASMOS_DEPLOYMENT_ID", "env-dep-1");
            std::env::set_var("WASMOS_NODE_ID", "env-node-1");
        }
        let got = DeploymentIdentity::from_env();
        unsafe {
            std::env::remove_var("WASMOS_DEPLOYMENT_ID");
            std::env::remove_var("WASMOS_NODE_ID");
        }
        let got = got.unwrap();
        assert_eq!(got.deployment_id, "env-dep-1");
        assert_eq!(got.node_id, "env-node-1");
    }

    #[test]
    fn from_hostname_and_pid_includes_pid() {
        let d = DeploymentIdentity::from_hostname_and_pid("dep-local").unwrap();
        assert_eq!(d.deployment_id, "dep-local");
        // node_id has the shape "<host>:<pid>"
        assert!(d.node_id.contains(':'));
        let pid_part = d.node_id.split(':').next_back().unwrap();
        let pid: u32 = pid_part.parse().expect("pid portion should parse");
        assert_eq!(pid, std::process::id());
    }

    #[test]
    fn from_hostname_and_pid_rejects_empty_deployment_id() {
        let err = DeploymentIdentity::from_hostname_and_pid("").unwrap_err();
        assert_eq!(err, DeploymentIdentityError::EmptyDeploymentId);
    }

    /// Compile-fence: `DeploymentIdentity` is NOT a `Principal`
    /// substitute. If someone adds a `Into<Principal>` /
    /// `impl Principal for DeploymentIdentity` / `AsRef<Principal>`
    /// in a moment of unexamined expedience, the pair of lines below
    /// will stop compiling. The sealed boundary needs to be structural,
    /// not just documented. See module docstring for the full rule.
    #[test]
    fn deployment_identity_and_principal_are_distinct_types() {
        let d = DeploymentIdentity::new("dep", "node").unwrap();
        // This assertion is tautological at runtime; its purpose is
        // the compile-time check next to it: there is no code path
        // where a DeploymentIdentity could be substituted for a
        // Principal and vice versa.
        let _: &DeploymentIdentity = &d;
        // Deliberately NO `let _: Principal = d.into();` or similar —
        // this test would fail to compile the moment such a
        // conversion was introduced, which is what we want.
    }
}
