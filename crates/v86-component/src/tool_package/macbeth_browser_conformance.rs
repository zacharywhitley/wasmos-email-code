//! Conformance test for the external `macbeth-browser` tool package.
//!
//! `macbeth-browser` (from the sibling `macbeth` repo) is a one-shot headless
//! browser packaged as a WasmMachine `cli-tool`: a `wasi:cli` command component
//! (the macbeth browser CLI `wac`-composed over lightpanda-wasm) that the agent
//! invokes via `command.exec("macbeth-browser", [url, "--text", "h1"])`.
//!
//! This test pins the integration: it parses macbeth's published manifest with
//! the real [`ToolManifest`] loader and asserts it validates and declares the
//! expected, governed capability surface (network.fetch behind a grant). If the
//! manifest schema here changes, this test fails and the integration contract is
//! caught.

use super::manifest::{PolicyMode, ToolKind, ToolManifest};

/// macbeth's published manifest (kept in sync at `examples/tools/`).
const MACBETH_BROWSER_MANIFEST: &str =
    include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/tools/macbeth-browser.tool.json"));

#[test]
fn macbeth_browser_manifest_parses_and_validates() {
    let m = ToolManifest::from_json(MACBETH_BROWSER_MANIFEST)
        .expect("macbeth-browser manifest must parse with the real ToolManifest loader");

    let v = m.validate();
    assert!(v.valid, "manifest should validate, got errors: {:?}", v.errors);

    assert_eq!(m.name, "macbeth-browser");
    assert_eq!(m.kind, ToolKind::CliTool);
    assert_eq!(m.entrypoint.command, "macbeth-browser");
    assert!(m.projection.path.starts_with('/'));
    assert!(m.projection.agent_visible, "the agent must be able to see and call it");
}

#[test]
fn macbeth_browser_network_is_governed_not_ambient() {
    let m = ToolManifest::from_json(MACBETH_BROWSER_MANIFEST).unwrap();

    // Browsing needs the network, so the tool declares it...
    assert!(m.capabilities.network_fetch, "browser must request network.fetch");
    let requested = m.capabilities.requested();
    assert!(requested.contains(&"network.fetch"));

    // ...but under the default sandboxed policy it is only available via an
    // explicit grant — never ambient.
    assert_eq!(m.policy.default, PolicyMode::Sandboxed);
    assert!(
        m.policy.requires_grant.iter().any(|c| c == "network.fetch"),
        "network.fetch must require an explicit grant"
    );
}
