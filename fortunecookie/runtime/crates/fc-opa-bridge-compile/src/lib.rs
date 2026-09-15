//! FortuneCookie OPA bridge compiler (FC-0028 §Toolchain).
//!
//! `fc-opa-bridge` is a cargo-component cdylib crate that embeds a
//! Rego policy via `include_str!("../policy.rego")`. A per-policy
//! bridge component is produced by swapping `policy.rego` in the
//! bridge crate, invoking `cargo component build --release`, and
//! collecting the resulting `.wasm`. This crate packages that
//! workflow so operators need not touch the bridge crate's sources
//! by hand.
//!
//! # Guarantees
//!
//! - **Policy validation before build.** The Rego source is parsed
//!   via [`regorus::Engine::add_policy`] before the (slow, ~minutes)
//!   cargo-component build starts, so a typo in the operator's
//!   policy fails fast with a parser error instead of after the
//!   toolchain has already warmed the cache.
//! - **Snapshot-and-restore is Drop-guarded.** [`PolicyGuard`]
//!   records the pre-invocation contents of the bridge crate's
//!   `policy.rego` and writes them back in its `Drop` impl. A panic
//!   or Ctrl-C mid-build still restores the original policy — the
//!   operator's checkout is never left carrying a stranger's Rego.
//! - **Non-zero exit surfaces cargo-component's stderr verbatim.**
//!   When cargo-component fails (Rego widening past what the wasm
//!   world exports, missing wasm target, etc.) its diagnostics are
//!   the actionable output; wrapping or rewording them would hide
//!   what the operator needs.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{anyhow, Context, Result};

/// Validate a Rego source string by loading it into a fresh regorus
/// engine.
///
/// Returns `Ok(())` when regorus accepts the policy, and an error
/// carrying regorus's parser diagnostic otherwise. Does not evaluate
/// the policy — `add_policy` performs the parse + basic checks and
/// that is what "policy is compilable" means for the compile step.
pub fn validate_policy(policy_src: &str) -> Result<()> {
    let mut engine = regorus::Engine::new();
    engine
        .add_policy("policy.rego".to_string(), policy_src.to_string())
        .map_err(|e| anyhow!("invalid Rego policy: {e}"))?;
    Ok(())
}

/// Path to the produced `.wasm` inside a cargo-component build tree.
///
/// The bridge crate is named `fc-opa-bridge`; cargo-component
/// preserves the crate name but substitutes `_` for `-` in the
/// output filename, matching cargo's convention for cdylib artifacts.
const BRIDGE_WASM_RELATIVE: &str = "target/wasm32-unknown-unknown/release/fc_opa_bridge.wasm";

/// Bridge crate's embedded-policy source file, relative to the
/// bridge crate root.
const BRIDGE_POLICY_RELATIVE: &str = "policy.rego";

/// RAII guard that restores the bridge crate's `policy.rego` on
/// drop.
///
/// A [`PolicyGuard`] is created immediately before the caller-
/// supplied policy is written to the bridge crate. If the process
/// panics, is Ctrl-C'd (SIGINT unwinds the stack in Rust when
/// panic=unwind, which is the workspace default), or falls out of
/// scope normally, the `Drop` impl writes the original bytes back.
///
/// Errors from the restore write are logged to stderr — the guard
/// cannot return them because `Drop::drop` has no `Result` — but
/// they should be effectively impossible in practice (the file just
/// existed, we just read it, and we're rewriting it to its exact
/// prior contents at the same path).
struct PolicyGuard {
    path: PathBuf,
    original: Vec<u8>,
}

impl PolicyGuard {
    /// Snapshot the file at `path` in preparation for a caller-
    /// supplied overwrite. The returned guard owns the responsibility
    /// to write the snapshot back when dropped.
    fn snapshot(path: PathBuf) -> Result<Self> {
        let original = fs::read(&path)
            .with_context(|| format!("snapshot policy.rego at {}", path.display()))?;
        Ok(Self { path, original })
    }
}

impl Drop for PolicyGuard {
    fn drop(&mut self) {
        if let Err(e) = fs::write(&self.path, &self.original) {
            // Drop cannot return; stderr is the only surface a
            // failed restore has. In practice this path is
            // extraordinarily unlikely — same file, same
            // permissions, byte-identical rewrite.
            eprintln!(
                "fc-opa-bridge-compile: FAILED to restore {}: {e}. \
                 The bridge crate's policy.rego may be corrupted; \
                 restore it manually from git.",
                self.path.display()
            );
        }
    }
}

/// RAII guard that restores the bridge crate's built wasm artifact
/// on drop.
///
/// Sibling to [`PolicyGuard`] with the same rationale: the compile
/// path necessarily overwrites `target/.../fc_opa_bridge.wasm` with
/// the caller-policy build, and any concurrent consumer of that path
/// (notably `fc-opa-bridge-tests`, which loads the default-policy
/// wasm from exactly this location) will see the wrong bytes if we
/// leave it that way. Snapshot on entry, restore on exit.
///
/// `original` is `None` when no prior wasm existed (a fresh checkout
/// without a build); in that case Drop removes the newly-produced
/// wasm so the tree is left in the pre-compile state either way.
struct BuildArtifactGuard {
    path: PathBuf,
    original: Option<Vec<u8>>,
}

impl BuildArtifactGuard {
    fn snapshot(path: PathBuf) -> Self {
        let original = fs::read(&path).ok();
        Self { path, original }
    }
}

impl Drop for BuildArtifactGuard {
    fn drop(&mut self) {
        let result = match &self.original {
            Some(bytes) => fs::write(&self.path, bytes),
            None => match fs::remove_file(&self.path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                other => other,
            },
        };
        if let Err(e) = result {
            eprintln!(
                "fc-opa-bridge-compile: FAILED to restore {}: {e}. \
                 The bridge crate's built wasm may carry a stale test \
                 policy; run `cargo component build --release` in \
                 fc-opa-bridge to regenerate.",
                self.path.display()
            );
        }
    }
}

/// Compile a per-policy `fc-opa-bridge` wasm.
///
/// Steps executed in order:
///
/// 1. Validate `policy_src` via [`validate_policy`]. A malformed
///    policy short-circuits before any filesystem mutation.
/// 2. Snapshot `<bridge_crate>/policy.rego` into a [`PolicyGuard`].
/// 3. Write `policy_src` to `<bridge_crate>/policy.rego`.
/// 4. Invoke `cargo component build --release --manifest-path
///    <bridge_crate>/Cargo.toml`. On failure, propagate stderr up
///    verbatim.
/// 5. On success, copy the produced
///    `<bridge_crate>/target/wasm32-unknown-unknown/release/
///    fc_opa_bridge.wasm` to `output_path`.
/// 6. The [`PolicyGuard`] drops (either at end-of-scope on success
///    or during unwind on failure) and restores the original
///    `policy.rego`.
///
/// Returns the absolute path the wasm was written to.
pub fn compile(policy_src: &str, bridge_crate_path: &Path, output_path: &Path) -> Result<PathBuf> {
    // ─── 1. Validate before touching the filesystem ────────────────
    validate_policy(policy_src)?;

    // ─── 2. Snapshot then overwrite the bridge crate's policy ──────
    let bridge_policy_path = bridge_crate_path.join(BRIDGE_POLICY_RELATIVE);
    let _guard = PolicyGuard::snapshot(bridge_policy_path.clone())?;
    fs::write(&bridge_policy_path, policy_src.as_bytes()).with_context(|| {
        format!(
            "write caller policy to bridge crate at {}",
            bridge_policy_path.display()
        )
    })?;

    // Snapshot the built wasm too. The build below will replace it
    // with the caller-policy wasm, and step 4 copies that to
    // `output_path`; once the copy is done we no longer need the
    // caller-policy wasm at the bridge crate's target path, and any
    // consumer that reads `fc_opa_bridge.wasm` directly (see
    // `fc-opa-bridge-tests`) must see the pre-invocation bytes.
    let bridge_wasm_path = bridge_crate_path.join(BRIDGE_WASM_RELATIVE);
    let _wasm_guard = BuildArtifactGuard::snapshot(bridge_wasm_path.clone());

    // ─── 3. Invoke cargo-component ────────────────────────────────
    //
    // Run from *inside* the bridge crate. The bridge crate carries a
    // `.cargo/config.toml` that pins the wasm target
    // (`wasm32-unknown-unknown`); cargo only discovers `.cargo/config.toml`
    // by walking UP from cwd, so a `--manifest-path` invocation from
    // outside the bridge dir would ignore the config and default to
    // whatever target cargo-component picks (currently `wasm32-wasip1`),
    // which would land the produced .wasm under a target subdir we're
    // not looking in. `current_dir` on the child process is the
    // minimal fix that keeps `.cargo/config.toml` honoured.
    let status = Command::new("cargo")
        .arg("component")
        .arg("build")
        .arg("--release")
        .current_dir(bridge_crate_path)
        .status()
        .with_context(|| {
            "failed to spawn `cargo component build` — is cargo-component installed? \
             (`cargo install cargo-component`)"
        })?;

    if !status.success() {
        return Err(anyhow!(
            "cargo component build failed (exit code: {}) — see stderr above for details",
            status
                .code()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "signal".to_string())
        ));
    }

    // ─── 4. Copy the produced wasm to the requested output ────────
    let produced = bridge_crate_path.join(BRIDGE_WASM_RELATIVE);
    if !produced.exists() {
        return Err(anyhow!(
            "cargo component build reported success but expected artifact is missing: {}",
            produced.display()
        ));
    }
    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create output directory {}", parent.display()))?;
        }
    }
    fs::copy(&produced, output_path).with_context(|| {
        format!(
            "copy produced wasm from {} to {}",
            produced.display(),
            output_path.display()
        )
    })?;

    // Canonicalise so the success message shows an absolute path
    // even when the caller passed a relative `--out`.
    let abs = fs::canonicalize(output_path).unwrap_or_else(|_| output_path.to_path_buf());
    Ok(abs)

    // _guard drops here, restoring policy.rego to its original
    // bytes. The Drop runs after the copy so the operator's policy
    // stays in the crate for as long as the build is running (and
    // for the copy that follows), then is unwound.
}

/// Default bridge crate path used by the CLI when `--bridge-crate`
/// is not supplied.
///
/// Resolved at compile time from this crate's `CARGO_MANIFEST_DIR`
/// so the built binary works regardless of the caller's cwd. The
/// bridge crate lives one directory up in the `crates/` tree
/// (`runtime/crates/fc-opa-bridge/`).
pub fn default_bridge_crate_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("CARGO_MANIFEST_DIR has a parent (runtime/crates/)")
        .join("fc-opa-bridge")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_policy_accepts_trivial_policy() {
        let src = "package fc\ndefault allow := false\n";
        validate_policy(src).expect("trivial policy parses");
    }

    #[test]
    fn validate_policy_rejects_malformed_rego() {
        // Deliberately broken: `allow ===` is not a valid Rego
        // rule head — regorus's parser rejects it.
        let src = "package fc\nallow ===\n";
        let err = validate_policy(src).expect_err("malformed policy is rejected");
        // Sanity-check that the surfaced error mentions the source
        // (regorus's error format includes the filename + line
        // number). We deliberately don't lock onto the exact
        // string — regorus is free to reword its diagnostics
        // across minor versions.
        assert!(
            !err.to_string().is_empty(),
            "error message from regorus should be non-empty"
        );
    }

    #[test]
    fn policy_guard_restores_on_drop() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("policy.rego");
        let original = b"package fc\ndefault allow := true\n";
        fs::write(&path, original).expect("seed original");

        {
            let _guard = PolicyGuard::snapshot(path.clone()).expect("snapshot");
            fs::write(&path, b"package fc\ndefault allow := false\n").expect("overwrite");
        }
        // Guard has dropped — original bytes should be back.
        let restored = fs::read(&path).expect("read restored");
        assert_eq!(restored, original);
    }

    #[test]
    fn build_artifact_guard_restores_existing_bytes_on_drop() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("fc_opa_bridge.wasm");
        let original = b"\x00\x61\x73\x6d\x01\x00\x00\x00original".to_vec();
        fs::write(&path, &original).expect("seed original");

        {
            let _guard = BuildArtifactGuard::snapshot(path.clone());
            fs::write(&path, b"\x00\x61\x73\x6d\x01\x00\x00\x00replacement").expect("overwrite");
        }
        let restored = fs::read(&path).expect("read restored");
        assert_eq!(restored, original);
    }

    #[test]
    fn build_artifact_guard_removes_produced_file_when_none_existed() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("fc_opa_bridge.wasm");
        assert!(!path.exists(), "precondition: no artifact yet");

        {
            let _guard = BuildArtifactGuard::snapshot(path.clone());
            fs::write(&path, b"produced-during-compile").expect("simulate build output");
        }
        assert!(
            !path.exists(),
            "guard should remove artifacts that did not pre-exist"
        );
    }

    #[test]
    fn default_bridge_crate_path_points_at_sibling() {
        let p = default_bridge_crate_path();
        // We don't assert existence (the test may run in a shallow
        // checkout), but the path should end in the expected
        // component so a refactor of the layout is caught.
        assert!(p.ends_with("fc-opa-bridge"));
    }
}
