//! Wasm-as-seed manifest description.
//!
//! A "seed" component exports `tegmentum:manifest/seed.describe`
//! and returns a JSON-encoded `deployment-manifest`. The CLI (or any
//! embedder) detects the export, instantiates the seed, calls
//! describe(), and runs the returned manifest.
//!
//! The counterpart to `source.wit` — same intent (a programmatic
//! manifest producer), simpler contract (JSON bytes vs the typed
//! record). See `wit/deps/tegmentum-manifest/seed.wit` for the
//! contract.

use anyhow::{Context, Result};
use std::path::Path;
use wasmtime::component::{Component, Linker, Val};
use wasmtime::{Engine, Store};

use crate::manifest::DeploymentManifest;

/// Fully-qualified name of the export a seed must implement.
const SEED_INTERFACE: &str = "tegmentum:manifest/seed@0.1.0";

/// Sniff a component's exports for the seed interface. Returns true
/// if the component exports `tegmentum:manifest/seed@0.1.0.describe`.
///
/// This is a cheap in-memory check — compile the component, walk its
/// exports, discard. Callers use it to decide whether to route input
/// as a seed or as a bare-wasm target.
pub fn is_seed(component_bytes: &[u8]) -> bool {
    let engine = Engine::default();
    let Ok(component) = Component::from_binary(&engine, component_bytes) else {
        return false;
    };
    let ty = component.component_type();
    let mut found = false;
    for (name, _) in ty.imports(&engine).chain(ty.exports(&engine)) {
        if name == SEED_INTERFACE {
            found = true;
            break;
        }
    }
    found
}

/// Instantiate a seed component, call `describe()`, deserialize the
/// returned JSON, and return the `DeploymentManifest`.
///
/// The runner then uses the returned manifest exactly as if it had
/// been read from a JSON file — same executor obligations, same
/// CP-routed / ambient-fallback path.
///
/// The seed's paths are interpreted relative to the seed FILE's
/// directory. A seed that hard-codes absolute paths gets what it
/// asked for; a seed that emits relative paths gets them anchored
/// at its own on-disk location — natural for a seed that bundles
/// its dependencies next to itself.
pub async fn describe(seed_path: &Path) -> Result<DeploymentManifest> {
    let bytes = std::fs::read(seed_path)
        .with_context(|| format!("reading seed {}", seed_path.display()))?;

    let engine = Engine::default();
    let component = Component::from_binary(&engine, &bytes)
        .map_err(anyhow::Error::from)
        .context("compiling seed component")?;
    let linker: Linker<()> = Linker::new(&engine);
    let mut store = Store::new(&engine, ());

    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .map_err(anyhow::Error::from)
        .context("instantiating seed")?;

    // Resolve `tegmentum:manifest/seed@0.1.0.describe`.
    let (_kind, seed_idx) = instance
        .get_export(&mut store, None, SEED_INTERFACE)
        .ok_or_else(|| anyhow::anyhow!("seed does not export {SEED_INTERFACE}"))?;
    let (_kind, describe_idx) = instance
        .get_export(&mut store, Some(&seed_idx), "describe")
        .ok_or_else(|| anyhow::anyhow!("seed missing describe() export"))?;
    let describe = instance
        .get_func(&mut store, describe_idx)
        .ok_or_else(|| anyhow::anyhow!("seed describe is not a function"))?;

    let mut results = vec![Val::Bool(false); 1];
    describe
        .call_async(&mut store, &[], &mut results)
        .await
        .map_err(anyhow::Error::from)
        .context("calling seed describe()")?;

    // Result is `result<list<u8>, string>`. Val::Result carries an
    // Ok/Err discriminant and an optional payload.
    let json_bytes = match &results[0] {
        Val::Result(Ok(Some(payload))) => match payload.as_ref() {
            Val::List(items) => items
                .iter()
                .map(|v| match v {
                    Val::U8(b) => Ok(*b),
                    other => Err(anyhow::anyhow!(
                        "seed describe returned non-u8 element: {other:?}"
                    )),
                })
                .collect::<Result<Vec<u8>>>()?,
            other => anyhow::bail!("seed describe ok payload was not a list: {other:?}"),
        },
        Val::Result(Ok(None)) => {
            anyhow::bail!("seed describe ok arm has no payload")
        }
        Val::Result(Err(Some(err))) => {
            let msg = match err.as_ref() {
                Val::String(s) => s.clone(),
                other => format!("{other:?}"),
            };
            anyhow::bail!("seed describe returned err: {msg}");
        }
        Val::Result(Err(None)) => {
            anyhow::bail!("seed describe err arm has no payload")
        }
        other => anyhow::bail!("seed describe returned non-result: {other:?}"),
    };

    // Deserialize.
    let mut manifest: DeploymentManifest = serde_json::from_slice(&json_bytes)
        .map_err(|e| anyhow::anyhow!("parsing seed's JSON output: {e}"))?;

    // Resolve relative paths in the returned manifest against the
    // seed file's directory. Same convention as `from_json_file` —
    // the seed's location on disk is the anchor.
    if let Some(base) = seed_path.parent() {
        resolve_paths(&mut manifest, base);
    }

    Ok(manifest)
}

/// Same path-resolution logic as `manifest::from_json_file`, applied
/// to a seed's returned record. Kept in step with the JSON path
/// resolver in `manifest.rs`.
fn resolve_paths(manifest: &mut DeploymentManifest, base: &Path) {
    let resolve = |c: &mut crate::manifest::ComponentRef| {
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
