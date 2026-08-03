//! Rust structs mirroring `wit/deps/wasmos-manifest/types.wit`.
//!
//! Every field name, optionality, and shape follows the WIT record
//! definitions. Comments here are load-bearing where the WIT ones
//! were; when in doubt, the WIT is authoritative.

use serde::{Deserialize, Serialize};

/// `record component-ref` (types.wit:25-40). A content-addressed
/// component artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct ComponentRef {
    /// `"<algo>:<hex>"` — typically `"blake3:..."`.
    pub digest: String,
    /// Optional human-readable label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional informational note about the interface satisfied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub satisfies: Option<String>,
}

/// `record capability` (wasmos:runtime/types.wit:43-46). A named
/// capability the adapter grants to an instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Capability {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

/// `record workload-ref` (types.wit:42-59). A workload artifact —
/// content-addressed, plus the bootstrap-artifact name and
/// requested caps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct WorkloadRef {
    pub digest: String,
    pub artifact_name: String,
    /// Default `[]` per WIT — no cap request.
    #[serde(default)]
    pub requested_caps: Vec<Capability>,
}

/// `record preopen` (types.wit:62-83). A wasi:filesystem preopened
/// directory mapping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Preopen {
    pub host_path: String,
    pub guest_path: String,
}

/// `record plug-step` (types.wit:86-99). One `wac plug` composition
/// step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct PlugStep {
    pub plug_digest: String,
    pub socket_digest: String,
    pub output_digest: String,
}

/// `variant composition-step` (types.wit:105-107). `plug` is the
/// only shape today; new arms land as `variant` cases.
///
/// Encoded as external-tag JSON: `{"plug": {...}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CompositionStep {
    Plug(PlugStep),
}

/// `record deployment-manifest` (types.wit:153-201). A deployment.
///
/// Three required fields (`control-plane`, `controller`, `target`);
/// everything else has a documented default per the WIT.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct DeploymentManifest {
    pub control_plane: ComponentRef,
    pub controller: ComponentRef,
    pub target: ComponentRef,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_version: Option<String>,

    #[serde(default)]
    pub components: Vec<ComponentRef>,
    #[serde(default)]
    pub composition: Vec<CompositionStep>,
    #[serde(default)]
    pub workloads: Vec<WorkloadRef>,
    #[serde(default)]
    pub caps_granted: Vec<Capability>,
    #[serde(default)]
    pub preopens: Vec<Preopen>,
    #[serde(default)]
    pub required_features: Vec<String>,
    /// `list<tuple<string, string>>` — two-element JSON arrays.
    #[serde(default)]
    pub metadata: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_digest: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimal_manifest_parses() {
        let json = br#"{
            "control-plane": { "digest": "blake3:aa" },
            "controller":    { "digest": "blake3:bb" },
            "target":        { "digest": "blake3:cc" }
        }"#;
        let m: DeploymentManifest = serde_json::from_slice(json).unwrap();
        assert_eq!(m.control_plane.digest, "blake3:aa");
        assert!(m.components.is_empty());
        assert!(m.name.is_none());
    }

    #[test]
    fn full_manifest_roundtrips() {
        let original = DeploymentManifest {
            control_plane: ComponentRef {
                digest: "blake3:aa".into(),
                name: Some("adapter-wasmtime".into()),
                satisfies: Some("wasmos:runtime/control".into()),
            },
            controller: ComponentRef {
                digest: "blake3:bb".into(),
                name: None,
                satisfies: None,
            },
            target: ComponentRef {
                digest: "blake3:cc".into(),
                name: Some("app".into()),
                satisfies: None,
            },
            name: Some("demo".into()),
            schema_version: Some("0.1.0".into()),
            components: vec![ComponentRef {
                digest: "blake3:dd".into(),
                name: None,
                satisfies: None,
            }],
            composition: vec![CompositionStep::Plug(PlugStep {
                plug_digest: "blake3:dd".into(),
                socket_digest: "blake3:cc".into(),
                output_digest: "blake3:ee".into(),
            })],
            workloads: vec![WorkloadRef {
                digest: "blake3:ff".into(),
                artifact_name: "work".into(),
                requested_caps: vec![Capability {
                    name: "wasi:filesystem".into(),
                    scope: Some("/data".into()),
                }],
            }],
            caps_granted: vec![Capability {
                name: "wasi:cli".into(),
                scope: None,
            }],
            preopens: vec![Preopen {
                host_path: "/tmp/blobs".into(),
                guest_path: "/blobs".into(),
            }],
            required_features: vec!["component-model".into()],
            metadata: vec![("env".into(), "prod".into())],
            manifest_digest: Some("blake3:00".into()),
        };
        let json = serde_json::to_vec(&original).unwrap();
        let parsed: DeploymentManifest = serde_json::from_slice(&json).unwrap();
        assert_eq!(parsed, original);
    }

    #[test]
    fn composition_step_json_shape() {
        let step = CompositionStep::Plug(PlugStep {
            plug_digest: "blake3:aa".into(),
            socket_digest: "blake3:bb".into(),
            output_digest: "blake3:cc".into(),
        });
        let s = serde_json::to_string(&step).unwrap();
        // External-tag encoding for a single-arm variant.
        assert!(s.starts_with(r#"{"plug":"#), "got: {s}");
    }

    /// Conformance driver. Reads `tests/conformance/manifest-parse.json`
    /// — the same file `packages/wasmos-shim/src/manifest.test.ts`
    /// iterates — and asserts the Rust codec agrees on every case:
    /// valid inputs parse and round-trip; reject cases surface as
    /// `CodecError::Json` (the Rust arm of the shared
    /// `configuration-invalid` taxonomy tag). Regenerate with
    /// `just regen-conformance-vectors`; see `tests/conformance/README.md`.
    mod conformance {
        use std::path::PathBuf;

        use serde::Deserialize;

        use crate::{parse, to_json_pretty, CodecError};

        /// Tagged on the `parse` field so serde disambiguates without
        /// falling back to `untagged` (which mis-picks the first
        /// variant whose fields all match — every case here has a
        /// `parse` field, so ordering alone is not enough).
        #[derive(Debug, Deserialize)]
        #[serde(tag = "parse", rename_all = "lowercase")]
        enum Expected {
            Ok { roundtrip: bool },
            Reject { tag: String },
        }

        #[derive(Debug, Deserialize)]
        struct Case {
            name: String,
            #[allow(dead_code)] // human-readable context on failure
            description: String,
            input: String,
            expected: Expected,
        }

        fn vectors_path() -> PathBuf {
            let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            p.pop(); // wasmos-manifest-codec/
            p.pop(); // crates/
            p.push("tests/conformance/manifest-parse.json");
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
        fn manifest_parse_vectors() {
            let cases = load();
            assert!(!cases.is_empty(), "manifest-parse.json must not be empty");

            for c in &cases {
                match &c.expected {
                    Expected::Ok { roundtrip } => {
                        let parsed = parse(c.input.as_bytes()).unwrap_or_else(|e| {
                            panic!("case `{}`: expected parse ok, got {e:?}", c.name)
                        });
                        if *roundtrip {
                            let bytes = to_json_pretty(&parsed).unwrap_or_else(|e| {
                                panic!("case `{}`: serialize failed: {e:?}", c.name)
                            });
                            let reparsed = parse(&bytes).unwrap_or_else(|e| {
                                panic!("case `{}`: re-parse failed: {e:?}", c.name)
                            });
                            assert_eq!(
                                parsed, reparsed,
                                "case `{}`: round-trip lost information",
                                c.name
                            );
                        }
                    }
                    Expected::Reject { tag: taxonomy } => {
                        assert_eq!(
                            taxonomy, "configuration-invalid",
                            "case `{}`: this crate only maps `configuration-invalid`; got `{taxonomy}`",
                            c.name
                        );
                        let result = parse(c.input.as_bytes());
                        match result {
                            Err(CodecError::Json(_)) => { /* mapped */ }
                            Ok(m) => panic!(
                                "case `{}`: expected rejection `{taxonomy}`, got Ok({m:?})",
                                c.name
                            ),
                        }
                    }
                }
            }
        }
    }
}
