//! ADR-010 Phase 2A — componentization receipt (post-env-adapter).
//!
//! Runs `wasm-tools component new` on the runtime-guest core-module
//! blob and verifies:
//!
//! 1. The command completes on the (unmodified) guest blob — no
//!    `--adapt env=` needed. Under ADR-010 Phase 2A the runtime-guest
//!    imports `wasmos:host/transport@0.1.0` via `wit_bindgen::generate!`
//!    directly, so no env-shim wat module is required to satisfy raw
//!    `env.host_*` imports (there aren't any).
//! 2. The resulting component blob validates and its WIT surface
//!    matches the runtime-guest world shape
//!    (`wasmos:host/embedder-api@0.1.0` exports; `wasmos:host/transport`
//!    and `wasmos:host/embedder-callbacks` imports).
//! 3. Two back-to-back runs produce byte-identical component blobs
//!    (determinism receipt).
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

fn componentize(guest: &Path, out: &Path) {
    let status = Command::new("wasm-tools")
        .arg("component")
        .arg("new")
        .arg(guest)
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

    let component = component_out_path();
    componentize(&guest, &component);

    let wit = component_wit(&component);
    // ADR-008 §Deferred / Task 36 export shape survives componentization.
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
    // ADR-010 Phase 2A: the runtime-guest imports
    // wasmos:host/transport@0.1.0 (CM-native shape) directly via
    // wit_bindgen — no env_adapter needed. The componentized surface
    // carries the transport interface as a component-level import so
    // any embedder can implement it.
    assert!(
        wit.contains("interface transport"),
        "expected wasmos:host/transport interface in component WIT, got:\n{wit}"
    );
    assert!(
        wit.contains("import wasmos:host/transport"),
        "expected component to import wasmos:host/transport, got:\n{wit}"
    );
    assert!(
        wit.contains("import wasmos:host/embedder-callbacks"),
        "expected component to import wasmos:host/embedder-callbacks, got:\n{wit}"
    );
    // Holdout-3.5: the memory-mode opt-in surface (attach-memory
    // method + supporting record / variant) survives componentization.
    assert!(
        wit.contains("host-provider-memory") || wit.contains("host-provider-memory,"),
        "expected host-provider-memory record in component WIT, got:\n{wit}"
    );
    assert!(
        wit.contains("attach-memory"),
        "expected host-provider.attach-memory method in component WIT, got:\n{wit}"
    );
    assert!(
        wit.contains("string-encoding"),
        "expected string-encoding variant in component WIT, got:\n{wit}"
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

    let component_a = workspace_root()
        .join("target")
        .join("wasmcm_runtime_guest.component.det_a.wasm");
    let component_b = workspace_root()
        .join("target")
        .join("wasmcm_runtime_guest.component.det_b.wasm");
    componentize(&guest, &component_a);
    componentize(&guest, &component_b);
    let csha_a = sha256_of(&component_a);
    let csha_b = sha256_of(&component_b);
    if csha_a.is_empty() || csha_b.is_empty() {
        skip("no sha256 tool available");
        return;
    }
    assert_eq!(
        csha_a, csha_b,
        "component blob SHA-256 diverges between two componentization runs"
    );
}

/// ADR-008 Task 36 receipt pinned the guest blob SHA; ADR-010 Phase 2A
/// reshaped the transport WIT to Canonical-ABI-native shape, migrated
/// `host_imports.rs` from raw externs to wit-bindgen wrappers, and
/// dropped the `env_adapter.wat` shim. The M11 blob-shrink initiative
/// added a `[profile.release]` block to the workspace root (opt-level
/// "z", fat LTO, single codegen unit, `panic = "abort"`, `strip =
/// "symbols"`) and wired `wasm-opt -Oz --enable-bulk-memory --strip-debug
/// --strip-producers --strip-target-features` into the canonical
/// `just build-runtime-guest` recipe. Task 61B (this refresh) added
/// the `dispatch-host-callback` WIT-level export on
/// `wasmos:host/embedder-api@0.1.0` — the WIT-native re-entry channel
/// the host-func trampoline the componentized runtime-guest hands the
/// host now routes through (see `wit_bindings.rs::Guest::dispatch_host_callback`
/// and the `embedder.wit` doc-block). New wire surface, new SHA.
///
/// The pinned SHA is the post-wasm-opt hash of the canonical build.
/// If the SHA drifts on your machine after `just build-runtime-guest`,
/// first check your Rust toolchain matches `rust-toolchain.toml` and
/// your wasm-opt version matches the one recorded in `docs/toolchain.md`;
/// mismatched toolchain versions routinely produce bit-identical-per-
/// toolchain but distinct-per-toolchain blobs.
///
/// Two consecutive clean builds must still hash identically — the
/// deterministic-build posture stays.
// Refreshed 2026-07-28 alongside the Holdout-3.5 memory-mode landing
// (WIT: `host-provider.attach-memory` + `host-provider-memory` record
// + `string-encoding` variant; raw-extern:
// `wasmcm_host_provider_attach_memory`; runtime-guest state carries
// `Option<HostCallbackMemory>` on each `HostProviderEntry` and both
// `wasmcm_instantiate_with_imports_v2` callsites project it back onto
// `ImportedInstance::HostCallback.memory`). The WIT surface grew a
// new resource method + a new raw extern, so the guest blob's
// canonical exports table shifted — the deterministic SHA drifted
// accordingly. Regenerate with `just build-runtime-guest`.
const EXPECTED_TASK36_SHA: &str =
    "664b5a18713530e327d1cb81022072e66171b044b30b865a7c76fe09d936ddff";

/// SHA of the profile-tuned cargo output BEFORE wasm-opt runs. When the
/// developer built via plain `cargo build -p wasmcm-runtime-guest
/// --target wasm32-unknown-unknown --release` (skipping `just
/// build-runtime-guest`), this SHA — not `EXPECTED_TASK36_SHA` — is
/// what's on disk. The test recognizes this and skips with a hint
/// rather than failing loudly.
// Refreshed 2026-07-28 alongside EXPECTED_TASK36_SHA (Holdout-3.5).
const PRE_WASM_OPT_SHA: &str =
    "0c3c1199d3a36732721fee057e22552786b698039ad92a9c2940b93560853326";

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
    if EXPECTED_TASK36_SHA.is_empty() {
        // ADR-010 Phase 2A landing: the SHA gets refreshed on the
        // first successful build after this test runs. Emit the
        // observed SHA for the follow-up commit to record.
        eprintln!("TASK37_COMPONENTIZE_SHA_OBSERVED={sha}");
        return;
    }
    if sha == PRE_WASM_OPT_SHA {
        // Developer ran plain `cargo build` rather than the canonical
        // `just build-runtime-guest` recipe. The bytes are valid but
        // haven't been through wasm-opt yet — skip rather than fail so
        // `cargo test --workspace` remains a smooth first-run
        // experience.
        skip("guest blob is pre-wasm-opt; run `just build-runtime-guest` for post-opt SHA");
        return;
    }
    assert_eq!(
        sha, EXPECTED_TASK36_SHA,
        "runtime-guest blob SHA drifted vs. Task 36 receipt (post-wasm-opt)"
    );
}
