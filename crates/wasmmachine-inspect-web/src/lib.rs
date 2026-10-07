//! Agent Environment Inspector — Slice 3 Web UI renderer.
//!
//! Pure function: take an [`AuthoritySnapshot`] (or its serialized
//! JSON) and produce a self-contained HTML document that renders the
//! §20 views in the browser. Honest-limits:
//!
//!   - No live wasmos connection in this slice. The Web UI consumes
//!     the same JSON the CLI does. The live link lands later.
//!   - No framework. Vanilla HTML + CSS + JS, inlined via
//!     `include_str!`, so a single [`render_html`] call returns one
//!     string an operator can `open` directly or serve locally.
//!   - No dependency on `wasmos-core`. Only the pure data model.

use serde_json::Value;
use wasmos_authority_model::AuthoritySnapshot;

/// Inlined HTML template; `__INSPECTOR_CSS__`, `__INSPECTOR_JS__`,
/// and `__INSPECTOR_SNAPSHOT_JSON__` are the three substitution
/// points.
const HTML_TEMPLATE: &str = include_str!("../assets/inspector.html");
const CSS: &str = include_str!("../assets/inspector.css");
const JS: &str = include_str!("../assets/inspector.js");

/// Render a snapshot into a standalone HTML document. Deterministic
/// (modulo the embedded JSON ordering, which serde preserves).
pub fn render_html(snap: &AuthoritySnapshot) -> String {
    let snapshot_json = serde_json::to_string(snap)
        .expect("AuthoritySnapshot serializes — the data model guarantees this");
    render_from_json(&snapshot_json)
}

/// Render from pre-serialized JSON. The input must parse as a JSON
/// object; it is embedded verbatim so the browser sees the same
/// bytes the CLI did.
pub fn render_from_json(snapshot_json: &str) -> String {
    // Validate — the embedded JS assumes an object-shaped payload.
    let parsed: Value = serde_json::from_str(snapshot_json)
        .unwrap_or_else(|e| panic!("snapshot JSON must parse: {e}"));
    assert!(
        parsed.is_object(),
        "snapshot JSON must be a JSON object (got: {})",
        type_of(&parsed)
    );

    HTML_TEMPLATE
        .replace("__INSPECTOR_CSS__", CSS)
        .replace("__INSPECTOR_JS__", JS)
        .replace("__INSPECTOR_SNAPSHOT_JSON__", &js_safe_json(snapshot_json))
}

/// The server's static text content for routes other than `/`.
pub fn render_404() -> String {
    "<!doctype html><title>Not found</title><h1>404</h1>".into()
}

/// `</script>` inside embedded JSON would close the surrounding
/// `<script>` tag prematurely. The browser never un-escapes
/// backslash sequences inside script bodies, so the standard trick
/// is to split the literal — exactly what we do here.
fn js_safe_json(s: &str) -> String {
    s.replace("</", "<\\/")
}

fn type_of(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_authority_model::{
        Attestation, AuthorityContribution, CapabilityGrant, ComputeGrant, ComputeIsolation,
        ComputeKind, FilesystemGrant, IdentityState, Layer, NetworkGrant, Persistence, PolicyState,
        PolicyStatus, Principal, SecretGrant,
    };

    fn snap() -> AuthoritySnapshot {
        AuthoritySnapshot::compose(
            Principal {
                urn: "agent:claude-code/session/test".into(),
                display: "Claude Code".into(),
            },
            "cosmonic-desktop".into(),
            IdentityState {
                machine_urn: "wasmmachine:test".into(),
                agent_urn: "agent:claude-code".into(),
                session_urn: "session:abc".into(),
                attestations: vec![Attestation {
                    kind: "image".into(),
                    subject: "wasmmachine:test".into(),
                    ok: true,
                }],
                platform_identity_hint: Some("workload=claude-smoke".into()),
            },
            PolicyState {
                engine: "fortunecookie".into(),
                status: PolicyStatus::Enforced,
                rules_loaded: 42,
            },
            &[AuthorityContribution {
                filesystem: vec![FilesystemGrant {
                    guest_path: "/workspace".into(),
                    read: true,
                    write: true,
                    persistence: Persistence::MachinePersistent,
                    backing_label: "zerofs".into(),
                    granted_by: vec![Layer::WasmMachine, Layer::Platform],
                }],
                network: Some(vec![NetworkGrant {
                    display: "github.com".into(),
                    host_match: "github.com".into(),
                    ports: vec![443],
                    granted_by: vec![Layer::WasmMachine],
                }]),
                capabilities: vec![CapabilityGrant {
                    name: "git".into(),
                    display: "Git".into(),
                    provider_label: "wasmos-git".into(),
                    granted_by: vec![Layer::WasmMachine],
                }],
                secrets: vec![SecretGrant {
                    name: "GH_TOKEN".into(),
                    display: "GitHub token".into(),
                    scope_hint: "machine".into(),
                    granted_by: vec![Layer::Identity],
                }],
                compute: vec![ComputeGrant {
                    kind: ComputeKind::Wasm,
                    display: "WasmMachine runtime".into(),
                    isolation: ComputeIsolation::EphemeralVm,
                    granted_by: vec![Layer::WasmMachine],
                }],
            }],
        )
    }

    #[test]
    fn render_html_contains_substitution_results() {
        let out = render_html(&snap());
        assert!(out.contains("<title>Agent Environment Inspector</title>"));
        // CSS inlined.
        assert!(out.contains(":root {"));
        // JS inlined.
        assert!(out.contains("window.__SNAPSHOT__"));
        // Snapshot JSON embedded.
        assert!(out.contains("Claude Code"));
        assert!(out.contains("wasmmachine:test"));
        assert!(out.contains("github.com"));
        // Classification is computed by the model and makes it into JSON.
        assert!(out.contains("\"classification\":\"Restricted\""));
    }

    #[test]
    fn render_html_leaves_no_substitution_markers() {
        let out = render_html(&snap());
        assert!(!out.contains("__INSPECTOR_CSS__"));
        assert!(!out.contains("__INSPECTOR_JS__"));
        assert!(!out.contains("__INSPECTOR_SNAPSHOT_JSON__"));
    }

    #[test]
    fn render_from_json_rejects_non_object() {
        let r = std::panic::catch_unwind(|| {
            render_from_json("[]");
        });
        assert!(r.is_err());
    }

    #[test]
    fn embedded_json_escapes_closing_script_tag() {
        // Craft a snapshot with a display name that includes `</script>`.
        // The template embeds the JSON inside a <script> tag, so the
        // closer must be split before it reaches the browser.
        let mut s = snap();
        s.principal.display = "evil</script>payload".into();
        let out = render_html(&s);
        assert!(!out.contains("evil</script>payload"));
        assert!(out.contains("evil<\\/script>payload"));
    }

    #[test]
    fn render_404_is_well_formed() {
        let r = render_404();
        assert!(r.starts_with("<!doctype html>"));
    }
}
