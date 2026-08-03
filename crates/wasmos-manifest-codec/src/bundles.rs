//! Capability bundles — named groups of component-refs that
//! expand into a `deployment-manifest` at build time.
//!
//! Design §16.2: "Named groupings — `minimal-runtime`,
//! `distributed-runtime`, `database-runtime`, `ai-runtime` —
//! expand at manifest build time to a fixed digest closure. This
//! is a build-time convenience, not a runtime feature."
//!
//! The delivery layer at runtime never sees bundle names — it
//! sees an already-expanded manifest whose `components` array
//! contains every ref the bundles contributed. Expansion happens
//! in a build script, in CI, or via the `wasmos-manifest` CLI.
//!
//! ## Contract
//!
//! [`expand_bundles`] takes a base manifest, a bundle registry,
//! and a list of bundle names. It:
//!
//! 1. Looks up each name in the registry. Missing names fail
//!    fast with [`BundleError::UnknownBundle`] naming the
//!    specific unknown bundle.
//! 2. Concatenates each bundle's component-refs onto the base
//!    manifest's `components` list.
//! 3. Deduplicates by digest — a ref that already appears in
//!    the base or in an earlier bundle is not duplicated.
//! 4. Returns a new manifest; the input is not mutated.
//!
//! Bundles cannot override the three required fields
//! (`control-plane`, `controller`, `target`). They contribute
//! only to the `components` list — the resolver's fetch set.
//!
//! ## Bundle sources
//!
//! - **Registry-in-code.** Callers construct a
//!   [`BundleRegistry`] and register bundles programmatically.
//!   Suitable for a Rust build.rs.
//! - **Registry-in-JSON.** A JSON registry file (`{name:
//!   {components: [ref, ref, ...]}}`) parses via
//!   [`BundleRegistry::from_json`]. Suitable for CI and the
//!   `wasmos-manifest` CLI.
//!
//! Neither shape ships with named bundles preloaded — the
//! ecosystem defines its own.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::types::{ComponentRef, DeploymentManifest};

/// One capability bundle — a name plus the component-refs it
/// contributes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bundle {
    #[serde(default)]
    pub components: Vec<ComponentRef>,
}

/// Registry of well-known bundles for a build. Keys are bundle
/// names as they appear in build-script / CLI invocations.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BundleRegistry {
    bundles: BTreeMap<String, Bundle>,
}

impl BundleRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self {
            bundles: BTreeMap::new(),
        }
    }

    pub fn insert(&mut self, name: impl Into<String>, bundle: Bundle) {
        self.bundles.insert(name.into(), bundle);
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Bundle> {
        self.bundles.get(name)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.bundles.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bundles.is_empty()
    }

    /// Parse a JSON registry file — top-level object mapping
    /// bundle name to bundle body.
    ///
    /// # Errors
    ///
    /// [`serde_json::Error`] on any deserialization failure.
    pub fn from_json(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(bytes)
    }
}

#[derive(Debug, Error)]
pub enum BundleError {
    #[error("unknown bundle `{0}` — not in registry")]
    UnknownBundle(String),
}

/// Expand `bundles` into a copy of `base` with each bundle's
/// component-refs appended (dedup by digest).
///
/// # Errors
///
/// [`BundleError::UnknownBundle`] on the first bundle name not in
/// `registry`.
pub fn expand_bundles(
    base: &DeploymentManifest,
    registry: &BundleRegistry,
    bundles: &[&str],
) -> Result<DeploymentManifest, BundleError> {
    let mut out = base.clone();

    // Seed the seen-set with the digests already in the base so
    // bundles that name refs the base already carries do not
    // duplicate them.
    let mut seen: HashSet<String> = HashSet::new();
    seen.insert(base.control_plane.digest.clone());
    seen.insert(base.controller.digest.clone());
    seen.insert(base.target.digest.clone());
    for c in &base.components {
        seen.insert(c.digest.clone());
    }

    for name in bundles {
        let bundle = registry
            .get(name)
            .ok_or_else(|| BundleError::UnknownBundle((*name).to_string()))?;
        for c in &bundle.components {
            if seen.insert(c.digest.clone()) {
                out.components.push(c.clone());
            }
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ref_digest(digest: &str) -> ComponentRef {
        ComponentRef {
            digest: digest.into(),
            name: None,
            satisfies: None,
        }
    }

    fn base() -> DeploymentManifest {
        DeploymentManifest {
            control_plane: ref_digest("blake3:cp"),
            controller: ref_digest("blake3:ctl"),
            target: ref_digest("blake3:tg"),
            name: None,
            schema_version: None,
            components: vec![ref_digest("blake3:base1")],
            composition: vec![],
            workloads: vec![],
            caps_granted: vec![],
            preopens: vec![],
            required_features: vec![],
            metadata: vec![],
            manifest_digest: None,
        }
    }

    #[test]
    fn empty_bundles_list_is_a_clone() {
        let base = base();
        let registry = BundleRegistry::new();
        let expanded = expand_bundles(&base, &registry, &[]).unwrap();
        assert_eq!(expanded, base);
    }

    #[test]
    fn bundle_contributions_deduplicate() {
        let mut registry = BundleRegistry::new();
        registry.insert(
            "db",
            Bundle {
                components: vec![
                    ref_digest("blake3:db1"),
                    ref_digest("blake3:base1"), // already in base
                ],
            },
        );
        registry.insert(
            "ai",
            Bundle {
                components: vec![
                    ref_digest("blake3:ai1"),
                    ref_digest("blake3:db1"), // already contributed by db
                ],
            },
        );

        let expanded = expand_bundles(&base(), &registry, &["db", "ai"]).unwrap();
        let digests: Vec<&str> = expanded
            .components
            .iter()
            .map(|c| c.digest.as_str())
            .collect();
        assert_eq!(digests, vec!["blake3:base1", "blake3:db1", "blake3:ai1"]);
    }

    #[test]
    fn unknown_bundle_names_which_one() {
        let registry = BundleRegistry::new();
        let err = expand_bundles(&base(), &registry, &["missing"]).unwrap_err();
        match err {
            BundleError::UnknownBundle(name) => assert_eq!(name, "missing"),
        }
    }

    #[test]
    fn registry_json_roundtrip() {
        let json = br#"{
            "db": { "components": [{ "digest": "blake3:db1" }] },
            "ai": { "components": [] }
        }"#;
        let registry = BundleRegistry::from_json(json).unwrap();
        assert_eq!(registry.len(), 2);
        assert_eq!(registry.get("db").unwrap().components.len(), 1);
        assert!(registry.get("ai").unwrap().components.is_empty());
        assert!(registry.get("nope").is_none());
    }

    #[test]
    fn bundle_does_not_touch_required_refs() {
        let mut registry = BundleRegistry::new();
        // A bundle that names a digest matching the control-plane
        // digest — since the seen-set is seeded with control-plane,
        // this ref is not appended to `components`.
        registry.insert(
            "shady",
            Bundle {
                components: vec![ref_digest("blake3:cp")],
            },
        );
        let expanded = expand_bundles(&base(), &registry, &["shady"]).unwrap();
        assert_eq!(expanded.control_plane, base().control_plane);
        // The base's original components list is unchanged.
        assert_eq!(expanded.components.len(), 1);
        assert_eq!(expanded.components[0].digest, "blake3:base1");
    }
}
