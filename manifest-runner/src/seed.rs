//! Wasm-as-seed manifest description.
//!
//! A "seed" component exports `tegmentum:manifest/seed.describe`
//! and returns the typed `deployment-manifest` record. The CLI (or
//! any embedder) detects the export, instantiates the seed, calls
//! describe(), and runs the returned manifest.
//!
//! Serialization is an implementation detail of the seed component —
//! the WIT contract carries the typed record. This module uses the
//! bindgen'd host-side accessors in `wasmtime_wit_impl::seed` to
//! unmarshal the record without touching JSON.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};
use wasmtime_wit_impl::seed::ManifestSeed;
use wasmtime_wit_impl::seed::exports::tegmentum::manifest::seed::Guest;
use wasmtime_wit_impl::seed::tegmentum::manifest::types as wit;

use crate::manifest::{
    Capability, ComponentRef, CompositionStep, DeploymentManifest, PlugStep, Preopen,
    WorkloadRef,
};

/// Fully-qualified name of the export a seed must implement.
const SEED_INTERFACE: &str = "tegmentum:manifest/seed@0.1.0";

/// Sniff a component's exports for the seed interface. Returns true
/// if the component exports `tegmentum:manifest/seed@0.1.0`.
pub fn is_seed(component_bytes: &[u8]) -> bool {
    let engine = Engine::default();
    let Ok(component) = Component::from_binary(&engine, component_bytes) else {
        return false;
    };
    let ty = component.component_type();
    let mut found = false;
    for (name, _) in ty.exports(&engine) {
        if name == SEED_INTERFACE {
            found = true;
            break;
        }
    }
    found
}

/// Instantiate a seed component, call `describe()`, and return the
/// resulting `DeploymentManifest`. Paths in the returned record are
/// resolved relative to the seed file's directory — natural for a
/// seed that bundles its dependencies alongside itself.
pub async fn describe(seed_path: &Path) -> Result<DeploymentManifest> {
    let bytes = std::fs::read(seed_path)
        .with_context(|| format!("reading seed {}", seed_path.display()))?;

    let engine = Engine::default();
    let component = Component::from_binary(&engine, &bytes)
        .map_err(anyhow::Error::from)
        .context("compiling seed component")?;
    // Empty linker — the seed world has no host imports beyond
    // types-only WIT (nothing to register).
    let linker: Linker<()> = Linker::new(&engine);
    let mut store = Store::new(&engine, ());

    let seed = ManifestSeed::instantiate_async(&mut store, &component, &linker)
        .await
        .map_err(anyhow::Error::from)
        .context("instantiating seed")?;

    let wit_manifest = seed
        .tegmentum_manifest_seed()
        .call_describe(&mut store)
        .await
        .map_err(anyhow::Error::from)
        .context("calling seed describe()")?
        .map_err(|e| anyhow::anyhow!("seed describe returned error: {e}"))?;

    // Convert bindgen's typed record → the manifest-runner's internal
    // record. Same shape; the boundary is because the bindgen'd
    // structs are generated code without our serde derives.
    let mut manifest = convert(wit_manifest);

    if let Some(base) = seed_path.parent() {
        resolve_paths(&mut manifest, base);
    }
    Ok(manifest)
}

fn convert(m: wit::DeploymentManifest) -> DeploymentManifest {
    DeploymentManifest {
        name: m.name,
        control_plane: convert_component(m.control_plane),
        controller: convert_component(m.controller),
        target: convert_component(m.target),
        schema_version: m.schema_version,
        components: m.components.into_iter().map(convert_component).collect(),
        composition: m
            .composition
            .into_iter()
            .map(convert_composition_step)
            .collect(),
        workloads: m.workloads.into_iter().map(convert_workload).collect(),
        caps_granted: m.caps_granted.into_iter().map(convert_capability).collect(),
        preopens: m.preopens.into_iter().map(convert_preopen).collect(),
        required_features: m.required_features,
        metadata: m.metadata,
        manifest_digest: m.manifest_digest,
    }
}

fn convert_component(c: wit::ComponentRef) -> ComponentRef {
    let path = extract_path_hint(c.satisfies.as_deref());
    ComponentRef {
        digest: c.digest,
        name: c.name,
        satisfies: c.satisfies,
        // The WIT record has no `path` field — that's a
        // manifest-runner-side convenience for on-disk lookups. A
        // seed that wants to point at a specific file adds it via
        // the record's satisfies note; a real system uses digest
        // resolution against a blob store. For MVP, seeds encode
        // paths via a `path=…` prefix on `satisfies`. If that's
        // absent, the runner will error at digest verification
        // when it tries to read bytes.
        path,
    }
}

fn convert_workload(w: wit::WorkloadRef) -> WorkloadRef {
    WorkloadRef {
        digest: w.digest,
        artifact_name: w.artifact_name,
        requested_caps: w.requested_caps.into_iter().map(convert_capability).collect(),
        // Same story as ComponentRef — no path in WIT.
        path: None,
    }
}

fn convert_capability(c: wit::Capability) -> Capability {
    Capability {
        name: c.name,
        scope: c.scope,
    }
}

fn convert_preopen(p: wit::Preopen) -> Preopen {
    Preopen {
        host_path: PathBuf::from(p.host_path),
        guest_path: p.guest_path,
    }
}

fn convert_composition_step(s: wit::CompositionStep) -> CompositionStep {
    match s {
        wit::CompositionStep::Plug(p) => CompositionStep::Plug(PlugStep {
            plug_digest: p.plug_digest,
            socket_digest: p.socket_digest,
            output_digest: p.output_digest,
        }),
    }
}

/// The WIT record intentionally doesn't carry filesystem paths — a
/// production manifest is content-addressed and paths are resolved
/// by the runner from a blob store keyed on digest. For MVP demos,
/// seeds encode a hint in the `satisfies` string of the form
/// `"path=<relative-or-absolute>"` (as ONE part of a semicolon-
/// separated list; other parts describe the component). This helper
/// extracts that hint when present.
///
/// A future release replaces this with real content-addressed lookup
/// against a wasi:filesystem preopen or an OCI-registry resolver;
/// the seed WIT stays the same.
fn extract_path_hint(satisfies: Option<&str>) -> Option<PathBuf> {
    let s = satisfies?;
    for part in s.split(';').map(str::trim) {
        if let Some(rest) = part.strip_prefix("path=") {
            return Some(PathBuf::from(rest));
        }
    }
    None
}

fn resolve_paths(manifest: &mut DeploymentManifest, base: &Path) {
    let resolve = |c: &mut ComponentRef| {
        if let Some(p) = &c.path {
            if p.is_relative() {
                c.path = Some(base.join(p));
            }
        }
    };
    resolve(&mut manifest.control_plane);
    resolve(&mut manifest.controller);
    resolve(&mut manifest.target);
    for c in &mut manifest.components {
        resolve(c);
    }
    for w in &mut manifest.workloads {
        if let Some(p) = &w.path {
            if p.is_relative() {
                w.path = Some(base.join(p));
            }
        }
    }
    for p in &mut manifest.preopens {
        if p.host_path.is_relative() {
            p.host_path = base.join(&p.host_path);
        }
    }
}

// Silence unused-import warnings when only the type paths are used.
#[allow(dead_code)]
type _Ensure = Guest;
