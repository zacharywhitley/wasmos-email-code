//! Build-request structured file — the only argv-affecting payload the
//! fixed command wrapper reads inside the sandbox. Design brief §8.5
//! motivates this: MXC Bubblewrap launches commands through `sh -c`,
//! so untrusted workspace names / feature names / targets / paths must
//! never be concatenated into a shell command. Instead:
//!
//! 1. The host serialises an approved `BuildRequest` into
//!    `<metadata>/build-request.json`.
//! 2. The sandbox launches `wasmos-cargo-wrapper` (a trusted executable
//!    supplied from a host-controlled read-only mount — see §8.5).
//! 3. The wrapper reads the request from a fixed path, validates it,
//!    and runs cargo via an argv-level invocation (no shell).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Operation {
    Build,
    Check,
    Test,
}

impl Operation {
    /// The literal cargo subcommand this maps to. Fixed set — the
    /// enum is the policy.
    pub fn subcommand(self) -> &'static str {
        match self {
            Operation::Build => "build",
            Operation::Check => "check",
            Operation::Test => "test",
        }
    }
}

/// The host-approved build request the wrapper reads inside the
/// sandbox. All fields are structured; the wrapper constructs an
/// argv `Vec<String>` from them and launches cargo directly.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildRequest {
    pub operation: Operation,
    pub release: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
    /// Content digest of the staged source. Recorded so the wrapper
    /// can log it in build provenance.
    pub source_digest: String,
    /// Approved toolchain name (e.g. "stable", "1.84.0", "nightly").
    pub toolchain: String,
}

impl BuildRequest {
    /// Compose the cargo argv the wrapper hands to `std::process::
    /// Command`. Always `cargo <op> --locked --offline`; §5 of the
    /// design brief + §11's two-stage model mandate `--offline` for
    /// Stage B. Never adds a shell.
    pub fn argv(&self) -> Vec<String> {
        let mut argv = vec![
            "cargo".to_string(),
            self.operation.subcommand().to_string(),
            "--locked".to_string(),
            "--offline".to_string(),
        ];
        if self.release {
            argv.push("--release".to_string());
        }
        if let Some(t) = &self.target {
            argv.push("--target".to_string());
            argv.push(t.clone());
        }
        for f in &self.features {
            argv.push("--features".to_string());
            argv.push(f.clone());
        }
        argv
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_subcommand_mapping() {
        assert_eq!(Operation::Build.subcommand(), "build");
        assert_eq!(Operation::Check.subcommand(), "check");
        assert_eq!(Operation::Test.subcommand(), "test");
    }

    #[test]
    fn argv_always_includes_locked_and_offline() {
        let r = BuildRequest {
            operation: Operation::Build,
            release: false,
            target: None,
            features: vec![],
            source_digest: "sha256:x".into(),
            toolchain: "stable".into(),
        };
        let a = r.argv();
        assert!(a.iter().any(|s| s == "--locked"), "{a:?}");
        assert!(a.iter().any(|s| s == "--offline"), "{a:?}");
    }

    #[test]
    fn argv_appends_release_target_features() {
        let r = BuildRequest {
            operation: Operation::Test,
            release: true,
            target: Some("wasm32-wasip2".into()),
            features: vec!["alpha".into(), "beta".into()],
            source_digest: "sha256:x".into(),
            toolchain: "stable".into(),
        };
        let a = r.argv();
        assert_eq!(a[0..4], ["cargo", "test", "--locked", "--offline"]);
        assert!(a.iter().any(|s| s == "--release"), "{a:?}");
        assert_eq!(a.iter().position(|s| s == "--target").map(|i| &a[i + 1][..]), Some("wasm32-wasip2"));
        let feature_count = a.iter().filter(|s| *s == "--features").count();
        assert_eq!(feature_count, 2);
        assert!(a.contains(&"alpha".to_string()));
        assert!(a.contains(&"beta".to_string()));
    }

    #[test]
    fn argv_contains_no_shell_metachars() {
        // Even if a feature name had `;` in it, argv is a Vec<String>
        // and gets handed to std::process::Command directly — no shell.
        let r = BuildRequest {
            operation: Operation::Build,
            release: false,
            target: None,
            features: vec!["evil; rm -rf /".into()],
            source_digest: "sha256:x".into(),
            toolchain: "stable".into(),
        };
        let a = r.argv();
        // The whole string sits as one argv element verbatim.
        assert!(a.iter().any(|s| s == "evil; rm -rf /"), "{a:?}");
    }
}
