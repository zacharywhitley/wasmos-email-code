//! CLI-level integration tests for session lifecycle and token
//! revocation. Kept separate from the unit-test tree in `src/` so we
//! can invoke the built binary directly via `CARGO_BIN_EXE_*`.

use std::process::Command;

fn cli_path() -> std::path::PathBuf {
    env!("CARGO_BIN_EXE_tegmentum-daemon").into()
}

/// `tegmentum-daemon revoke-token <jti-hex>` writes a new entry to the
/// denylist and prints a confirmation line. A second invocation on the
/// same jti is a no-op with a distinct message.
#[test]
fn revoke_token_subcommand_prints_confirmation() {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("revoked.jti");

    let jti_hex = "00112233445566778899aabbccddeeff";

    let out = Command::new(cli_path())
        .arg("revoke-token")
        .arg(jti_hex)
        .arg("--revocation")
        .arg(&path)
        .output()
        .expect("spawn daemon");
    assert!(
        out.status.success(),
        "first revoke should succeed; stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("revoked jti"),
        "expected confirmation in stdout, got: {stdout:?}"
    );
    assert!(
        stdout.contains(jti_hex),
        "expected the jti hex echoed back, got: {stdout:?}"
    );

    // File should contain the jti.
    let contents = std::fs::read_to_string(&path).expect("read denylist");
    assert!(
        contents.contains(jti_hex),
        "denylist file should carry the jti; got {contents:?}"
    );

    // Second revoke is a no-op with a distinct message.
    let out2 = Command::new(cli_path())
        .arg("revoke-token")
        .arg(jti_hex)
        .arg("--revocation")
        .arg(&path)
        .output()
        .expect("spawn daemon");
    assert!(out2.status.success(), "no-op revoke should still succeed");
    let stdout2 = String::from_utf8_lossy(&out2.stdout);
    assert!(
        stdout2.contains("already revoked"),
        "second revoke should note it was a no-op, got: {stdout2:?}"
    );

    // Denylist file should still have just one line.
    let contents = std::fs::read_to_string(&path).expect("read denylist");
    let lines: Vec<&str> = contents.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(lines.len(), 1, "no-op must not duplicate the entry");
}

/// A malformed jti (wrong length / non-hex chars) is rejected with a
/// nonzero exit and a mention of the offending value.
#[test]
fn revoke_token_rejects_bad_hex() {
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("revoked.jti");

    let out = Command::new(cli_path())
        .arg("revoke-token")
        .arg("not-hex")
        .arg("--revocation")
        .arg(&path)
        .output()
        .expect("spawn daemon");
    assert!(
        !out.status.success(),
        "bad hex should fail with a nonzero exit"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("hex"),
        "stderr should mention hex; got: {stderr:?}"
    );
    // Denylist file must not have been created.
    assert!(
        !path.exists(),
        "no denylist file should have been written for a bad input"
    );
}
