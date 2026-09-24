//! Integration tests for fc-opa-bridge-compile.
//!
//! Exercises the compile path end-to-end with a real cargo-component
//! invocation. The test requires `cargo-component` on PATH; when it
//! is absent (or the wasm32-unknown-unknown target is missing) the
//! test skips with an eprintln! banner rather than failing so this
//! crate stays testable in environments that don't have the wasm
//! toolchain provisioned.
//!
//! Also verifies the load-bearing invariant of §Snapshot-and-restore:
//! after any `compile()` invocation (success OR failure) the bridge
//! crate's `policy.rego` matches its pre-invocation contents byte-
//! for-byte. The failing-invocation branch runs unconditionally
//! because it does NOT need cargo-component — an invalid Rego string
//! fails at the `validate_policy` gate before the subprocess spawns.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use fc_opa_bridge_compile::{compile, default_bridge_crate_path};

/// Simple, always-valid Rego source used for the round-trip.
const TRIVIAL_POLICY: &str = "package fc\n\
default allow := false\n\
allow if { input.attributes[\"compile.test-allow\"] == \"true\" }\n";

/// FC-0029 §54 demo policy shipped at
/// `fortunecookie/spec/examples/fc0029-forge-upstream-merge.rego`.
/// Loaded at test time via `include_str!` so a policy edit is
/// caught by a re-run instead of silently drifting from the
/// checked-in shape.
const FORGE_UPSTREAM_MERGE_POLICY: &str = include_str!(
    "../../../../spec/examples/fc0029-forge-upstream-merge.rego"
);

#[test]
fn forge_upstream_merge_demo_policy_parses() {
    // Sanity check — the FC-0029 §54 demo policy at
    // spec/examples/fc0029-forge-upstream-merge.rego is a
    // syntactically valid Rego source that regorus's `add_policy`
    // parser accepts. Guards against silent drift when the demo
    // policy is edited.
    fc_opa_bridge_compile::validate_policy(FORGE_UPSTREAM_MERGE_POLICY)
        .expect("demo policy must parse");
}

fn cargo_component_available() -> bool {
    Command::new("cargo")
        .arg("component")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Read the bridge crate's `policy.rego` — used as a fixture for the
/// snapshot-and-restore invariant.
fn bridge_policy_bytes() -> Vec<u8> {
    let path = default_bridge_crate_path().join("policy.rego");
    fs::read(&path).unwrap_or_else(|e| panic!("read bridge policy at {}: {e}", path.display()))
}

/// End-to-end: compile the trivial policy into a wasm artifact and
/// assert the wasm was written and is non-trivially sized (a real
/// component built from a fc-opa-bridge is several MB even at
/// release).
#[test]
fn compile_produces_wasm_when_toolchain_available() {
    if !cargo_component_available() {
        eprintln!(
            "SKIP: cargo-component not found on PATH; \
             install with `cargo install cargo-component` to run this test"
        );
        return;
    }

    let bridge = default_bridge_crate_path();
    if !bridge.join("Cargo.toml").exists() {
        eprintln!(
            "SKIP: bridge crate not present at {} (shallow checkout?)",
            bridge.display()
        );
        return;
    }

    // Snapshot the bridge policy before we run so we can prove the
    // restore invariant held after the compile.
    let pre = bridge_policy_bytes();

    let out_dir = tempfile::tempdir().expect("tempdir");
    let out_path = out_dir.path().join("bridge.wasm");

    let produced = compile(TRIVIAL_POLICY, &bridge, &out_path).unwrap_or_else(|e| {
        // Always verify the restore invariant on the way out — a
        // failed build must NOT leave the operator's policy in the
        // bridge crate. Then re-panic so the failure is loud (we
        // already gated on cargo-component being present, so a
        // failure here is a real bug, not a missing-toolchain
        // skip).
        let post = bridge_policy_bytes();
        assert_eq!(
            pre, post,
            "policy.rego must be restored even on build failure"
        );
        panic!("compile() failed: {e:?}");
    });

    // Basic artifact checks: file exists, non-trivially sized.
    let meta = fs::metadata(&produced).expect("stat produced wasm");
    assert!(meta.is_file(), "produced path should be a file");
    assert!(
        meta.len() > 100_000,
        "produced wasm should be substantial (>100KB); got {} bytes",
        meta.len()
    );

    // Cheap wasm-header sniff — component-model .wasm files start
    // with `\0asm` (magic) + version. We accept either core wasm
    // (\x01) or a component preamble, since cargo-component may
    // emit either depending on the wit-bindgen version.
    let bytes = fs::read(&produced).expect("read produced wasm");
    assert_eq!(&bytes[0..4], b"\0asm", "wasm magic mismatch");

    // Restore invariant: bridge policy back to its original bytes.
    let post = bridge_policy_bytes();
    assert_eq!(pre, post, "policy.rego must be restored after compile");
}

/// Snapshot-and-restore invariant on the fail-fast path (invalid
/// Rego). Runs unconditionally because it does not need cargo-
/// component — validate_policy rejects the source before the
/// subprocess would spawn.
#[test]
fn invalid_policy_does_not_touch_bridge_crate() {
    let bridge = default_bridge_crate_path();
    if !bridge.join("policy.rego").exists() {
        eprintln!(
            "SKIP: bridge crate not present at {} (shallow checkout?)",
            bridge.display()
        );
        return;
    }
    let pre = bridge_policy_bytes();

    let out_dir = tempfile::tempdir().expect("tempdir");
    let out_path: PathBuf = out_dir.path().join("bridge.wasm");

    let err = compile("package fc\nallow ===\n", &bridge, &out_path)
        .expect_err("malformed Rego must be rejected");
    assert!(
        err.to_string().to_lowercase().contains("policy") || err.to_string().contains("Rego"),
        "error should mention the policy/Rego source; got: {err}"
    );

    // The fail-fast branch short-circuits before PolicyGuard is
    // constructed, so the bridge's policy.rego was never touched.
    let post = bridge_policy_bytes();
    assert_eq!(
        pre, post,
        "bridge policy must be unmodified on validate-failure"
    );
    assert!(
        !out_path.exists(),
        "no wasm should be produced on validate-failure"
    );
}
