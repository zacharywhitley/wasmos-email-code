//! Sanity checks over the corpus emitted by `bin/gen_signatures.rs`.
//!
//! These tests intentionally live off the runner API — the wave-25
//! runner (agent 1's slice) is still under construction. Instead, we
//! walk the fixture tree and assert a few load-bearing properties:
//!
//! * every `.fc` file has a paired `.expected.toml` and vice versa;
//! * every `.expected.toml` is valid TOML;
//! * every `.fc` file frames as an [`fc_artifact::Envelope`];
//! * every `.expected.toml` for a `[verification]` case surfaces a
//!   recognised `decision` variant;
//! * every `.expected.toml` for an `[error]` case names a non-empty
//!   `kind`.
//!
//! These are the minimum invariants a downstream runner needs from
//! the corpus. When the runner lands, its integration tests will
//! replace these; until then, the sanity suite guards the corpus
//! from silent drift.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use fc_artifact::Envelope;
use serde::Deserialize;

fn fixtures_root() -> PathBuf {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(manifest_dir)
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .expect("repo root")
        .to_path_buf()
        .join("spec")
        .join("conformance")
        .join("fixtures")
}

fn walk_categories() -> Vec<PathBuf> {
    let root = fixtures_root();
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&root).expect("read fixtures root") {
        let entry = entry.expect("dir entry");
        let path = entry.path();
        if path.is_dir() {
            out.push(path);
        }
    }
    out.sort();
    out
}

fn collect_fixture_pairs(category: &Path) -> Vec<(PathBuf, PathBuf)> {
    let mut fc_stems: BTreeSet<String> = BTreeSet::new();
    for entry in std::fs::read_dir(category).expect("read category") {
        let path = entry.expect("dir entry").path();
        if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
            if let Some(stem) = name.strip_suffix(".fc") {
                fc_stems.insert(stem.to_string());
            }
        }
    }
    fc_stems
        .into_iter()
        .map(|stem| {
            let fc = category.join(format!("{stem}.fc"));
            let toml = category.join(format!("{stem}.expected.toml"));
            (fc, toml)
        })
        .collect()
}

#[derive(Debug, Deserialize)]
struct Expected {
    verification: Option<VerificationBlock>,
    error: Option<ErrorBlock>,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
struct VerificationBlock {
    decision: String,
    #[serde(default)]
    trusted_signature_count: Option<u32>,
    #[serde(default)]
    verified_signature_count: Option<u32>,
    #[serde(default)]
    threshold: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
struct ErrorBlock {
    kind: String,
    #[serde(default)]
    reason: Option<String>,
}

#[test]
fn every_fc_has_a_matching_expected_toml() {
    for category in walk_categories() {
        for (fc, toml) in collect_fixture_pairs(&category) {
            assert!(
                toml.exists(),
                "{}: missing expected.toml sibling",
                fc.display()
            );
        }
    }
}

#[test]
fn every_expected_toml_has_a_matching_fc() {
    for category in walk_categories() {
        for entry in std::fs::read_dir(&category).expect("read category") {
            let path = entry.expect("dir entry").path();
            if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                if let Some(stem) = name.strip_suffix(".expected.toml") {
                    let fc = category.join(format!("{stem}.fc"));
                    assert!(
                        fc.exists(),
                        "{}: missing .fc sibling",
                        path.display()
                    );
                }
            }
        }
    }
}

#[test]
fn every_fc_frames_as_envelope() {
    for category in walk_categories() {
        for (fc, _) in collect_fixture_pairs(&category) {
            let bytes = std::fs::read(&fc).expect("read fc");
            // Two fixtures are intentionally malformed: the failure
            // cases in signature_failures/ target the verify pipeline
            // rather than the framing layer, but even they must
            // frame — the runner cannot reach the signature step
            // otherwise. The single exception is
            // `missing-signature.fc`, whose whole point is to fail
            // as early as `SignatureTable::parse`; the envelope
            // itself is still a valid frame.
            Envelope::parse(&bytes).unwrap_or_else(|e| {
                panic!("{} did not frame as an envelope: {e}", fc.display());
            });
        }
    }
}

#[test]
fn every_expected_toml_parses_and_names_a_case() {
    for category in walk_categories() {
        for (fc, toml) in collect_fixture_pairs(&category) {
            let text = std::fs::read_to_string(&toml).expect("read toml");
            let parsed: Expected = toml::from_str(&text).unwrap_or_else(|e| {
                panic!("{} did not parse as expected TOML: {e}", toml.display())
            });
            assert!(
                parsed.verification.is_some() || parsed.error.is_some(),
                "{}: expected TOML must declare either [verification] or [error] (for {})",
                toml.display(),
                fc.display()
            );
            if let Some(v) = parsed.verification {
                assert!(
                    matches!(
                        v.decision.as_str(),
                        "Allow" | "Deny" | "Abstain" | "Challenge"
                    ),
                    "{}: unknown decision variant {:?}",
                    toml.display(),
                    v.decision
                );
            }
            if let Some(e) = parsed.error {
                assert!(
                    !e.kind.trim().is_empty(),
                    "{}: [error].kind must be non-empty",
                    toml.display()
                );
            }
        }
    }
}
