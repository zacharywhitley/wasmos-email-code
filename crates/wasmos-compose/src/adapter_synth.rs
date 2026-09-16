//! Slice-11: cross-import `use` resource-identity adapter synthesis.
//!
//! # Purpose
//!
//! When a plan composes a consumer whose WIT declares
//! `use X.T` for a resource T pulled from another interface X,
//! AND both X and the using-interface Y are imported by the same
//! consumer, `wasmparser::Validator::validate_all` rejects the
//! outer-wrapper's instantiation with:
//!
//! ```text
//! type mismatch for import `Y`
//!   type mismatch in instance export `T`
//!   resource types are not the same
//! ```
//!
//! Both sides of the mismatch trace to the same source resource, but
//! wasmparser's context-tracking during subtype-check assigns each
//! import a different `contextually_unique_id` and rejects the
//! substitution. The general fix is to insert a small adapter
//! subcomponent between the provider and consumer whose outer world
//! imports both X and Y at the same scope, so ComponentEncoder emits
//! an `alias outer 1 …` chain wasmparser accepts.
//!
//! This module is the pre-emit pass that detects the shape and
//! produces an [`AdapterSynthPlan`]: one entry per adapter blob to
//! embed, along with the consumer whose args will be rewired through
//! the blob's aliased exports. `emit_outer_import_wrapper_component`
//! consumes the plan and performs the actual embed + rewire.
//!
//! Detection uses `wit_parser::decoding::decode` to turn each
//! consumer's component bytes into a `(Resolve, WorldId)` pair, then
//! walks the world's imports for types whose owner is a *different*
//! interface also imported by the same world. Ported from the
//! (now-retired) wac-graph adapter_synth pass, replacing its
//! wac_types dependency with wit-parser's owner tracking.
//!
//! # Env-var knobs
//!
//! * `WASMOS_COMPOSE_ADAPTER_SYNTH_DISABLE=1` — short-circuit to an
//!   empty plan, matching the pre-slice-11 behaviour. Kept for A/B
//!   testing and as an emergency escape hatch.
//! * `WASMOS_COMPOSE_TRACE_ADAPTER_SYNTH=1` — eprintln every conflict
//!   detected, whether path A or path B served it, and any pair that
//!   ended up unserved (both paths failed). Same shape as
//!   `WASMOS_COMPOSE_TRACE` in `compose.rs`.

use std::collections::{BTreeMap, HashMap};

use crate::adapter_blobs::{bundled_blobs, find_blob_for_pair, AdapterBlob};
use crate::adapter_synth_runtime::synthesize_adapter_blob_for_pair;
use crate::error::{Error, ErrorCode};
use crate::plan::{ComponentId, PlanV1};
use wit_parser::{TypeOwner, WorldItem};

/// A single cross-import `use` conflict tuple. Names each participant
/// by the same identifier shape the plan and outer-import map use, so
/// downstream wiring can look up the tuple without re-parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrossImportConflict {
    /// The consumer component whose world carries both interfaces.
    pub consumer_id: ComponentId,
    /// The world-import name of the interface that `use`s a type from
    /// the other — e.g. `wasi:http/types@0.2.3`.
    pub using_import: String,
    /// The world-import name of the used-from interface — e.g.
    /// `wasi:io/streams@0.2.3`.
    pub used_import: String,
    /// The local name the used type has inside the using-interface
    /// (e.g. `input-stream`).
    pub used_type_local_name: String,
}

/// One adapter blob to embed + wire.
#[derive(Debug, Clone)]
pub struct AdapterInsertion {
    /// The consumer whose instantiation args get rerouted through
    /// this adapter's exports. Non-root consumers are supported for
    /// pass-4 but treated as follow-up.
    pub consumer_id: ComponentId,
    /// A synthetic component name used to key the adapter's index
    /// during pass-4 embed + instantiate steps.
    pub adapter_id: String,
    /// Bundled or synthesized component bytes to embed as an extra
    /// subcomponent in the outer wrapper.
    pub blob_bytes: Vec<u8>,
    /// The blob's outer-world imports — for each, the wrapper wires
    /// the adapter's own import from the source that currently
    /// satisfies the same name (a provider export or an outer-world
    /// import lift).
    pub imports: Vec<String>,
    /// The blob's outer-world exports — for each name the consumer
    /// also imports, the wrapper aliases the export and rewrites the
    /// consumer's arg to point at that alias.
    pub exports: Vec<String>,
    /// Which conflict tuples this insertion served — captured for
    /// tracing / assertions in tests.  No live consumer today;
    /// preserved for the pass-5 conflict-tracing pass.
    #[allow(dead_code)]
    pub pairs_served: Vec<CrossImportConflict>,
}

/// Output of the pre-pass. Empty when detection finds no conflicts —
/// the common case, and the emit path stays byte-for-byte identical
/// to the pre-slice-11 behaviour.
#[derive(Debug, Clone, Default)]
pub struct AdapterSynthPlan {
    /// One entry per adapter to embed in the outer wrapper.
    pub insertions: Vec<AdapterInsertion>,
    /// Conflicts detection surfaced but neither path A nor path B
    /// could serve. Logged when tracing is on; the emit path
    /// continues and lets wasmparser reject the composition with its
    /// natural error.
    pub unserved: Vec<CrossImportConflict>,
}

/// Top-level entry: detect + select/synthesize for every consumer in
/// the plan. Zero-cost on clean plans (`insertions.is_empty()`).
pub fn synthesize_adapters(
    plan: &PlanV1,
    blob_bytes: &HashMap<String, Vec<u8>>,
) -> Result<AdapterSynthPlan, Error> {
    if std::env::var_os("WASMOS_COMPOSE_ADAPTER_SYNTH_DISABLE").is_some() {
        return Ok(AdapterSynthPlan::default());
    }
    let trace = std::env::var_os("WASMOS_COMPOSE_TRACE_ADAPTER_SYNTH").is_some();

    // Per-component: detect conflicts, group by (path-A blob-name OR
    // path-B pair-key), synthesize once per group. Insertion order
    // follows plan.components so the emitted wrapper stays
    // deterministic across runs.
    let mut plan_out = AdapterSynthPlan::default();

    for spec in &plan.components {
        let Some(bytes) = blob_bytes.get(spec.id.as_str()) else {
            continue;
        };
        let conflicts = detect_conflicts(spec.id.as_str(), bytes)?;
        if conflicts.is_empty() {
            continue;
        }
        if trace {
            eprintln!(
                "wasmos-compose adapter-synth: consumer `{}` — {} conflict(s)",
                spec.id.as_str(),
                conflicts.len(),
            );
            for c in &conflicts {
                eprintln!("  {} uses `{}` from {}", c.using_import, c.used_type_local_name, c.used_import);
            }
        }

        // Path A grouping: bundled-blob name → conflicts served by
        // that blob. A single consumer may need multiple blobs when
        // it hits multiple pair classes (e.g. both
        // http/types × io/streams AND cli/stdout × io/streams).
        let mut by_bundled: BTreeMap<&'static str, Vec<CrossImportConflict>> = BTreeMap::new();
        // Path B grouping: (using, used) pair → conflicts.
        let mut by_runtime: BTreeMap<(String, String), Vec<CrossImportConflict>> = BTreeMap::new();

        for c in conflicts {
            match find_blob_for_pair(&c.using_import, &c.used_import) {
                Some(blob) => by_bundled.entry(blob.name).or_default().push(c),
                None => by_runtime
                    .entry((c.using_import.clone(), c.used_import.clone()))
                    .or_default()
                    .push(c),
            }
        }

        // Snapshot bundled blobs once — insertion loop below reads
        // both imports and exports off the descriptor.
        let bundled_by_name: HashMap<&'static str, &'static AdapterBlob> =
            bundled_blobs().iter().map(|b| (b.name, b)).collect();

        // Path A insertions.
        for (blob_name, pairs) in by_bundled {
            let blob = bundled_by_name
                .get(blob_name)
                .copied()
                .ok_or_else(|| {
                    Error::new(
                        ErrorCode::EmitCompositionFailed,
                        format!(
                            "adapter-synth: bundled blob `{blob_name}` missing from BUNDLED table"
                        ),
                    )
                })?;
            plan_out.insertions.push(AdapterInsertion {
                consumer_id: spec.id.clone(),
                adapter_id: format!("adapter:{}:{}", spec.id.as_str(), blob.name),
                blob_bytes: blob.bytes.to_vec(),
                imports: blob.imports.iter().map(|s| s.to_string()).collect(),
                exports: blob.exports.iter().map(|s| s.to_string()).collect(),
                pairs_served: pairs,
            });
            if trace {
                eprintln!(
                    "  → served by bundled `{}` (path A)",
                    blob_name,
                );
            }
        }

        // Path B insertions.
        for ((using, used), pairs) in by_runtime {
            match synthesize_adapter_blob_for_pair(bytes, &using, &used) {
                Ok(blob_bytes_out) => {
                    let key = format!("{}::{}", using, used);
                    if trace {
                        eprintln!(
                            "  → served by runtime synth `{}` (path B)",
                            key,
                        );
                    }
                    plan_out.insertions.push(AdapterInsertion {
                        consumer_id: spec.id.clone(),
                        adapter_id: format!("adapter:{}:runtime:{}", spec.id.as_str(), key),
                        blob_bytes: blob_bytes_out,
                        imports: vec![using.clone(), used.clone()],
                        exports: vec![using.clone(), used.clone()],
                        pairs_served: pairs,
                    });
                }
                Err(e) => {
                    if trace {
                        eprintln!(
                            "  → UNSERVED: path B synthesis for `{} × {}` failed: {}",
                            using, used, e,
                        );
                    }
                    // Move the pair's conflicts to `unserved` so
                    // callers can see they weren't resolved.
                    plan_out.unserved.extend(pairs);
                }
            }
        }
    }

    Ok(plan_out)
}

/// Detect cross-import `use` conflicts in one consumer's component
/// bytes. Public only within the crate — the plan-level
/// [`synthesize_adapters`] is the entry callers use.
///
/// Walks the world's imports for every `WorldItem::Interface` and
/// examines each type in that interface's `types` map. When a type's
/// `owner` names an interface *different* from the one it's currently
/// inside, AND that other interface is ALSO imported by this same
/// world, it's a `use` ref across imports — precisely the shape
/// wasmparser's subtype check rejects.
///
/// Returns tuples deduplicated by `(consumer, using, used, local
/// name)` and sorted so the output is stable across runs.
pub(crate) fn detect_conflicts(
    consumer_id: &str,
    source_bytes: &[u8],
) -> Result<Vec<CrossImportConflict>, Error> {
    let decoded = wit_parser::decoding::decode(source_bytes).map_err(|e| {
        Error::new(
            ErrorCode::EmitCompositionFailed,
            format!("adapter-synth: decoding `{consumer_id}` for conflict detection: {e}"),
        )
    })?;
    let (resolve, world_id) = match decoded {
        wit_parser::decoding::DecodedWasm::Component(r, w) => (r, w),
        // WIT packages don't have runtime bindings — skip them.
        wit_parser::decoding::DecodedWasm::WitPackage(_, _) => return Ok(Vec::new()),
    };

    let world = &resolve.worlds[world_id];

    // Build InterfaceId → import-name map for this world so we can
    // check whether a type's owner is co-imported. We only flag the
    // case where the used-from interface is ALSO imported — the
    // cross-package `use` chain that stays inside a single consumer
    // doesn't hit the trap.
    let mut import_iface_by_id: HashMap<wit_parser::InterfaceId, String> = HashMap::new();
    for (key, item) in world.imports.iter() {
        if let WorldItem::Interface { id, .. } = item {
            import_iface_by_id.insert(*id, resolve.name_world_key(key));
        }
    }

    let mut out: Vec<CrossImportConflict> = Vec::new();
    for (key, item) in world.imports.iter() {
        let iface_id = match item {
            WorldItem::Interface { id, .. } => *id,
            _ => continue,
        };
        let using_import = resolve.name_world_key(key);
        let iface = &resolve.interfaces[iface_id];

        for (local_name, type_id) in iface.types.iter() {
            let ty = &resolve.types[*type_id];
            let owner_id = match ty.owner {
                TypeOwner::Interface(id) if id != iface_id => id,
                _ => continue,
            };
            let Some(used_import) = import_iface_by_id.get(&owner_id) else {
                continue;
            };
            out.push(CrossImportConflict {
                consumer_id: ComponentId::from(consumer_id.to_string()),
                using_import: using_import.clone(),
                used_import: used_import.clone(),
                used_type_local_name: local_name.clone(),
            });
        }
    }

    // Deterministic order + de-dup.
    out.sort_by(|a, b| {
        (
            &a.consumer_id,
            &a.using_import,
            &a.used_import,
            &a.used_type_local_name,
        )
            .cmp(&(
                &b.consumer_id,
                &b.using_import,
                &b.used_import,
                &b.used_type_local_name,
            ))
    });
    out.dedup();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_plan_produces_empty_synth() {
        let plan = PlanV1::new_empty(ComponentId::from("root"));
        let blob_bytes: HashMap<String, Vec<u8>> = HashMap::new();
        let out = synthesize_adapters(&plan, &blob_bytes).unwrap();
        assert!(out.insertions.is_empty());
        assert!(out.unserved.is_empty());
    }

    // Workspace-wide `unsafe_code = "deny"` needs opting out for
    // Rust 2024's unsafe `env::set_var`. Scoped to this one test so
    // the rest of the crate keeps the deny posture. See workspace
    // `[workspace.lints.rust]` in the root Cargo.toml.
    #[allow(unsafe_code)]
    #[test]
    fn disable_env_var_short_circuits() {
        // SAFETY: single-threaded test; no other test toggles this
        // env var. `set_var` is unsafe as of Rust 2024 — we scope
        // it to a small block and restore afterwards to keep the
        // rest of the test binary in a clean state.
        // (We intentionally don't test the value — just that
        // presence alone bypasses.)
        let prior = std::env::var_os("WASMOS_COMPOSE_ADAPTER_SYNTH_DISABLE");
        // SAFETY: single-threaded test setup.
        unsafe {
            std::env::set_var("WASMOS_COMPOSE_ADAPTER_SYNTH_DISABLE", "1");
        }
        let plan = PlanV1::new_empty(ComponentId::from("root"));
        let out = synthesize_adapters(&plan, &HashMap::new()).unwrap();
        assert!(out.insertions.is_empty());
        // Restore.
        // SAFETY: single-threaded test teardown.
        unsafe {
            match prior {
                Some(v) => std::env::set_var("WASMOS_COMPOSE_ADAPTER_SYNTH_DISABLE", v),
                None => std::env::remove_var("WASMOS_COMPOSE_ADAPTER_SYNTH_DISABLE"),
            }
        }
    }
}
