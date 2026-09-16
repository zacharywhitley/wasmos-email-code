//! Full tool-package round-trip for the external `macbeth-browser` tool.
//!
//! Unlike the conformance test (which only parses the manifest), this drives the
//! *real* substrate end to end — `install_tool` → PATH projection →
//! `invoke_tool` with capability admission and proof — and plugs in a **real
//! executor** that actually runs the composed `macbeth-browser.wasm` (the
//! macbeth browser CLI `wac`-composed over lightpanda) via the `wasmtime` CLI.
//! So the agent-visible stdout is live page data fetched inside the wasm sandbox.
//!
//! It auto-skips (passes, prints why) unless both prerequisites are present, so
//! it never breaks CI:
//!   * `MACBETH_BROWSER_WASM` points to the composed component
//!     (`macbeth/scripts/package-tool.sh` produces `harness/macbeth-browser.wasm`),
//!   * a `wasmtime` binary is on `PATH`.

use std::process::Command;

use super::install::{install_tool, InstallPolicy};
use super::invoke::{invoke_tool, InvokeError, InvokeRequest, RuntimePolicy};
use super::manifest::ToolManifest;
use super::store::ToolStore;

const MANIFEST: &str =
    include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/tools/macbeth-browser.tool.json"));

fn wasmtime_on_path() -> bool {
    Command::new("wasmtime").arg("--version").output().map(|o| o.status.success()).unwrap_or(false)
}

fn browser_wasm() -> Option<std::path::PathBuf> {
    let p = std::env::var("MACBETH_BROWSER_WASM").ok()?;
    let p = std::path::PathBuf::from(p);
    p.exists().then_some(p)
}

/// A real executor: run the tool's wasm component under the `wasmtime` CLI with
/// the request's args, returning `(exit_code, stdout, stderr)`. Network is
/// enabled (`-S http`) because the runtime policy admitted `network.fetch`.
fn wasmtime_executor(
    wasm: std::path::PathBuf,
) -> impl FnOnce(&ToolManifest, &InvokeRequest) -> (i32, String, String) {
    move |_manifest, request| {
        let out = Command::new("wasmtime")
            .arg("run")
            .arg("-S")
            .arg("http")
            .arg(&wasm)
            .args(&request.args)
            .output();
        match out {
            Ok(o) => (
                o.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&o.stdout).into_owned(),
                String::from_utf8_lossy(&o.stderr).into_owned(),
            ),
            Err(e) => (-1, String::new(), format!("spawn wasmtime: {e}")),
        }
    }
}

#[test]
fn macbeth_browser_full_roundtrip() {
    let Some(wasm) = browser_wasm() else {
        eprintln!("skip: set MACBETH_BROWSER_WASM to the composed macbeth-browser.wasm");
        return;
    };
    if !wasmtime_on_path() {
        eprintln!("skip: wasmtime CLI not on PATH");
        return;
    }

    let manifest = ToolManifest::from_json(MANIFEST).expect("parse manifest");
    let component_bytes = std::fs::metadata(&wasm).map(|m| m.len() as usize).unwrap_or(0);

    // 1. Install — the machine is willing to grant network.fetch (permissive).
    let mut store = ToolStore::new();
    let install = install_tool(&mut store, &manifest, component_bytes, &InstallPolicy::permissive());
    assert!(install.success, "install failed: {:?}", install.errors);
    assert!(install.granted_capabilities.iter().any(|c| c == "network.fetch"));
    assert!(install.projected_paths.iter().any(|p| p == "/bin/macbeth-browser"));
    assert!(store.resolve_command("macbeth-browser").is_some(), "tool must resolve via PATH");
    eprintln!(
        "[install] {} v{} -> {:?}; granted={:?}",
        install.tool_name, install.tool_version, install.projected_paths, install.granted_capabilities
    );

    // 2. Governance check: with network denied, the invocation is rejected
    //    BEFORE execution — capability admission, not ambient access.
    let denied = invoke_tool(
        &store,
        &InvokeRequest {
            command: "macbeth-browser".into(),
            args: vec!["https://example.com/".into(), "--text".into(), "h1".into()],
            cwd: String::new(),
            env: Default::default(),
            stdin: None,
            request_id: "rt-denied".into(),
        },
        &RuntimePolicy::sandbox("/workspace"), // network_allowed = false
        wasmtime_executor(wasm.clone()),
    );
    assert!(
        matches!(denied, Err(InvokeError::CapabilityDenied { ref capability, .. }) if capability == "network.fetch"),
        "sandboxed policy must deny network.fetch, got {denied:?}"
    );
    eprintln!("[governed] network.fetch denied under sandbox policy (no ambient access)");

    // 3. Real invocation: grant network for this call, actually run the wasm.
    let mut policy = RuntimePolicy::sandbox("/workspace");
    policy.network_allowed = true;
    let req = InvokeRequest {
        command: "macbeth-browser".into(),
        args: vec!["https://example.com/".into(), "--text".into(), "h1".into()],
        cwd: String::new(),
        env: Default::default(),
        stdin: None,
        request_id: "rt-live".into(),
    };
    let result = invoke_tool(&store, &req, &policy, wasmtime_executor(wasm))
        .expect("invocation should be admitted and execute");

    eprintln!(
        "[invoke] exit={} stdout={:?} (proof: cmd={} caps_used={:?})",
        result.exit_code, result.stdout.trim(), result.proof.command, result.proof.capabilities_used
    );

    assert!(result.success, "tool exited non-zero: {}", result.stderr);
    assert_eq!(result.exit_code, 0);
    // The CLI prints the <h1> textContent as a JSON string fetched live in-sandbox.
    assert!(
        result.stdout.contains("Example Domain"),
        "expected live page data, got stdout={:?} stderr={:?}",
        result.stdout,
        result.stderr
    );
    assert_eq!(result.proof.exit_code, 0);
    assert!(result.proof.capabilities_used.iter().any(|c| c == "stdout.write"));
}
