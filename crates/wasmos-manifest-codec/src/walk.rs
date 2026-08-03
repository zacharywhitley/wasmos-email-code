//! Enumerate every content-addressed digest a manifest references,
//! in the order a resolver should fetch them.
//!
//! Order:
//!
//! 1. `control-plane` — has to boot before the target can run.
//! 2. `controller` — admission runs before the target.
//! 3. `target`.
//! 4. `components` — additional inputs the composition steps reference.
//! 5. `composition` — each `plug` step names three digests (plug,
//!    socket, output). The output digest is what the composed
//!    artifact will hash to; the resolver may prefetch it if the
//!    composition is cached, else it is produced by running the step.
//! 6. `workloads` — the payload the target consumes at runtime.
//!
//! This function returns the digests in that order, deduplicated
//! (later occurrences dropped) but preserving first-seen ordering.
//! Digests are returned as raw strings — parsing/validation is the
//! caller's job so this helper stays cheap and infallible.

use crate::types::{CompositionStep, DeploymentManifest};

/// Return every digest the manifest names, in resolver-fetch order,
/// deduplicated by first occurrence.
#[must_use]
pub fn walk_digests(manifest: &DeploymentManifest) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();

    let push = |digest: &str, out: &mut Vec<String>, seen: &mut std::collections::HashSet<String>| {
        if seen.insert(digest.to_string()) {
            out.push(digest.to_string());
        }
    };

    push(&manifest.control_plane.digest, &mut out, &mut seen);
    push(&manifest.controller.digest, &mut out, &mut seen);
    push(&manifest.target.digest, &mut out, &mut seen);

    for c in &manifest.components {
        push(&c.digest, &mut out, &mut seen);
    }
    for step in &manifest.composition {
        match step {
            CompositionStep::Plug(p) => {
                push(&p.plug_digest, &mut out, &mut seen);
                push(&p.socket_digest, &mut out, &mut seen);
                push(&p.output_digest, &mut out, &mut seen);
            }
        }
    }
    for w in &manifest.workloads {
        push(&w.digest, &mut out, &mut seen);
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Capability, ComponentRef, PlugStep, WorkloadRef};

    #[test]
    fn walks_in_order_and_dedupes() {
        let m = DeploymentManifest {
            control_plane: ComponentRef {
                digest: "blake3:cp".into(),
                name: None,
                satisfies: None,
            },
            controller: ComponentRef {
                digest: "blake3:ctl".into(),
                name: None,
                satisfies: None,
            },
            target: ComponentRef {
                digest: "blake3:tg".into(),
                name: None,
                satisfies: None,
            },
            name: None,
            schema_version: None,
            components: vec![
                ComponentRef {
                    digest: "blake3:c1".into(),
                    name: None,
                    satisfies: None,
                },
                // Duplicate of target — should not appear twice.
                ComponentRef {
                    digest: "blake3:tg".into(),
                    name: None,
                    satisfies: None,
                },
            ],
            composition: vec![CompositionStep::Plug(PlugStep {
                plug_digest: "blake3:c1".into(), // already seen
                socket_digest: "blake3:cp".into(), // already seen
                output_digest: "blake3:out".into(), // new
            })],
            workloads: vec![WorkloadRef {
                digest: "blake3:w1".into(),
                artifact_name: "w".into(),
                requested_caps: vec![Capability {
                    name: "wasi:cli".into(),
                    scope: None,
                }],
            }],
            caps_granted: vec![],
            preopens: vec![],
            required_features: vec![],
            metadata: vec![],
            manifest_digest: None,
        };

        assert_eq!(
            walk_digests(&m),
            vec![
                "blake3:cp".to_string(),
                "blake3:ctl".to_string(),
                "blake3:tg".to_string(),
                "blake3:c1".to_string(),
                "blake3:out".to_string(),
                "blake3:w1".to_string(),
            ]
        );
    }

    /// Conformance driver. Reads `tests/conformance/manifest-walk.json`
    /// — the same file `packages/wasmos-shim/src/manifest.test.ts`
    /// iterates — and asserts the digest closure this crate produces
    /// matches the pinned order on every case. Regenerate with
    /// `just regen-conformance-vectors`; see `tests/conformance/README.md`.
    mod conformance {
        use std::path::PathBuf;

        use serde::Deserialize;

        use super::walk_digests;
        use crate::types::DeploymentManifest;

        #[derive(Debug, Deserialize)]
        struct Case {
            name: String,
            #[allow(dead_code)] // human-readable context on failure
            description: String,
            manifest: DeploymentManifest,
            expected: Vec<String>,
        }

        fn vectors_path() -> PathBuf {
            let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            p.pop(); // wasmos-manifest-codec/
            p.pop(); // crates/
            p.push("tests/conformance/manifest-walk.json");
            p
        }

        fn load() -> Vec<Case> {
            let path = vectors_path();
            let bytes = std::fs::read(&path)
                .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
        }

        #[test]
        fn walk_vectors() {
            let cases = load();
            assert!(!cases.is_empty(), "manifest-walk.json must not be empty");
            for c in &cases {
                let got = walk_digests(&c.manifest);
                assert_eq!(
                    got, c.expected,
                    "case `{}`: walk order mismatch",
                    c.name
                );
            }
        }
    }
}
