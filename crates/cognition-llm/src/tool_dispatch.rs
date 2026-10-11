//! Tool-call dispatch — §19 of docs/spec/cognition-llm-runtime.md.
//!
//! The types (`Tool`, `ToolCallEvent`, `ToolResult`) shipped in
//! Phase 0 WIT + the Rust surface — this module is the dispatch
//! loop that reads a stream of `ToolCallEvent`s off a Backend's
//! generation, invokes each tool via a `ToolDispatcher`
//! (caller-supplied), and feeds `ToolResult`s back into the
//! conversation for the next generation turn.
//!
//! # Capability policy
//!
//! The spec calls for WasmOS-capability-secured dispatch — the
//! runtime consults a capability set before invoking a tool, so
//! a caller who granted the model access to `file-search` but
//! not `network-request` can't have a smuggled network-request
//! tool call execute.  This module ships the surface:
//!
//! - `ToolPolicy` — decides whether a specific tool call is
//!   allowed at execution time, given the tool's declared
//!   permissions (`Permission` from `cognition_manifest`).
//! - `ToolDispatcher` trait — the actual invocation.  A native
//!   host implements it directly; a WasmOS-shielded runtime
//!   wraps its own dispatch under the policy check.
//!
//! Neither the caller's tool implementations nor WasmOS's own
//! capability enforcement live here — this crate provides the
//! shape, not the wire.

use crate::types::{Tool, ToolCallEvent, ToolResult};

/// Result of a policy check for one tool call.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PolicyDecision {
    /// Tool call is allowed to execute.
    Allow,
    /// Tool call is denied — carries the reason to be surfaced
    /// to the model / user.  Consumers typically produce a
    /// `ToolResult` with the reason in the payload so the model
    /// can react (retry with different args, ask the user, ...).
    Deny { reason: String },
}

/// The policy trait — inspects tool + call + caller context,
/// returns an Allow / Deny decision.  Runtime consults this
/// BEFORE invoking the tool.
pub trait ToolPolicy: Send + Sync {
    /// Decide whether `call` on `tool` is allowed.  The
    /// implementation typically:
    /// 1. Looks up the tool's declared `Permission` set on the
    ///    pipeline manifest's `stage_permissions`.
    /// 2. Checks the caller's granted capability set.
    /// 3. Returns Allow if every declared permission is granted,
    ///    Deny with a specific reason otherwise.
    fn decide(&self, tool: &Tool, call: &ToolCallEvent) -> PolicyDecision;
}

/// Grant-everything policy — allows every tool call.  Useful
/// for tests + trusted-caller scenarios; NOT the default for
/// production.  Explicit opt-in.
#[derive(Copy, Clone, Debug, Default)]
pub struct AllowAllPolicy;

impl ToolPolicy for AllowAllPolicy {
    fn decide(&self, _tool: &Tool, _call: &ToolCallEvent) -> PolicyDecision {
        PolicyDecision::Allow
    }
}

/// Deny-everything policy — refuses every tool call with a
/// caller-supplied reason.  Useful for pipelines that shipped
/// tool declarations for future use but shouldn't fire them
/// today; also the safe default before a caller has wired their
/// own policy.
#[derive(Clone, Debug)]
pub struct DenyAllPolicy {
    pub reason: String,
}

impl DenyAllPolicy {
    pub fn new(reason: impl Into<String>) -> Self {
        Self { reason: reason.into() }
    }
}

impl ToolPolicy for DenyAllPolicy {
    fn decide(&self, _tool: &Tool, _call: &ToolCallEvent) -> PolicyDecision {
        PolicyDecision::Deny { reason: self.reason.clone() }
    }
}

/// Allow-listed policy — allows every tool whose name is in
/// the allowed set; denies everything else.  Typical
/// production shape: pipeline authors declare which tools the
/// model may reach for.
#[derive(Clone, Debug, Default)]
pub struct AllowListPolicy {
    allowed: std::collections::BTreeSet<String>,
}

impl AllowListPolicy {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn allow(mut self, name: impl Into<String>) -> Self {
        self.allowed.insert(name.into());
        self
    }

    pub fn allow_many(mut self, names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        for n in names {
            self.allowed.insert(n.into());
        }
        self
    }

    pub fn is_allowed(&self, name: &str) -> bool {
        self.allowed.contains(name)
    }
}

impl ToolPolicy for AllowListPolicy {
    fn decide(&self, _tool: &Tool, call: &ToolCallEvent) -> PolicyDecision {
        if self.allowed.contains(&call.name) {
            PolicyDecision::Allow
        } else {
            PolicyDecision::Deny {
                reason: format!(
                    "tool {:?} not on allow-list ({} allowed: {})",
                    call.name,
                    self.allowed.len(),
                    self.allowed
                        .iter()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", "),
                ),
            }
        }
    }
}

/// The invocation trait — actually runs a tool call.  A native
/// host wires this to whatever tool implementations are in the
/// process (a `BTreeMap<String, Box<dyn Fn(bytes) -> bytes>>`
/// pattern is typical).  A WasmOS-shielded runtime wraps its
/// own dispatch under the `dispatch_with_policy` helper below
/// so policy always fires before invocation.
pub trait ToolDispatcher: Send + Sync {
    /// Invoke `call` and return the result.  Implementations
    /// convert the raw `arguments: Vec<u8>` into the tool's
    /// expected shape, invoke, marshal the response back.
    fn invoke(&self, tool: &Tool, call: &ToolCallEvent) -> ToolResult;
}

/// Convenience wrapper: run the policy first, then invoke the
/// dispatcher only if the policy allows.  A denied call
/// produces a `ToolResult` carrying the deny reason in the
/// payload so the model can react.
pub fn dispatch_with_policy(
    policy: &dyn ToolPolicy,
    dispatcher: &dyn ToolDispatcher,
    tool: &Tool,
    call: &ToolCallEvent,
) -> ToolResult {
    match policy.decide(tool, call) {
        PolicyDecision::Allow => dispatcher.invoke(tool, call),
        PolicyDecision::Deny { reason } => ToolResult {
            name: call.name.clone(),
            payload: format!("policy denied: {reason}").into_bytes(),
            payload_media_type: "text/plain".into(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Tool, ToolCallEvent};

    fn tool(name: &str) -> Tool {
        Tool {
            name: name.into(),
            description: Some(format!("test tool {name}")),
            input_schema: b"{}".to_vec(),
            schema_dialect: "json-schema-2020-12".into(),
        }
    }

    fn call(id: &str, name: &str) -> ToolCallEvent {
        ToolCallEvent {
            id: id.into(),
            name: name.into(),
            arguments: b"{}".to_vec(),
            arguments_media_type: "application/json".into(),
        }
    }

    #[test]
    fn allow_all_permits_any_call() {
        let p = AllowAllPolicy;
        let d = p.decide(&tool("search"), &call("c1", "search"));
        assert_eq!(d, PolicyDecision::Allow);
    }

    #[test]
    fn deny_all_denies_with_reason() {
        let p = DenyAllPolicy::new("tool calls off in this session");
        let d = p.decide(&tool("search"), &call("c1", "search"));
        assert!(matches!(d, PolicyDecision::Deny { .. }));
    }

    #[test]
    fn allow_list_gates_by_name() {
        let p = AllowListPolicy::new().allow("search").allow("read-file");
        assert!(matches!(
            p.decide(&tool("search"), &call("c1", "search")),
            PolicyDecision::Allow
        ));
        assert!(matches!(
            p.decide(&tool("network"), &call("c2", "network")),
            PolicyDecision::Deny { .. }
        ));
    }

    struct EchoDispatcher;
    impl ToolDispatcher for EchoDispatcher {
        fn invoke(&self, _tool: &Tool, call: &ToolCallEvent) -> ToolResult {
            ToolResult {
                name: call.name.clone(),
                payload: call.arguments.clone(),
                payload_media_type: call.arguments_media_type.clone(),
            }
        }
    }

    #[test]
    fn dispatch_with_policy_allows_and_invokes() {
        let policy = AllowAllPolicy;
        let dispatcher = EchoDispatcher;
        let r = dispatch_with_policy(&policy, &dispatcher, &tool("search"), &call("c1", "search"));
        // Payload matches the input arguments (echo).
        assert_eq!(r.payload, b"{}");
        assert_eq!(r.name, "search");
        assert_ne!(r.payload_media_type, "text/plain"); // not the deny sentinel
    }

    #[test]
    fn dispatch_with_policy_denies_before_invoking() {
        let policy = DenyAllPolicy::new("no tools this turn");
        let dispatcher = EchoDispatcher;
        let r = dispatch_with_policy(&policy, &dispatcher, &tool("search"), &call("c1", "search"));
        assert_eq!(r.payload_media_type, "text/plain");
        let msg = String::from_utf8_lossy(&r.payload);
        assert!(msg.contains("policy denied"), "got: {msg}");
        assert!(msg.contains("no tools this turn"), "got: {msg}");
    }

    #[test]
    fn allow_list_many() {
        let p = AllowListPolicy::new().allow_many(["a", "b", "c"]);
        assert!(p.is_allowed("a"));
        assert!(p.is_allowed("b"));
        assert!(!p.is_allowed("z"));
    }
}
