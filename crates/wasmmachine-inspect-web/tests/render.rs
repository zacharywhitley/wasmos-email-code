//! End-to-end sanity: a snapshot JSON round-trips through
//! [`render_html`] and produces an HTML page that references every
//! grant we handed in.

use wasmmachine_inspect_web::{render_from_json, render_html};
use wasmos_authority_model::{
    Attestation, AuthorityContribution, CapabilityGrant, ComputeGrant, ComputeIsolation,
    ComputeKind, FilesystemGrant, IdentityState, Layer, NetworkGrant, Persistence, PolicyState,
    PolicyStatus, Principal, SecretGrant,
};
use wasmos_authority_model::AuthoritySnapshot;

fn example() -> AuthoritySnapshot {
    AuthoritySnapshot::compose(
        Principal {
            urn: "agent:claude-code/session/int".into(),
            display: "Claude Code (integration)".into(),
        },
        "cosmonic-desktop".into(),
        IdentityState {
            machine_urn: "wasmmachine:int".into(),
            agent_urn: "agent:claude-code".into(),
            session_urn: "session:int".into(),
            attestations: vec![Attestation {
                kind: "image".into(),
                subject: "wasmmachine:int".into(),
                ok: true,
            }],
            platform_identity_hint: None,
        },
        PolicyState {
            engine: "fortunecookie".into(),
            status: PolicyStatus::Enforced,
            rules_loaded: 7,
        },
        &[AuthorityContribution {
            filesystem: vec![FilesystemGrant {
                guest_path: "/workspace".into(),
                read: true,
                write: true,
                persistence: Persistence::MachinePersistent,
                backing_label: "zerofs".into(),
                granted_by: vec![Layer::WasmMachine],
            }],
            network: Some(vec![NetworkGrant {
                display: "crates.io".into(),
                host_match: "crates.io".into(),
                ports: vec![443],
                granted_by: vec![Layer::WasmMachine, Layer::Policy],
            }]),
            capabilities: vec![CapabilityGrant {
                name: "cargo".into(),
                display: "Cargo".into(),
                provider_label: "wasmos-cargo".into(),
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
fn html_mentions_every_grant_display_label() {
    let html = render_html(&example());
    for needle in [
        "Claude Code (integration)",
        "cosmonic-desktop",
        "/workspace",
        "crates.io",
        "Cargo",
        "GitHub token",
        "WasmMachine runtime",
        "fortunecookie",
    ] {
        assert!(
            html.contains(needle),
            "rendered HTML missing {needle:?}; is the JS data path intact?"
        );
    }
}

#[test]
fn render_from_json_matches_render_html() {
    let s = example();
    let via_struct = render_html(&s);
    let via_json = render_from_json(&serde_json::to_string(&s).unwrap());
    assert_eq!(via_struct, via_json);
}
