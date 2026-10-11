//! §19 tool-call authorization wire — folds tool grants into
//! the pipeline's `stage_permissions` rail so a pipeline stage
//! can declare *which tools* it may call and the runtime
//! enforces that alongside every other capability.
//!
//! # Shape
//!
//! [`crate::tool_dispatch`] shipped the dispatch surface
//! (`ToolPolicy` / `ToolDispatcher` / `dispatch_with_policy`)
//! and three built-in policies (Allow-all, Deny-all,
//! Allow-list).  What was missing was the *wire*: the runtime
//! consulting a pipeline manifest's `stage_permissions` map (a
//! `BTreeMap<usize, PermissionSet>` on
//! `cognition_manifest::pipeline::PipelineManifest`) and
//! translating each stage's grant into a per-call
//! Allow/Deny decision.
//!
//! Because `cognition-llm` can't depend on `cognition-manifest`
//! (cross-repo — cognition-manifest lives in ~/git/xet-wasm/),
//! this module ships a small pure-Rust mirror of the JSON serde
//! shape and consumes that shape.  A single Custom permission
//! whose `tag == "tool"` grants the tool named by `description`;
//! every other permission variant is ignored by this module.
//!
//! # Wire form
//!
//! ```json
//! {
//!   "0": {
//!     "required": [
//!       {"kind":"custom","tag":"tool","description":"read_file"},
//!       {"kind":"custom","tag":"tool","description":"http_get"}
//!     ]
//!   },
//!   "1": {
//!     "required": [
//!       {"kind":"gpu"},
//!       {"kind":"custom","tag":"tool","description":"summarize"}
//!     ]
//!   }
//! }
//! ```
//!
//! Stage 0 above grants `read_file` and `http_get`; stage 1
//! grants `summarize` (the `gpu` entry is ignored here — it
//! belongs to the OS capability rail, not the tool rail).

use crate::tool_dispatch::{
    PolicyDecision, ToolDispatcher, ToolPolicy,
};
use crate::types::{Tool, ToolCallEvent, ToolResult};

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// The tag we recognise on `Custom` permissions to mark a
/// tool-call grant.  A `Custom { tag: "tool", description:
/// "read_file" }` entry grants the model the right to call the
/// tool named `read_file`.
pub const TOOL_PERMISSION_TAG: &str = "tool";

// ── SerializedPermission* — mirror of cognition_manifest::pipeline ─

/// Pure-Rust mirror of `cognition_manifest::pipeline::PermissionSet`
/// on the JSON wire.
///
/// `parse_json` round-trips against a manually-written fixture —
/// see the module tests.  Every permission variant is captured
/// generically (`kind` string + optional `tag`/`description` +
/// an untyped `extras` bag for filesystem `path`/`mode`, network
/// `host`, ...), so the type does not go stale as the upstream
/// vocabulary grows.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SerializedPermissionSet {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required: Vec<SerializedPermission>,
}

impl SerializedPermissionSet {
    /// Construct from JSON bytes matching the upstream
    /// `PermissionSet` shape.
    pub fn parse_json(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(bytes)
    }

    /// Extract the tool grant carried by this stage's
    /// `required[]` list.  Every `Custom { tag: "tool",
    /// description: <name> }` becomes an allowed tool name.
    pub fn tool_grant(&self) -> ToolGrant {
        let mut grant = ToolGrant::deny_all();
        for p in &self.required {
            if p.kind == "custom"
                && p.tag.as_deref() == Some(TOOL_PERMISSION_TAG)
            {
                if let Some(name) = p.description.clone() {
                    grant.allowed.insert(name);
                }
            }
        }
        grant
    }
}

/// One entry in `PermissionSet::required` on the wire.  Kept
/// permissive so a growing upstream vocabulary doesn't break
/// deserialization (unknown `kind`s land in `extras`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SerializedPermission {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Every field that isn't `kind`/`tag`/`description` —
    /// filesystem `path`+`mode`, network `host`, ... — captured
    /// verbatim so a round-trip preserves the JSON shape.
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extras: BTreeMap<String, serde_json::Value>,
}

/// The whole pipeline's `stage_permissions` rail — keyed by
/// stage index.  Mirrors
/// `PipelineManifest::stage_permissions` on the JSON wire
/// (a `BTreeMap<usize, PermissionSet>`).
///
/// `serde_json` serializes `BTreeMap<usize, _>` with string keys
/// (`"0"`, `"1"`, ...), matching upstream's format.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StagePermissionsMap {
    pub by_stage: BTreeMap<usize, SerializedPermissionSet>,
}

impl StagePermissionsMap {
    /// Construct from JSON bytes matching the upstream
    /// `stage_permissions` shape (an object keyed by stringified
    /// stage index).
    pub fn parse_json(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(bytes)
    }

    /// Look up the `PermissionSet` for one stage.
    pub fn get(&self, stage_index: usize) -> Option<&SerializedPermissionSet> {
        self.by_stage.get(&stage_index)
    }
}

// ── ToolGrant + PermissionSetToolPolicy ────────────────────────

/// The set of tool names a caller is allowed to invoke for one
/// stage.  Derived from a `PermissionSet` by scanning `Custom`
/// entries with `tag == "tool"`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolGrant {
    /// When `true`, every tool call is allowed regardless of
    /// `allowed`.  Set via [`ToolGrant::allow_all`] — the
    /// tests/trusted-caller shortcut.
    pub open: bool,
    /// The concrete set of allowed tool names, consulted when
    /// `open == false`.
    pub allowed: BTreeSet<String>,
}

impl ToolGrant {
    /// Empty grant — every tool call is denied.  The safe
    /// default, matching `security_guards::CallerGrant::none`.
    pub fn deny_all() -> Self {
        Self {
            open: false,
            allowed: BTreeSet::new(),
        }
    }

    /// Wide grant — every tool call is allowed.  Intended for
    /// tests + trusted callers only, matching
    /// `security_guards::CallerGrant::wide_open`.
    pub fn allow_all() -> Self {
        Self {
            open: true,
            allowed: BTreeSet::new(),
        }
    }

    /// Build a grant from an explicit list of tool names.
    pub fn from_names<I, S>(names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            open: false,
            allowed: names.into_iter().map(Into::into).collect(),
        }
    }

    /// Whether `tool_name` is on the grant.
    pub fn is_allowed(&self, tool_name: &str) -> bool {
        self.open || self.allowed.contains(tool_name)
    }

    /// Same as [`Self::tool_grant`] on a
    /// [`SerializedPermissionSet`] but exposed as a free
    /// constructor for symmetry.
    pub fn from_permission_set(permissions: &SerializedPermissionSet) -> Self {
        permissions.tool_grant()
    }
}

impl Default for ToolGrant {
    /// The safe default is deny-all — matching
    /// `CallerGrant::none()` for the security-guard rail.
    fn default() -> Self {
        Self::deny_all()
    }
}

/// A [`ToolPolicy`] that wraps a [`ToolGrant`].  The concrete
/// bridge between a pipeline stage's `stage_permissions` and the
/// `dispatch_with_policy` gate.
#[derive(Clone, Debug)]
pub struct PermissionSetToolPolicy {
    grant: ToolGrant,
}

impl PermissionSetToolPolicy {
    /// Wrap an explicit grant.
    pub fn new(grant: ToolGrant) -> Self {
        Self { grant }
    }

    /// Derive from a single stage's `PermissionSet` on the wire.
    pub fn from_permission_set(permissions: &SerializedPermissionSet) -> Self {
        Self::new(permissions.tool_grant())
    }

    /// Derive from the whole `stage_permissions` map + a stage
    /// index.  Missing stage → deny-all.
    pub fn for_stage(permissions: &StagePermissionsMap, stage_index: usize) -> Self {
        Self::new(stage_tool_grant(permissions, stage_index))
    }

    /// Borrow the underlying grant.
    pub fn grant(&self) -> &ToolGrant {
        &self.grant
    }

    /// Same allow/deny decision as [`ToolPolicy::decide`] but
    /// exposed as a plain bool for callers that don't want the
    /// full `PolicyDecision`.
    pub fn allow(&self, tool_name: &str) -> bool {
        self.grant.is_allowed(tool_name)
    }
}

impl ToolPolicy for PermissionSetToolPolicy {
    fn decide(&self, _tool: &Tool, call: &ToolCallEvent) -> PolicyDecision {
        if self.grant.is_allowed(&call.name) {
            PolicyDecision::Allow
        } else {
            PolicyDecision::Deny {
                reason: format!(
                    "tool {:?} not granted by stage_permissions (grant lists {} tool{})",
                    call.name,
                    self.grant.allowed.len(),
                    if self.grant.allowed.len() == 1 { "" } else { "s" },
                ),
            }
        }
    }
}

// ── Public entry points ────────────────────────────────────────

/// Walk a pipeline's `stage_permissions` map (keyed by stage
/// index) and return the [`ToolGrant`] for the given stage.
/// A missing stage yields an empty grant (deny-all), matching
/// the safe default of `CallerGrant::none()`.
pub fn stage_tool_grant(
    permissions: &StagePermissionsMap,
    stage_index: usize,
) -> ToolGrant {
    match permissions.get(stage_index) {
        Some(ps) => ps.tool_grant(),
        None => ToolGrant::deny_all(),
    }
}

/// Convenience: parse the `stage_permissions` JSON blob, pick
/// out the grant for `stage_index`, run the policy check, and
/// invoke the dispatcher only if the grant allows.  Any
/// serde-parse failure surfaces as a `text/plain` denial
/// [`ToolResult`] — matches the shape of the ordinary deny path
/// so callers don't have to branch.
pub fn dispatch_with_stage_permissions(
    dispatcher: &dyn ToolDispatcher,
    tools: &[Tool],
    event: &ToolCallEvent,
    permissions_json: &[u8],
    stage_index: usize,
) -> ToolResult {
    let permissions = match StagePermissionsMap::parse_json(permissions_json) {
        Ok(p) => p,
        Err(err) => return deny_result(event, format!("stage_permissions parse failed: {err}")),
    };
    let tool = match tools.iter().find(|t| t.name == event.name) {
        Some(t) => t,
        None => {
            return deny_result(
                event,
                format!("tool {:?} not declared on this stage", event.name),
            );
        }
    };
    let policy = PermissionSetToolPolicy::for_stage(&permissions, stage_index);
    match ToolPolicy::decide(&policy, tool, event) {
        PolicyDecision::Allow => dispatcher.invoke(tool, event),
        PolicyDecision::Deny { reason } => deny_result(event, reason),
    }
}

fn deny_result(event: &ToolCallEvent, reason: String) -> ToolResult {
    ToolResult {
        name: event.name.clone(),
        payload: format!("policy denied: {reason}").into_bytes(),
        payload_media_type: "text/plain".into(),
    }
}

// ── Error type ─────────────────────────────────────────────────

/// Reasons a tool call may be refused by the stage_permissions
/// wire.  Not raised on the happy path (denials surface as
/// `ToolResult` payloads); exposed for callers that want to
/// inspect a violation programmatically.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ToolPermissionViolation {
    /// The tool named by the call was not granted by the stage.
    NotGranted {
        tool_name: String,
        allowed: BTreeSet<String>,
    },
    /// The stage was not declared at all — deny-all default.
    MissingStage { stage_index: usize },
    /// The tool name in the call didn't match any declared tool.
    UnknownTool { tool_name: String },
    /// The stage_permissions blob failed to parse.
    ParseFailed { message: String },
}

impl fmt::Display for ToolPermissionViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotGranted { tool_name, allowed } => {
                let joined = allowed.iter().cloned().collect::<Vec<_>>().join(", ");
                write!(
                    f,
                    "tool {tool_name:?} not granted by stage_permissions (allowed: [{joined}])"
                )
            }
            Self::MissingStage { stage_index } => {
                write!(
                    f,
                    "stage {stage_index} not present in stage_permissions map (deny-all default)"
                )
            }
            Self::UnknownTool { tool_name } => {
                write!(f, "tool {tool_name:?} not declared on this stage")
            }
            Self::ParseFailed { message } => {
                write!(f, "stage_permissions parse failed: {message}")
            }
        }
    }
}

impl std::error::Error for ToolPermissionViolation {}

// ── Tests ──────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_dispatch::ToolDispatcher;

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

    // The canonical fixture used across parse + wire tests.
    // Manually authored — matches the JSON serde output of
    // `cognition_manifest::pipeline::PermissionSet` +
    // `PipelineManifest::stage_permissions`, verified by the
    // upstream serde tests at `xet-wasm/crates/cognition-manifest`.
    const STAGE_PERMISSIONS_FIXTURE: &str = r#"{
        "0": {
            "required": [
                {"kind":"custom","tag":"tool","description":"read_file"},
                {"kind":"custom","tag":"tool","description":"http_get"}
            ]
        },
        "1": {
            "required": [
                {"kind":"gpu"},
                {"kind":"custom","tag":"tool","description":"summarize"}
            ]
        },
        "2": {
            "required": [
                {"kind":"filesystem","path":"user-documents","mode":"read-only"}
            ]
        }
    }"#;

    // ── ToolGrant basics ────────────────────────────────────

    #[test]
    fn empty_grant_denies_every_tool() {
        let grant = ToolGrant::deny_all();
        assert!(!grant.is_allowed("read_file"));
        assert!(!grant.is_allowed("http_get"));
        assert!(!grant.is_allowed(""));
    }

    #[test]
    fn allow_all_permits_every_tool() {
        let grant = ToolGrant::allow_all();
        assert!(grant.is_allowed("read_file"));
        assert!(grant.is_allowed("network"));
        assert!(grant.is_allowed("literally_anything"));
    }

    #[test]
    fn from_names_lists_exact_two_allowed() {
        let grant = ToolGrant::from_names(["read_file", "http_get"]);
        assert!(grant.is_allowed("read_file"));
        assert!(grant.is_allowed("http_get"));
        assert!(!grant.is_allowed("http_post"));
        assert!(!grant.is_allowed("read_files"));
    }

    #[test]
    fn default_is_deny_all() {
        let grant = ToolGrant::default();
        assert_eq!(grant, ToolGrant::deny_all());
        assert!(!grant.is_allowed("anything"));
    }

    // ── SerializedPermissionSet + PermissionSet-derived grant ──

    #[test]
    fn tool_grant_from_permission_set_scans_custom_tag() {
        let ps_json = br#"{"required":[
            {"kind":"custom","tag":"tool","description":"read_file"},
            {"kind":"gpu"},
            {"kind":"custom","tag":"tool","description":"http_get"},
            {"kind":"custom","tag":"something-else","description":"noise"}
        ]}"#;
        let ps = SerializedPermissionSet::parse_json(ps_json).unwrap();
        let grant = ToolGrant::from_permission_set(&ps);
        assert!(grant.is_allowed("read_file"));
        assert!(grant.is_allowed("http_get"));
        assert!(!grant.is_allowed("noise"));
        assert!(!grant.is_allowed("gpu"));
    }

    #[test]
    fn tool_grant_from_empty_permission_set_denies_all() {
        let ps = SerializedPermissionSet::default();
        let grant = ps.tool_grant();
        assert_eq!(grant, ToolGrant::deny_all());
    }

    #[test]
    fn serialized_permission_captures_extras_verbatim() {
        // A network permission survives round-trip with
        // `host` bundled in `extras`.
        let json = br#"{"required":[{"kind":"network","host":"*.example.com"}]}"#;
        let ps = SerializedPermissionSet::parse_json(json).unwrap();
        assert_eq!(ps.required.len(), 1);
        assert_eq!(ps.required[0].kind, "network");
        assert_eq!(
            ps.required[0].extras.get("host").unwrap(),
            &serde_json::json!("*.example.com")
        );
        // Round-trip through JSON preserves the shape.
        let out = serde_json::to_string(&ps).unwrap();
        let back = SerializedPermissionSet::parse_json(out.as_bytes()).unwrap();
        assert_eq!(back, ps);
    }

    // ── StagePermissionsMap + stage_tool_grant ─────────────

    #[test]
    fn fixture_parses_into_stage_permissions_map() {
        let map = StagePermissionsMap::parse_json(STAGE_PERMISSIONS_FIXTURE.as_bytes()).unwrap();
        assert!(map.get(0).is_some());
        assert!(map.get(1).is_some());
        assert!(map.get(2).is_some());
        assert!(map.get(3).is_none());
    }

    #[test]
    fn stage_tool_grant_stage_zero_lists_two_tools() {
        let map = StagePermissionsMap::parse_json(STAGE_PERMISSIONS_FIXTURE.as_bytes()).unwrap();
        let grant = stage_tool_grant(&map, 0);
        assert!(grant.is_allowed("read_file"));
        assert!(grant.is_allowed("http_get"));
        assert!(!grant.is_allowed("summarize"));
    }

    #[test]
    fn stage_tool_grant_stage_one_lists_summarize_only() {
        let map = StagePermissionsMap::parse_json(STAGE_PERMISSIONS_FIXTURE.as_bytes()).unwrap();
        let grant = stage_tool_grant(&map, 1);
        assert!(grant.is_allowed("summarize"));
        assert!(!grant.is_allowed("read_file"));
        // The `gpu` permission on stage 1 is not a tool grant.
        assert!(!grant.is_allowed("gpu"));
    }

    #[test]
    fn stage_tool_grant_missing_stage_is_deny_all() {
        let map = StagePermissionsMap::parse_json(STAGE_PERMISSIONS_FIXTURE.as_bytes()).unwrap();
        let grant = stage_tool_grant(&map, 99);
        assert_eq!(grant, ToolGrant::deny_all());
    }

    #[test]
    fn stage_tool_grant_stage_without_tool_customs_is_deny_all() {
        // Stage 2 has only a filesystem permission — no tools.
        let map = StagePermissionsMap::parse_json(STAGE_PERMISSIONS_FIXTURE.as_bytes()).unwrap();
        let grant = stage_tool_grant(&map, 2);
        assert_eq!(grant, ToolGrant::deny_all());
    }

    #[test]
    fn stage_permissions_map_round_trips_through_json() {
        let map = StagePermissionsMap::parse_json(STAGE_PERMISSIONS_FIXTURE.as_bytes()).unwrap();
        let out = serde_json::to_string(&map).unwrap();
        let back = StagePermissionsMap::parse_json(out.as_bytes()).unwrap();
        assert_eq!(back, map);
    }

    // ── PermissionSetToolPolicy — ToolPolicy trait shape ───

    #[test]
    fn permission_set_tool_policy_allows_matches_decide_allow() {
        let policy = PermissionSetToolPolicy::new(ToolGrant::from_names(["read_file"]));
        assert!(policy.allow("read_file"));
        assert!(!policy.allow("http_get"));
        let d_allow = policy.decide(&tool("read_file"), &call("c1", "read_file"));
        assert_eq!(d_allow, PolicyDecision::Allow);
        let d_deny = policy.decide(&tool("http_get"), &call("c2", "http_get"));
        assert!(matches!(d_deny, PolicyDecision::Deny { .. }));
    }

    #[test]
    fn permission_set_tool_policy_for_stage_uses_stage_index() {
        let map = StagePermissionsMap::parse_json(STAGE_PERMISSIONS_FIXTURE.as_bytes()).unwrap();
        let p0 = PermissionSetToolPolicy::for_stage(&map, 0);
        assert!(p0.allow("read_file"));
        assert!(!p0.allow("summarize"));
        let p1 = PermissionSetToolPolicy::for_stage(&map, 1);
        assert!(!p1.allow("read_file"));
        assert!(p1.allow("summarize"));
    }

    // ── End-to-end: dispatch_with_stage_permissions ────────

    #[test]
    fn dispatch_with_stage_permissions_allows_granted_tool_and_invokes() {
        let tools = vec![tool("read_file"), tool("http_get"), tool("summarize")];
        let event = call("c1", "read_file");
        let dispatcher = EchoDispatcher;
        let r = dispatch_with_stage_permissions(
            &dispatcher,
            &tools,
            &event,
            STAGE_PERMISSIONS_FIXTURE.as_bytes(),
            0,
        );
        assert_eq!(r.name, "read_file");
        assert_eq!(r.payload, b"{}");
        assert_eq!(r.payload_media_type, "application/json");
    }

    #[test]
    fn dispatch_with_stage_permissions_denies_ungranted_tool() {
        let tools = vec![tool("read_file"), tool("summarize")];
        // stage 0 grants `read_file` + `http_get`, not `summarize`.
        let event = call("c1", "summarize");
        let dispatcher = EchoDispatcher;
        let r = dispatch_with_stage_permissions(
            &dispatcher,
            &tools,
            &event,
            STAGE_PERMISSIONS_FIXTURE.as_bytes(),
            0,
        );
        assert_eq!(r.payload_media_type, "text/plain");
        let msg = String::from_utf8_lossy(&r.payload);
        assert!(msg.contains("policy denied"), "got: {msg}");
        assert!(msg.contains("not granted"), "got: {msg}");
    }

    #[test]
    fn dispatch_with_stage_permissions_denies_missing_stage() {
        let tools = vec![tool("read_file")];
        let event = call("c1", "read_file");
        let dispatcher = EchoDispatcher;
        let r = dispatch_with_stage_permissions(
            &dispatcher,
            &tools,
            &event,
            STAGE_PERMISSIONS_FIXTURE.as_bytes(),
            42, // missing stage
        );
        assert_eq!(r.payload_media_type, "text/plain");
        let msg = String::from_utf8_lossy(&r.payload);
        assert!(msg.contains("policy denied"), "got: {msg}");
    }

    #[test]
    fn dispatch_with_stage_permissions_denies_undeclared_tool() {
        let tools = vec![tool("read_file")];
        // Model tried to call a tool that is not on the tool
        // declarations list — the wire refuses before it ever
        // consults the grant.
        let event = call("c1", "delete_all_files");
        let dispatcher = EchoDispatcher;
        let r = dispatch_with_stage_permissions(
            &dispatcher,
            &tools,
            &event,
            STAGE_PERMISSIONS_FIXTURE.as_bytes(),
            0,
        );
        assert_eq!(r.payload_media_type, "text/plain");
        let msg = String::from_utf8_lossy(&r.payload);
        assert!(msg.contains("policy denied"), "got: {msg}");
        assert!(msg.contains("not declared"), "got: {msg}");
    }

    #[test]
    fn dispatch_with_stage_permissions_surfaces_parse_failure_as_denial() {
        let tools = vec![tool("read_file")];
        let event = call("c1", "read_file");
        let dispatcher = EchoDispatcher;
        let r = dispatch_with_stage_permissions(
            &dispatcher,
            &tools,
            &event,
            b"{not valid json",
            0,
        );
        assert_eq!(r.payload_media_type, "text/plain");
        let msg = String::from_utf8_lossy(&r.payload);
        assert!(msg.contains("parse failed"), "got: {msg}");
    }

    // ── ToolPermissionViolation Display + Error ────────────

    #[test]
    fn tool_permission_violation_display_and_error() {
        let v = ToolPermissionViolation::NotGranted {
            tool_name: "delete".into(),
            allowed: ["read_file".to_string(), "http_get".to_string()]
                .into_iter()
                .collect(),
        };
        let s = format!("{v}");
        assert!(s.contains("delete"), "got: {s}");
        assert!(s.contains("read_file"), "got: {s}");
        // Compiles + carries as std::error::Error trait object.
        let _e: &dyn std::error::Error = &v;
        let missing = ToolPermissionViolation::MissingStage { stage_index: 7 };
        assert!(format!("{missing}").contains("stage 7"));
        let unknown = ToolPermissionViolation::UnknownTool {
            tool_name: "x".into(),
        };
        assert!(format!("{unknown}").contains("not declared"));
        let parse = ToolPermissionViolation::ParseFailed {
            message: "eof".into(),
        };
        assert!(format!("{parse}").contains("parse failed"));
    }
}
