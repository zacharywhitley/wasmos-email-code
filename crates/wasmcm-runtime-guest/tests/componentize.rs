//! ADR-008 follow-on — Task 37 componentization receipt.
//!
//! Runs `wasm-tools component new --adapt env=env_adapter.wasm` on the
//! runtime-guest core-module blob and verifies:
//!
//! 1. The command completes on the (unmodified) guest blob.
//! 2. The resulting component blob validates and its WIT surface
//!    matches the ADR-008 scaffold shape
//!    (`wasmos:host/embedder-api@0.1.0` with `host-provider` +
//!    `runtime-instance`).
//! 3. Two back-to-back runs produce byte-identical component blobs
//!    (determinism receipt per ADR-008 §Deterministic build posture).
//! 4. The env adapter itself is deterministic across two
//!    `wasm-tools parse` invocations.
//!
//! On success, the componentized artifact is written to
//! `target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.component.wasm`
//! next to the core-module blob so sibling embedders (JVM Endive,
//! Rust CM, Node) can discover it via a fixed relative path.
//!
//! # Skip semantics
//!
//! The test emits `TASK37_COMPONENTIZE_SKIP=<reason>` on stderr and
//! returns success (JUnit `assumeTrue`-style) when a prerequisite is
//! missing: `wasm-tools` not on PATH, or the runtime-guest release
//! blob not yet built. Full local trees have both.

#![cfg(not(target_arch = "wasm32"))]

use std::path::{Path, PathBuf};
use std::process::Command;

const ADAPTER_WAT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/adapters/env_adapter.wat");
const TRANSPORT_WIT_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../wit/wasmos-host");
const TRANSPORT_WORLD: &str = "transport-only";

fn wasm_tools_available() -> bool {
    Command::new("wasm-tools")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn manifest_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn workspace_root() -> PathBuf {
    // crates/wasmcm-runtime-guest/ -> workspace root two levels up.
    manifest_root()
        .parent()
        .and_then(Path::parent)
        .unwrap_or(&manifest_root())
        .to_path_buf()
}

fn guest_blob_path() -> PathBuf {
    workspace_root()
        .join("target")
        .join("wasm32-unknown-unknown")
        .join("release")
        .join("wasmcm_runtime_guest.wasm")
}

fn component_out_path() -> PathBuf {
    workspace_root()
        .join("target")
        .join("wasm32-unknown-unknown")
        .join("release")
        .join("wasmcm_runtime_guest.component.wasm")
}

fn adapter_out_path(suffix: &str) -> PathBuf {
    workspace_root()
        .join("target")
        .join(format!("env_adapter{suffix}.wasm"))
}

fn skip(reason: &str) {
    eprintln!("TASK37_COMPONENTIZE_SKIP={reason}");
}

fn sha256_of(path: &Path) -> String {
    // Small hand-rolled shim rather than pulling in a sha2 dep: shell
    // out to `shasum -a 256`. Available on macOS + every Linux distro
    // that has coreutils. If missing (e.g. bare Windows), returns
    // empty — the determinism check is skipped in that case.
    let out = match Command::new("shasum").args(["-a", "256"]).arg(path).output() {
        Ok(o) if o.status.success() => o,
        _ => match Command::new("sha256sum").arg(path).output() {
            Ok(o) if o.status.success() => o,
            _ => return String::new(),
        },
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    stdout.split_whitespace().next().unwrap_or("").to_string()
}

fn build_adapter(out: &Path) {
    // Task 45: two-step build. First parse the wat → core wasm, then
    // embed the transport-only WIT world so `wasm-tools component new`
    // can resolve the `wasmos:host/transport@0.1.0` imports the wat
    // references. Prior to Task 45 the adapter's exports were
    // `unreachable` stubs and no WIT metadata was needed.
    let raw = out.with_extension("raw.wasm");
    let status = Command::new("wasm-tools")
        .arg("parse")
        .arg(ADAPTER_WAT)
        .arg("-o")
        .arg(&raw)
        .status()
        .expect("wasm-tools parse adapter");
    assert!(status.success(), "wasm-tools parse failed for adapter");

    let embed_status = Command::new("wasm-tools")
        .arg("component")
        .arg("embed")
        .arg(TRANSPORT_WIT_DIR)
        .arg("--world")
        .arg(TRANSPORT_WORLD)
        .arg(&raw)
        .arg("-o")
        .arg(out)
        .status()
        .expect("wasm-tools component embed adapter");
    assert!(
        embed_status.success(),
        "wasm-tools component embed failed for adapter"
    );

    let validate = Command::new("wasm-tools")
        .arg("validate")
        .arg(out)
        .status()
        .expect("wasm-tools validate adapter");
    assert!(validate.success(), "wasm-tools validate failed for adapter");
}

fn componentize(guest: &Path, adapter: &Path, out: &Path) {
    let status = Command::new("wasm-tools")
        .arg("component")
        .arg("new")
        .arg(guest)
        .arg("--adapt")
        .arg(format!("env={}", adapter.display()))
        .arg("-o")
        .arg(out)
        .status()
        .expect("wasm-tools component new");
    assert!(
        status.success(),
        "wasm-tools component new failed on {}",
        guest.display()
    );
    let validate = Command::new("wasm-tools")
        .arg("validate")
        .arg(out)
        .status()
        .expect("wasm-tools validate component");
    assert!(validate.success(), "component blob failed validation");
}

fn component_wit(component: &Path) -> String {
    let out = Command::new("wasm-tools")
        .arg("component")
        .arg("wit")
        .arg(component)
        .output()
        .expect("wasm-tools component wit");
    assert!(out.status.success(), "wasm-tools component wit failed");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn component_new_completes_on_runtime_guest() {
    if !wasm_tools_available() {
        skip("wasm-tools not on PATH");
        return;
    }
    let guest = guest_blob_path();
    if !guest.is_file() {
        skip("runtime-guest release blob not built");
        return;
    }

    let adapter = adapter_out_path("");
    build_adapter(&adapter);

    let component = component_out_path();
    componentize(&guest, &adapter, &component);

    let wit = component_wit(&component);
    // Sanity-check the ADR-008 §Deferred / Task 36 export shape survives
    // componentization. We assert on WIT-source substrings rather than
    // pinning the full output — the WIT rendering is stable but the exact
    // whitespace / ordering is a wasm-tools output detail.
    assert!(
        wit.contains("wasmos:host@0.1.0"),
        "expected wasmos:host@0.1.0 in component WIT, got:\n{wit}"
    );
    assert!(
        wit.contains("interface embedder-api"),
        "expected embedder-api interface in component WIT, got:\n{wit}"
    );
    assert!(
        wit.contains("resource host-provider"),
        "expected host-provider resource in component WIT, got:\n{wit}"
    );
    assert!(
        wit.contains("resource runtime-instance"),
        "expected runtime-instance resource in component WIT, got:\n{wit}"
    );
    // Task 45: env_adapter now pass-throughs env.host_* to
    // wasmos:host/transport@0.1.0. The componentized surface must carry
    // the transport interface as a component-level import so any
    // embedder can implement it.
    assert!(
        wit.contains("interface transport"),
        "expected wasmos:host/transport interface in component WIT, got:\n{wit}"
    );
    assert!(
        wit.contains("import wasmos:host/transport"),
        "expected component to import wasmos:host/transport, got:\n{wit}"
    );
}

#[test]
fn component_blob_is_deterministic() {
    if !wasm_tools_available() {
        skip("wasm-tools not on PATH");
        return;
    }
    let guest = guest_blob_path();
    if !guest.is_file() {
        skip("runtime-guest release blob not built");
        return;
    }

    let adapter_a = adapter_out_path(".det_a");
    let adapter_b = adapter_out_path(".det_b");
    build_adapter(&adapter_a);
    build_adapter(&adapter_b);
    let sha_a = sha256_of(&adapter_a);
    let sha_b = sha256_of(&adapter_b);
    if sha_a.is_empty() || sha_b.is_empty() {
        skip("no sha256 tool available");
        return;
    }
    assert_eq!(
        sha_a, sha_b,
        "env_adapter.wasm SHA-256 diverges between two wasm-tools parse runs"
    );

    let component_a = workspace_root()
        .join("target")
        .join("wasmcm_runtime_guest.component.det_a.wasm");
    let component_b = workspace_root()
        .join("target")
        .join("wasmcm_runtime_guest.component.det_b.wasm");
    componentize(&guest, &adapter_a, &component_a);
    componentize(&guest, &adapter_b, &component_b);
    let csha_a = sha256_of(&component_a);
    let csha_b = sha256_of(&component_b);
    assert_eq!(
        csha_a, csha_b,
        "component blob SHA-256 diverges between two componentization runs"
    );
}

/// ADR-008 Task 36 receipt pinned the guest blob SHA at this value.
/// Task 37 (this landing) is additive to the WIT surface and the
/// adapter — no changes to guest source code — so the SHA must not
/// move.
///
/// 2026-07-24 update: the world-level resource hoist reverted (ADR-006
/// §Landed 2026-07-24). The runtime-guest now consumes the shared
/// `wit/wasmos-host/embedder.wit` where resources live inside
/// `interface embedder-api`. wit-bindgen emits mangled export names
/// `wasmos:host/embedder-api@0.1.0#...` (was
/// `wasmos:host/embedder@0.1.0#...` under the hoist), so the guest
/// blob SHA moves to reflect the shape change.
///
/// 2026-07-24 second update (ADR-008 §Deferred follow-on): the four
/// `runtime-instance` WIT methods (`instantiate` / `call-export` /
/// `introspect` / `verify-world`) are no longer stubs — they delegate
/// to the same `RuntimeState` code the raw externs already call
/// (see `crates/wasmcm-runtime-guest/src/wit_bindings.rs`). Guest blob
/// SHA moves to reflect the real bodies. Two consecutive clean builds
/// still hash identically (deterministic build posture); the pinned
/// value gets refreshed with each landing that touches the guest.
const EXPECTED_TASK36_SHA: &str =
    "70d8b4119b1293c9d46d78fd55aaaf88474ecdb5747e46b546568317762b3ad8";

#[test]
fn guest_blob_sha_matches_task36_receipt() {
    if !wasm_tools_available() {
        // We only check the SHA if wasm-tools is available AND the
        // blob is built, using the shasum helper. The Rust test does
        // not build the blob itself.
        skip("wasm-tools not on PATH (test only runs on a full local tree)");
        return;
    }
    let guest = guest_blob_path();
    if !guest.is_file() {
        skip("runtime-guest release blob not built");
        return;
    }
    let sha = sha256_of(&guest);
    if sha.is_empty() {
        skip("no sha256 tool available");
        return;
    }
    assert_eq!(
        sha, EXPECTED_TASK36_SHA,
        "runtime-guest blob SHA drifted vs. Task 36 receipt"
    );
}
