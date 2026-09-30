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
use wit_parser::{Resolve, Type, TypeDefKind, TypeId, TypeOwner, WorldItem};

/// Follow a `TypeDefKind::Type(Type::Id(_))` alias chain to the root
/// type and return the interface that owns THAT root. WIT's `use`
/// statement compiles into a type alias inside the using interface,
/// with `owner = using_iface`; unwrapping the alias gives the real
/// foreign-owner interface. Used by cross-consumer detection since
/// the F1 shape reaches the used-from interface through this chain.
///
/// Returns `None` if the chain terminates in a non-alias with no
/// interface owner (world-scoped, or root None).
fn effective_owner(resolve: &Resolve, type_id: TypeId) -> Option<wit_parser::InterfaceId> {
    let mut current = type_id;
    // Bounded loop — types can't self-refer in valid WIT, but hard
    // stop after a generous depth just in case.
    for _ in 0..64 {
        let ty = &resolve.types[current];
        if let TypeDefKind::Type(Type::Id(next)) = ty.kind {
            current = next;
            continue;
        }
        return match ty.owner {
            TypeOwner::Interface(id) => Some(id),
            _ => None,
        };
    }
    None
}

/// F2 workaround (2026-09-29) — strip a WIT interface name's version
/// suffix so cross-consumer detection can spot version-skewed shapes.
///
/// `wasi:io/streams@0.2.6` → `wasi:io/streams`
/// `test:cli/stdin`        → `test:cli/stdin` (unchanged)
///
/// Enables version-family-aware detection: two consumers importing
/// the SAME package + interface at DIFFERENT versions (e.g.
/// `wasi:io/streams@0.2.6` vs `@0.2.8`) will now surface as a
/// cross-consumer conflict tuple, tagged as `version_skew: true` on
/// the returned `CrossImportConflict`.
///
/// Currently a detection-only signal — Slice 4's wire-in still routes
/// only pairs whose owner names match at the FULL string level, so
/// version-skew tuples end up on `AdapterSynthPlan::unserved` with a
/// clear diagnostic pointing at the F2 friction ledger entry (a
/// workload-side fix is often the shortest path).
fn strip_version_suffix(name: &str) -> &str {
    match name.rfind('@') {
        Some(pos) => &name[..pos],
        None => name,
    }
}

/// F2 follow-on (2026-09-29) — compare two consumers' declarations
/// of the same base-named interface to determine whether they're
/// STRUCTURALLY EQUIVALENT despite version-string mismatch.
///
/// Equivalence check compares interfaces' function names + resource
/// names + type names. If all three sets match, the two versions
/// differ only in version-string and workload-side alignment is
/// SAFE (rebuild against a coherent WASI version, expect no ABI
/// break). If they differ, alignment requires code review since
/// one version added/removed members.
///
/// Returns (functions_match, resources_match, types_match). All-true
/// means fully equivalent; any-false means real ABI difference.
fn interfaces_structurally_equivalent(
    resolve_a: &Resolve,
    iface_a: wit_parser::InterfaceId,
    resolve_b: &Resolve,
    iface_b: wit_parser::InterfaceId,
) -> (bool, bool, bool) {
    let a = &resolve_a.interfaces[iface_a];
    let b = &resolve_b.interfaces[iface_b];
    let fn_names_a: std::collections::BTreeSet<&str> =
        a.functions.keys().map(|s| s.as_str()).collect();
    let fn_names_b: std::collections::BTreeSet<&str> =
        b.functions.keys().map(|s| s.as_str()).collect();
    let ty_names_a: std::collections::BTreeSet<&str> =
        a.types.keys().map(|s| s.as_str()).collect();
    let ty_names_b: std::collections::BTreeSet<&str> =
        b.types.keys().map(|s| s.as_str()).collect();
    // Resources are types whose kind is Resource. Partition by kind.
    let resources_a: std::collections::BTreeSet<&str> = a
        .types
        .iter()
        .filter(|(_, id)| {
            matches!(resolve_a.types[**id].kind, TypeDefKind::Resource)
        })
        .map(|(name, _)| name.as_str())
        .collect();
    let resources_b: std::collections::BTreeSet<&str> = b
        .types
        .iter()
        .filter(|(_, id)| {
            matches!(resolve_b.types[**id].kind, TypeDefKind::Resource)
        })
        .map(|(name, _)| name.as_str())
        .collect();
    (fn_names_a == fn_names_b, resources_a == resources_b, ty_names_a == ty_names_b)
}

/// A single cross-import `use` conflict tuple. Names each participant
/// by the same identifier shape the plan and outer-import map use, so
/// downstream wiring can look up the tuple without re-parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrossImportConflict {
    /// The consumer component whose world carries both interfaces.
    pub consumer_id: ComponentId,
    /// **F2 tag (2026-09-29).** True when this tuple was detected via
    /// version-family unification — two consumers importing the same
    /// package + interface at DIFFERENT versions. Slice 4's wire-in
    /// currently doesn't act on these (needs cross-version adapter
    /// synthesis, not yet built); Slice 5's tracing surfaces them.
    /// Callers hitting a `version_skew: true` tuple usually fix the
    /// workload by aligning WASI version declarations. Absent on
    /// intra-consumer conflicts (default `false`).
    #[allow(dead_code)]
    pub version_skew: bool,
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
    ///
    /// **F1 fix arc Slice 4:** for cross-consumer insertions this is
    /// the sentinel `ComponentId::default()` (empty string). Use
    /// [`AdapterInsertion::wired_consumers`] rather than reading this
    /// field directly when a caller wants the effective list.
    pub consumer_id: ComponentId,
    /// **F1 fix arc Slice 4 (cross-consumer wire target).** When
    /// non-empty, the adapter's exports get wired into EACH consumer
    /// listed here — pass-4's arg-rewrite loop iterates this list
    /// instead of using `consumer_id`. Empty for single-consumer
    /// insertions (the pre-Slice-4 behaviour); pass-4 then routes
    /// through `consumer_id` only.
    pub consumers: Vec<ComponentId>,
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

impl AdapterInsertion {
    /// Effective list of consumers this insertion's exports get wired
    /// into. Cross-consumer insertions (Slice 4 of the F1 fix arc)
    /// populate `consumers`; single-consumer insertions leave it
    /// empty and pass-4 falls back to `consumer_id`.
    pub fn wired_consumers(&self) -> Vec<ComponentId> {
        if self.consumers.is_empty() {
            vec![self.consumer_id.clone()]
        } else {
            self.consumers.clone()
        }
    }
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
                consumers: Vec::new(),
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
                        consumers: Vec::new(),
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

    // F1 fix arc Slice 4 — cross-consumer detection + adapter wire-in.
    // Detection returns tuples with sentinel consumer_id; we look each
    // pair up in the bundled roster (path A only for now — path B for
    // cross-consumer would need to pick a source consumer for the
    // runtime synth's WIT decode, and that's a Slice 5-scope question).
    // For each covered pair, produce an AdapterInsertion whose
    // `consumers` list names every consumer that co-imports the pair.
    //
    // **F3 CLOSED 2026-09-29** — the wrapper-emission bug
    // (resource methods stripped from imported wasi:io interfaces) was
    // fixed by pre-emitting each cross-consumer adapter's outer-import
    // declarations onto the wrapper before consumer reencoding runs.
    // Adapters carry the canonical (full-method) shape from
    // wit-component's encoder; pre-emit + first-declared-wins means
    // consumers dedup against the fuller shape rather than the other
    // way around. See `emit_outer_import_wrapper_component` for the
    // pre-emit loop, gated on `!ins.consumers.is_empty()`.
    //
    // Cross-consumer wire-in now default-ON. Callers can still opt
    // OUT via `WASMOS_COMPOSE_DISABLE_CROSS_CONSUMER_SYNTH=1` as a
    // regression-safety valve — this both stops the detection walk
    // AND leaves the wire-in path completely empty.
    let disable_cross_consumer =
        std::env::var_os("WASMOS_COMPOSE_DISABLE_CROSS_CONSUMER_SYNTH").is_some();
    let enable_cross_consumer = !disable_cross_consumer;
    // F2 partial (2026-09-29): version-family unification in detection.
    // Skew tuples surface as `version_skew=true` on each conflict.
    // - When wire-in is on, they route straight to unserved (Path A
    //   bundled blobs cover fixed versions; cross-version adapter
    //   synthesis isn't built yet).
    // - Regardless of wire-in state, a version_skew finding is
    //   surfaced as an always-on `eprintln!` warning so operators see
    //   the misalignment before it turns into a pass-4 wasmparser
    //   rejection.
    // - `WASMOS_COMPOSE_STRICT_VERSION=1` upgrades the warning to a
    //   hard error at synthesis time, letting CI catch version-skew
    //   drift proactively.
    let strict_version = std::env::var_os("WASMOS_COMPOSE_STRICT_VERSION").is_some();
    let cross: Vec<CrossImportConflict> = if enable_cross_consumer || trace {
        let all = detect_cross_consumer_conflicts(plan, blob_bytes)?;
        // Always-on: surface version-skew findings as warnings
        // regardless of the trace flag. Dedup by pair-shape so we
        // don't spam the same interface twice.
        //
        // F2 follow-on (2026-09-29): for each skew tuple, also try
        // to decode both consumers' declarations of the shared base
        // interface and report whether they're STRUCTURALLY
        // EQUIVALENT. Operators can then decide: safe to align
        // (interfaces identical, version-string only), or needs
        // code review (real ABI difference).
        let mut warned_pair_shapes: std::collections::HashSet<(String, String, String)> =
            std::collections::HashSet::new();
        let mut skew_summaries: Vec<String> = Vec::new();
        for c in &all {
            if !c.version_skew {
                continue;
            }
            let key = (
                strip_version_suffix(&c.using_import).to_string(),
                strip_version_suffix(&c.used_import).to_string(),
                c.used_type_local_name.clone(),
            );
            if !warned_pair_shapes.insert(key) {
                continue;
            }
            // Try structural-equivalence check on the used-from
            // interface (the one with the resource that trips
            // wasmparser). Loop plan components looking for two
            // consumers whose imports_by_name carry the two
            // versioned owner names.
            let mut equivalence_hint: Option<String> = None;
            let used_base = strip_version_suffix(&c.used_import).to_string();
            let mut seen_versions: std::collections::HashMap<
                String,
                (wit_parser::Resolve, wit_parser::InterfaceId),
            > = std::collections::HashMap::new();
            for spec in &plan.components {
                let Some(bytes) = blob_bytes.get(spec.id.as_str()) else {
                    continue;
                };
                let decoded = match wit_parser::decoding::decode(bytes) {
                    Ok(wit_parser::decoding::DecodedWasm::Component(r, w)) => (r, w),
                    _ => continue,
                };
                let (resolve, world_id) = decoded;
                for (key, item) in resolve.worlds[world_id].imports.iter() {
                    if let WorldItem::Interface { id, .. } = item {
                        let name = resolve.name_world_key(key);
                        if strip_version_suffix(&name) == used_base
                            && !seen_versions.contains_key(&name)
                        {
                            seen_versions.insert(name, (resolve.clone(), *id));
                        }
                    }
                }
                if seen_versions.len() >= 2 {
                    break;
                }
            }
            if seen_versions.len() >= 2 {
                let mut pairs = seen_versions.iter().collect::<Vec<_>>();
                pairs.sort_by(|a, b| a.0.cmp(b.0));
                let (fns_ok, res_ok, tys_ok) = interfaces_structurally_equivalent(
                    &pairs[0].1.0,
                    pairs[0].1.1,
                    &pairs[1].1.0,
                    pairs[1].1.1,
                );
                equivalence_hint = Some(if fns_ok && res_ok && tys_ok {
                    format!(
                        " STRUCTURALLY EQUIVALENT (funcs/resources/types match \
                         across `{}` and `{}`) — safe to align workload WASI \
                         declarations; no ABI break expected.",
                        pairs[0].0, pairs[1].0,
                    )
                } else {
                    format!(
                        " STRUCTURALLY DIVERGENT across `{}` and `{}` \
                         (funcs_match={fns_ok}, resources_match={res_ok}, \
                         types_match={tys_ok}) — alignment requires code review, \
                         one version has added/removed members.",
                        pairs[0].0, pairs[1].0,
                    )
                });
            }
            let msg = format!(
                "wasmos-compose F2: version-skew cross-consumer conflict — \
                 consumers import `{}` × `{}` (resource `{}`) at DIFFERENT versions.{}",
                c.using_import,
                c.used_import,
                c.used_type_local_name,
                equivalence_hint
                    .as_deref()
                    .unwrap_or(" Align workload WASI declarations or wait for cross-version \
                                synthesis; see docs/design/wasmos-compose-friction-ledger.md §F2."),
            );
            eprintln!("{msg}");
            skew_summaries.push(msg);
        }
        if strict_version && !skew_summaries.is_empty() {
            return Err(Error::new(
                ErrorCode::EmitCompositionFailed,
                format!(
                    "wasmos-compose F2 strict-version mode: {} version-skew conflict(s) detected \
                     (`WASMOS_COMPOSE_STRICT_VERSION=1`).\n  * {}",
                    skew_summaries.len(),
                    skew_summaries.join("\n  * "),
                ),
            ));
        }
        if enable_cross_consumer {
            // Version-skew tuples go straight to unserved.
            let (skew, matched): (Vec<_>, Vec<_>) =
                all.into_iter().partition(|c| c.version_skew);
            plan_out.unserved.extend(skew);
            matched
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    if !cross.is_empty() {
        let bundled_by_name: HashMap<&'static str, &'static AdapterBlob> =
            bundled_blobs().iter().map(|b| (b.name, b)).collect();
        // Group cross-consumer conflicts by covering blob.
        let mut by_blob: BTreeMap<&'static str, Vec<CrossImportConflict>> = BTreeMap::new();
        for c in cross {
            match find_blob_for_pair(&c.using_import, &c.used_import) {
                Some(blob) => by_blob.entry(blob.name).or_default().push(c),
                None => {
                    if trace {
                        eprintln!(
                            "wasmos-compose adapter-synth: cross-consumer pair \
                             `{} × {}` unserved (no bundled blob covers it)",
                            c.using_import, c.used_import,
                        );
                    }
                    plan_out.unserved.push(c);
                }
            }
        }
        for (blob_name, pairs) in by_blob {
            let blob = bundled_by_name.get(blob_name).copied().ok_or_else(|| {
                Error::new(
                    ErrorCode::EmitCompositionFailed,
                    format!(
                        "adapter-synth: cross-consumer bundled blob `{blob_name}` \
                         missing from BUNDLED table"
                    ),
                )
            })?;
            // Which consumers co-import the covered pair? Walk each
            // plan component's decoded world.imports and pick the
            // ones that carry the using-import name (any of the
            // pair's using-import names is enough; blob-level
            // wire-in reaches every export the blob emits).
            let using_names: std::collections::HashSet<String> =
                pairs.iter().map(|p| p.using_import.clone()).collect();
            let mut consumers: Vec<ComponentId> = Vec::new();
            for spec in &plan.components {
                let Some(bytes) = blob_bytes.get(spec.id.as_str()) else {
                    continue;
                };
                let decoded = match wit_parser::decoding::decode(bytes) {
                    Ok(wit_parser::decoding::DecodedWasm::Component(r, w)) => (r, w),
                    _ => continue,
                };
                let (resolve, world_id) = decoded;
                let world = &resolve.worlds[world_id];
                let has_using = world.imports.iter().any(|(key, item)| {
                    matches!(item, WorldItem::Interface { .. })
                        && using_names.contains(&resolve.name_world_key(key))
                });
                if has_using {
                    consumers.push(spec.id.clone());
                }
            }
            if consumers.len() < 2 {
                // Detection said cross-consumer but only ≤1 consumer
                // matches the wired-in name-set — that's an
                // inconsistency; skip rather than emit a broken
                // insertion.
                if trace {
                    eprintln!(
                        "wasmos-compose adapter-synth: cross-consumer blob `{}` \
                         resolved fewer than 2 consumers ({}) — skipping insertion",
                        blob.name,
                        consumers.len(),
                    );
                }
                continue;
            }
            if trace {
                eprintln!(
                    "wasmos-compose adapter-synth: cross-consumer bundled `{}` \
                     covers {} consumer(s): {:?}",
                    blob.name,
                    consumers.len(),
                    consumers,
                );
            }
            plan_out.insertions.push(AdapterInsertion {
                consumer_id: ComponentId::default(),
                consumers,
                adapter_id: format!("adapter:cross:{}", blob.name),
                blob_bytes: blob.bytes.to_vec(),
                imports: blob.imports.iter().map(|s| s.to_string()).collect(),
                exports: blob.exports.iter().map(|s| s.to_string()).collect(),
                pairs_served: pairs,
            });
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
                version_skew: false,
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

/// F1 detection (Slice 2 of the F1 fix arc — see
/// `docs/design/wasmos-compose-f1-fix-plan.md`). Walks the plan
/// pairwise to spot **emergent** cross-consumer WASI resource-identity
/// conflicts: shapes where no single consumer's `detect_conflicts` fires
/// (each consumer's world is intrinsically fine) yet pass-4's outer-
/// wrapper reencoder fails to unify their contributions.
///
/// Detection shape mirrors intra-consumer `detect_conflicts`, escalated
/// to a plan-wide scope:
///
/// * For each pair of components `(A, B)` in the plan, walk `A`'s
///   world imports; for each interface `Y` also imported by `B` at
///   the same name, walk `Y`'s types.
/// * If any of `Y`'s types has an owner in a *different* interface `X`
///   that BOTH `A` and `B` also independently import, that tuple lifts
///   through pass-4 as an emergent conflict — the wrapper's aliased
///   `X.T` reference is one thing from `A`'s reencoded outer import
///   and a different thing from `B`'s.
///
/// Returns tuples deduplicated by `(using_import, used_import,
/// used_type_local_name)` — a single pair-shape is served by ONE
/// adapter blob regardless of how many consumer pairs share it. The
/// `consumer_id` field is intentionally left as the empty string on
/// the returned tuples so downstream wiring (Slice 4) can key on it
/// as "this insertion serves all consumers that import the pair".
///
/// This function does NOT currently participate in
/// [`synthesize_adapters`] — Slice 4 of the fix arc wires it in
/// alongside the bundled `cli-stdio@0.2.6` adapter from Slice 3.
pub(crate) fn detect_cross_consumer_conflicts(
    plan: &PlanV1,
    blob_bytes: &HashMap<String, Vec<u8>>,
) -> Result<Vec<CrossImportConflict>, Error> {
    // Per-component: decode once, capture the world's interface
    // imports by (name → InterfaceId). Skip anything we can't
    // decode as a component — WIT packages have no runtime bindings.
    struct Decoded {
        id: String,
        // Import-name → InterfaceId, plus a shared reference back to
        // the Resolve so type-walk can name owners.
        resolve: wit_parser::Resolve,
        imports_by_name: HashMap<String, wit_parser::InterfaceId>,
    }
    let mut decoded_all: Vec<Decoded> = Vec::new();
    for spec in &plan.components {
        let Some(bytes) = blob_bytes.get(spec.id.as_str()) else {
            continue;
        };
        let dec = match wit_parser::decoding::decode(bytes) {
            Ok(wit_parser::decoding::DecodedWasm::Component(r, w)) => (r, w),
            Ok(wit_parser::decoding::DecodedWasm::WitPackage(_, _)) => continue,
            Err(e) => {
                return Err(Error::new(
                    ErrorCode::EmitCompositionFailed,
                    format!(
                        "adapter-synth: decoding `{}` for cross-consumer conflict detection: {e}",
                        spec.id.as_str()
                    ),
                ));
            }
        };
        let (resolve, world_id) = dec;
        let mut imports_by_name: HashMap<String, wit_parser::InterfaceId> = HashMap::new();
        for (key, item) in resolve.worlds[world_id].imports.iter() {
            if let WorldItem::Interface { id, .. } = item {
                imports_by_name.insert(resolve.name_world_key(key), *id);
            }
        }
        decoded_all.push(Decoded {
            id: spec.id.clone(),
            resolve,
            imports_by_name,
        });
    }

    // Pairwise walk. For each shared import `Y` between two decoded
    // consumers, look for types in `Y` whose owner is a DIFFERENT
    // interface `X` that BOTH consumers also import.
    let mut out: Vec<CrossImportConflict> = Vec::new();
    for i in 0..decoded_all.len() {
        for j in (i + 1)..decoded_all.len() {
            let a = &decoded_all[i];
            let b = &decoded_all[j];
            for (using_name, a_iface_id) in a.imports_by_name.iter() {
                // F2 (2026-09-29): also match using-name via
                // version-family unification. Two consumers importing
                // the same package + interface at different versions
                // (e.g. wasi:cli/stdin@0.2.6 vs @0.2.8) should still
                // surface as a cross-consumer conflict, tagged
                // version_skew=true.
                let stripped_a = strip_version_suffix(using_name);
                let (b_iface_id, using_name_skew) = match b.imports_by_name.get(using_name) {
                    Some(&id) => (id, false),
                    None => {
                        // Search b's imports for one with the same
                        // stripped name but a different version.
                        let mut hit: Option<(wit_parser::InterfaceId, bool)> = None;
                        for (b_name, b_id) in b.imports_by_name.iter() {
                            if b_name != using_name
                                && strip_version_suffix(b_name) == stripped_a
                            {
                                hit = Some((*b_id, true));
                                break;
                            }
                        }
                        match hit {
                            Some(v) => v,
                            None => continue,
                        }
                    }
                };
                // Walk `a`'s copy of the using interface — the type
                // owner set is the same regardless of which side we
                // walk (same import at the same version).
                let a_iface = &a.resolve.interfaces[*a_iface_id];
                for (local_name, type_id) in a_iface.types.iter() {
                    // WIT `use` compiles into a type alias inside
                    // the using interface (owner = using_iface). We
                    // need the *effective* owner — follow the alias
                    // chain to the root and take THAT owner.
                    let Some(owner_iface_a) = effective_owner(&a.resolve, *type_id) else {
                        continue;
                    };
                    if owner_iface_a == *a_iface_id {
                        continue;
                    }
                    // Name-lookup the owner on both sides. Both must
                    // co-import the owner interface for pass-4 to
                    // lift a merged outer import.
                    let mut owner_name_a: Option<String> = None;
                    for (name, id) in a.imports_by_name.iter() {
                        if *id == owner_iface_a {
                            owner_name_a = Some(name.clone());
                            break;
                        }
                    }
                    let Some(owner_name) = owner_name_a else {
                        continue;
                    };
                    // b must also import that owner — either exactly
                    // (name-equal) or via F2 version-family unification.
                    let owner_name_skew;
                    if b.imports_by_name.contains_key(&owner_name) {
                        owner_name_skew = false;
                    } else {
                        let stripped_owner = strip_version_suffix(&owner_name);
                        if b.imports_by_name.keys().any(|n| {
                            n != &owner_name && strip_version_suffix(n) == stripped_owner
                        }) {
                            owner_name_skew = true;
                        } else {
                            continue;
                        }
                    }
                    // Also verify b's copy of the using interface
                    // agrees the type owner is the same-named
                    // interface — a sanity check that the WIT-level
                    // owner tracking hasn't diverged between the two
                    // consumers' decode contexts.
                    let b_iface = &b.resolve.interfaces[b_iface_id];
                    let Some(b_type_id) = b_iface.types.get(local_name) else {
                        continue;
                    };
                    let Some(b_owner_iface) = effective_owner(&b.resolve, *b_type_id) else {
                        continue;
                    };
                    if b_owner_iface == b_iface_id {
                        continue;
                    }
                    let mut b_owner_name: Option<String> = None;
                    for (name, id) in b.imports_by_name.iter() {
                        if *id == b_owner_iface {
                            b_owner_name = Some(name.clone());
                            break;
                        }
                    }
                    let Some(b_owner_name_v) = b_owner_name else {
                        continue;
                    };
                    // Base-name match (either exact or version-stripped).
                    if strip_version_suffix(&b_owner_name_v)
                        != strip_version_suffix(&owner_name)
                    {
                        continue;
                    }
                    let version_skew = using_name_skew || owner_name_skew
                        || b_owner_name_v != owner_name;
                    out.push(CrossImportConflict {
                        // Sentinel: cross-consumer scope, wiring is
                        // plan-wide not per-consumer. Slice 4 wiring
                        // checks for the empty-string sentinel.
                        consumer_id: ComponentId::default(),
                        version_skew,
                        using_import: using_name.clone(),
                        used_import: owner_name,
                        used_type_local_name: local_name.clone(),
                    });
                }
            }
        }
    }

    // Dedup by pair-shape only (consumer_id is the sentinel).
    out.sort_by(|a, b| {
        (&a.using_import, &a.used_import, &a.used_type_local_name).cmp(&(
            &b.using_import,
            &b.used_import,
            &b.used_type_local_name,
        ))
    });
    out.dedup_by(|a, b| {
        a.using_import == b.using_import
            && a.used_import == b.used_import
            && a.used_type_local_name == b.used_type_local_name
    });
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

    // -------------------------------------------------------------
    // Slice 2 (F1 fix arc) — cross-consumer detection unit tests.
    //
    // Detection walks WIT type-owner graphs; it doesn't go through
    // pass-4 emit, so the synthetic WIT approach that couldn't
    // reproduce F1 at the compose boundary works fine here.
    // -------------------------------------------------------------

    use crate::plan::{
        ComponentSpec, DeterminismMode, Digest, LinkageMode, Policy, ResourceLimits,
    };
    use wit_component::{ComponentEncoder, StringEncoding};
    use wit_parser::{LiftLowerAbi, ManglingAndAbi, Resolve};

    const WIT_TEST_STREAMS: &str = r#"
package test:io@0.2.6;
interface streams {
    resource input-stream {
        read: func(len: u64) -> list<u8>;
    }
}
world dummy { export streams; }
"#;

    const WIT_TEST_STDIN: &str = r#"
package test:cli@0.2.6;
interface stdin {
    use test:io/streams@0.2.6.{input-stream};
    get-stdin: func() -> input-stream;
}
world dummy { export stdin; }
"#;

    fn build_test_component(consumer_wit: &str) -> Vec<u8> {
        let mut resolve = Resolve::default();
        resolve
            .push_str("test-io.wit", WIT_TEST_STREAMS)
            .expect("push streams");
        resolve
            .push_str("test-cli.wit", WIT_TEST_STDIN)
            .expect("push stdin");
        let pkg = resolve
            .push_str("consumer.wit", consumer_wit)
            .expect("push consumer");
        let world_id = resolve.packages[pkg]
            .worlds
            .values()
            .copied()
            .next()
            .expect("consumer package has one world");
        let mut module = wit_component::dummy_module(
            &resolve,
            world_id,
            ManglingAndAbi::Legacy(LiftLowerAbi::Sync),
        );
        wit_component::embed_component_metadata(
            &mut module,
            &resolve,
            world_id,
            StringEncoding::UTF8,
        )
        .expect("embed metadata");
        ComponentEncoder::default()
            .validate(true)
            .module(&module)
            .expect("encoder.module")
            .encode()
            .expect("encoder.encode")
    }

    fn cross_consumer_plan(a_id: &str, b_id: &str) -> (PlanV1, HashMap<String, Vec<u8>>) {
        let a_wit = format!(
            r#"
package test:consumer-a@0.1.0;
world {a_id} {{
    import test:io/streams@0.2.6;
    import test:cli/stdin@0.2.6;
}}
"#
        );
        let b_wit = format!(
            r#"
package test:consumer-b@0.1.0;
world {b_id} {{
    import test:io/streams@0.2.6;
    import test:cli/stdin@0.2.6;
}}
"#
        );
        let a_bytes = build_test_component(&a_wit);
        let b_bytes = build_test_component(&b_wit);
        let plan = PlanV1 {
            version: "1".into(),
            root: ComponentId::from("a"),
            components: vec![
                ComponentSpec {
                    id: ComponentId::from("a"),
                    digest: Digest::default(),
                    source: None,
                },
                ComponentSpec {
                    id: ComponentId::from("b"),
                    digest: Digest::default(),
                    source: None,
                },
            ],
            bindings: vec![],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Strict,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        };
        let mut blobs: HashMap<String, Vec<u8>> = HashMap::new();
        blobs.insert("a".to_string(), a_bytes);
        blobs.insert("b".to_string(), b_bytes);
        (plan, blobs)
    }

    #[test]
    fn cross_consumer_fires_on_shared_shim_pair() {
        let (plan, blobs) = cross_consumer_plan("a", "b");

        // Slice 2 primary assertion: two consumers each importing
        // stdin + streams (with stdin using streams.input-stream)
        // produce exactly one emergent conflict tuple, pair-shape-
        // deduplicated with the sentinel consumer_id.
        let conflicts = detect_cross_consumer_conflicts(&plan, &blobs).unwrap();
        assert_eq!(
            conflicts.len(),
            1,
            "expected 1 cross-consumer conflict, got {}: {conflicts:?}",
            conflicts.len(),
        );
        let c = &conflicts[0];
        assert!(c.using_import.contains("test:cli/stdin@0.2.6"));
        assert!(c.used_import.contains("test:io/streams@0.2.6"));
        assert_eq!(c.used_type_local_name, "input-stream");
        assert_eq!(
            c.consumer_id.as_str(),
            "",
            "cross-consumer sentinel: empty consumer_id",
        );

        // And: single-consumer detection returns 0 for each — F1's
        // defining property, mirroring the s3-wasm real workload
        // shape.
        let a_bytes = blobs.get("a").unwrap();
        let b_bytes = blobs.get("b").unwrap();
        assert_eq!(detect_conflicts("a", a_bytes).unwrap().len(), 0);
        assert_eq!(detect_conflicts("b", b_bytes).unwrap().len(), 0);
    }

    #[test]
    fn cross_consumer_ignores_single_consumer_plans() {
        // Plan with only ONE consumer: nothing to cross-check.
        let (mut plan, mut blobs) = cross_consumer_plan("a", "b");
        plan.components.pop();
        blobs.remove("b");
        let conflicts = detect_cross_consumer_conflicts(&plan, &blobs).unwrap();
        assert!(
            conflicts.is_empty(),
            "single-consumer plan should never produce cross-consumer conflicts",
        );
    }

    /// Opt-in via `WASMOS_S3_WASM_F1=1` — verify that Slice 2's
    /// cross-consumer detection ALSO fires on the real s3-wasm +
    /// aws-sigv4-wasm workload that F1 was root-caused against.
    ///
    /// Same gate as `tests/s3_wasm_f1_repro.rs` — requires both
    /// `.wasm` blobs built at `wasm32-wasip2/release/`.
    #[test]
    fn cross_consumer_fires_on_real_s3_wasm() {
        if std::env::var("WASMOS_S3_WASM_F1").is_err() {
            return;
        }
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("workspace root")
            .to_path_buf();
        let s3 = root.join("s3-wasm/target/wasm32-wasip2/release/s3-wasm.wasm");
        let sig = root.join("aws-sigv4-wasm/target/wasm32-wasip2/release/aws_sigv4_wasm.wasm");
        let (Ok(s3_bytes), Ok(sig_bytes)) = (std::fs::read(&s3), std::fs::read(&sig)) else {
            eprintln!(
                "cross_consumer_fires_on_real_s3_wasm: skipped — build s3-wasm + \
                 aws-sigv4-wasm first (see docs/design/wasmos-compose-friction-ledger.md \
                 §F1 reproducer section)"
            );
            return;
        };
        let plan = PlanV1 {
            version: "1".into(),
            root: ComponentId::from("s3"),
            components: vec![
                ComponentSpec {
                    id: ComponentId::from("s3"),
                    digest: Digest::default(),
                    source: None,
                },
                ComponentSpec {
                    id: ComponentId::from("sigv4"),
                    digest: Digest::default(),
                    source: None,
                },
            ],
            bindings: vec![],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Strict,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        };
        let mut blobs: HashMap<String, Vec<u8>> = HashMap::new();
        blobs.insert("s3".to_string(), s3_bytes);
        blobs.insert("sigv4".to_string(), sig_bytes);
        let conflicts = detect_cross_consumer_conflicts(&plan, &blobs).unwrap();
        eprintln!(
            "detected {} cross-consumer conflict tuple(s) on real workload:\n{:#?}",
            conflicts.len(),
            conflicts,
        );
        // Slice 2 minimum: detection finds at least ONE emergent
        // cross-consumer conflict on the real workload — proving the
        // pass fires on real cargo-component output, not just the
        // synthetic wit-parser-built shape. Empirically as of
        // 2026-09-29 detection surfaces the wasi:cli/terminal-*
        // trio (terminal-stderr/stdin/stdout using terminal-input /
        // terminal-output). The specific F1 wasmparser error message
        // mentions `wasi:cli/stdin.input-stream` — that pair may or
        // may not appear here depending on whether both blobs
        // co-import wasi:cli/stdin AND wasi:io/streams at exactly the
        // same version string. Slice 4 wiring handles whatever
        // detection surfaces; unifying the terminal-* trio alone may
        // be enough to close F1 by removing the resource-identity
        // pressure on the shared reencoder scope.
        assert!(
            !conflicts.is_empty(),
            "expected cross-consumer detection to surface at least one conflict on the real \
             s3-wasm + aws-sigv4-wasm workload — got: {conflicts:?}",
        );
    }

    /// F1 fix plan §7.2 answer — does version-skew detection fire
    /// when BOTH consumers declare the SAME WASI version? This
    /// tests the ambiguity the plan flagged: F1's original workload
    /// had s3-wasm=0.2.3 (declared) and aws-sigv4-wasm=0.2.8
    /// (declared). What if both declared 0.2.6?
    ///
    /// Expected: no version_skew tuple, because both consumers
    /// share the same import name at the same version, matched via
    /// the direct (non-version-family) path.
    #[test]
    fn f2_no_skew_when_both_consumers_share_version() {
        // Both consumers declare @0.2.6 — same version.
        let a_wit = r#"
package test:consumer-a@0.1.0;
world a {
    import test:io/streams@0.2.6;
    import test:cli/stdin@0.2.6;
}
"#;
        let b_wit = r#"
package test:consumer-b@0.1.0;
world b {
    import test:io/streams@0.2.6;
    import test:cli/stdin@0.2.6;
}
"#;
        let a_bytes = build_test_component(a_wit);
        let b_bytes = build_test_component(b_wit);
        let plan = PlanV1 {
            version: "1".into(),
            root: ComponentId::from("a"),
            components: vec![
                ComponentSpec {
                    id: ComponentId::from("a"),
                    digest: Digest::default(),
                    source: None,
                },
                ComponentSpec {
                    id: ComponentId::from("b"),
                    digest: Digest::default(),
                    source: None,
                },
            ],
            bindings: vec![],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Strict,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        };
        let mut blobs: HashMap<String, Vec<u8>> = HashMap::new();
        blobs.insert("a".to_string(), a_bytes);
        blobs.insert("b".to_string(), b_bytes);
        let conflicts = detect_cross_consumer_conflicts(&plan, &blobs).unwrap();
        // Should find a conflict (both consumers import stdin+streams
        // with a `use` relationship) but WITHOUT the version_skew
        // flag — same version match via the direct path.
        assert_eq!(conflicts.len(), 1, "expected 1 conflict, got: {conflicts:?}");
        assert!(
            !conflicts[0].version_skew,
            "same-version conflict should NOT be flagged as version_skew; got: {:?}",
            conflicts[0],
        );
    }

    #[test]
    fn cross_consumer_ignores_disjoint_imports() {
        // Two consumers that share NO imports produce no cross-
        // conflicts even though each imports a resource-carrying
        // interface individually.
        let a_wit = r#"
package test:consumer-a@0.1.0;
world a {
    import test:io/streams@0.2.6;
}
"#;
        let b_wit = r#"
package test:consumer-b@0.1.0;
world b {
    import test:cli/stdin@0.2.6;
}
"#;
        let a_bytes = build_test_component(a_wit);
        let b_bytes = build_test_component(b_wit);
        let plan = PlanV1 {
            version: "1".into(),
            root: ComponentId::from("a"),
            components: vec![
                ComponentSpec {
                    id: ComponentId::from("a"),
                    digest: Digest::default(),
                    source: None,
                },
                ComponentSpec {
                    id: ComponentId::from("b"),
                    digest: Digest::default(),
                    source: None,
                },
            ],
            bindings: vec![],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Strict,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        };
        let mut blobs: HashMap<String, Vec<u8>> = HashMap::new();
        blobs.insert("a".to_string(), a_bytes);
        blobs.insert("b".to_string(), b_bytes);
        let conflicts = detect_cross_consumer_conflicts(&plan, &blobs).unwrap();
        assert!(
            conflicts.is_empty(),
            "disjoint imports should never produce cross-consumer conflicts: {conflicts:?}",
        );
    }

    /// F2 follow-on — structural equivalence check should return
    /// all-true for two identically-shaped versioned interfaces
    /// (as in the WASI 0.2.x patch series).
    #[test]
    fn interfaces_equivalent_across_matching_versions() {
        let mut resolve = Resolve::default();
        resolve
            .push_str("io.wit", WIT_TEST_STREAMS)
            .expect("push 0.2.6");
        resolve
            .push_str("io-028.wit", WIT_TEST_STREAMS_028)
            .expect("push 0.2.8");
        // Look up both interfaces.
        let iface_a = resolve
            .interfaces
            .iter()
            .find_map(|(id, i)| {
                let pkg = resolve.packages.get(i.package.expect("iface has pkg"))?;
                if pkg.name.namespace == "test"
                    && pkg.name.name == "io"
                    && pkg.name.version.as_ref().map(|v| v.to_string()) == Some("0.2.6".into())
                    && i.name.as_deref() == Some("streams")
                {
                    Some(id)
                } else {
                    None
                }
            })
            .expect("find test:io@0.2.6/streams");
        let iface_b = resolve
            .interfaces
            .iter()
            .find_map(|(id, i)| {
                let pkg = resolve.packages.get(i.package.expect("iface has pkg"))?;
                if pkg.name.namespace == "test"
                    && pkg.name.name == "io"
                    && pkg.name.version.as_ref().map(|v| v.to_string()) == Some("0.2.8".into())
                    && i.name.as_deref() == Some("streams")
                {
                    Some(id)
                } else {
                    None
                }
            })
            .expect("find test:io@0.2.8/streams");
        let (fns_ok, res_ok, tys_ok) = interfaces_structurally_equivalent(
            &resolve, iface_a, &resolve, iface_b,
        );
        assert!(fns_ok, "test:io streams @0.2.6 and @0.2.8 should share fn set");
        assert!(res_ok, "test:io streams @0.2.6 and @0.2.8 should share resource set");
        assert!(tys_ok, "test:io streams @0.2.6 and @0.2.8 should share type set");
    }

    /// F2 remaining — cross-version adapter synthesis end-to-end.
    /// Builds a bridge component that imports interface@v1 and
    /// exports interface@v2 with resource identity aliased from v1.
    /// Confirms wit_component::ComponentEncoder emits a valid
    /// component for this shape.
    #[test]
    fn cross_version_bridge_encodes_to_component() {
        let mut resolve = Resolve::default();
        let wit_v1 = r#"
package test:io-mv@0.2.6;
interface streams {
    resource input-stream {
        read: func(len: u64) -> list<u8>;
    }
}
"#;
        let wit_v2 = r#"
package test:io-mv@0.2.8;
interface streams {
    use test:io-mv/streams@0.2.6.{input-stream};
    read-all: func(s: borrow<input-stream>) -> list<u8>;
}
"#;
        let wit_adapter = r#"
package adapter:xversion-io@0.1.0;
world adapter {
    import test:io-mv/streams@0.2.6;
    export test:io-mv/streams@0.2.8;
}
"#;
        resolve.push_str("v1.wit", wit_v1).expect("push v1");
        resolve.push_str("v2.wit", wit_v2).expect("push v2");
        let adapter_pkg = resolve
            .push_str("adapter.wit", wit_adapter)
            .expect("push adapter");
        let world_id = resolve.packages[adapter_pkg]
            .worlds
            .values()
            .copied()
            .next()
            .expect("adapter package has one world");

        // Try the standard forwarding_module + ComponentEncoder path.
        // If wit_component rejects the export-at-different-version
        // shape, this test will fail and we know cross-version
        // synthesis needs a different WIT construction.
        let mut module = crate::forwarding::forwarding_module(
            &resolve,
            world_id,
            ManglingAndAbi::Legacy(LiftLowerAbi::Sync),
        );
        wit_component::embed_component_metadata(
            &mut module,
            &resolve,
            world_id,
            wit_component::StringEncoding::UTF8,
        )
        .expect("embed metadata");
        let mut encoded = wit_component::ComponentEncoder::default()
            .validate(true)
            .module(&module)
            .expect("encoder.module accepts bridge core module");
        let bytes = match encoded.encode() {
            Ok(b) => b,
            Err(e) => panic!("cross-version bridge encode failed: {e:?}"),
        };
        assert!(!bytes.is_empty(), "bridge component should not be empty");
        // Validate the emitted bytes.
        wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all())
            .validate_all(&bytes)
            .expect("bridge component should wasmparser-validate");
        eprintln!("cross-version bridge component OK ({} bytes)", bytes.len());
    }

    #[test]
    fn strip_version_suffix_basics() {
        assert_eq!(strip_version_suffix("wasi:io/streams@0.2.6"), "wasi:io/streams");
        assert_eq!(strip_version_suffix("wasi:io/streams"), "wasi:io/streams");
        assert_eq!(strip_version_suffix("pkg:iface@1.2.3-beta"), "pkg:iface");
    }

    // F2 (2026-09-29) — version-skew detection.
    //
    // Builds consumers at different WASI patch versions (@0.2.6 vs
    // @0.2.8) and asserts the cross-consumer detector flags the pair
    // with `version_skew: true` — the workload-side signal an operator
    // needs to know "align your declarations OR wait for cross-version
    // adapter synthesis to land".
    const WIT_TEST_STREAMS_028: &str = r#"
package test:io@0.2.8;
interface streams {
    resource input-stream {
        read: func(len: u64) -> list<u8>;
    }
}
world dummy { export streams; }
"#;

    const WIT_TEST_STDIN_028: &str = r#"
package test:cli@0.2.8;
interface stdin {
    use test:io/streams@0.2.8.{input-stream};
    get-stdin: func() -> input-stream;
}
world dummy { export stdin; }
"#;

    fn build_test_component_028(consumer_wit: &str) -> Vec<u8> {
        let mut resolve = Resolve::default();
        resolve
            .push_str("test-io-028.wit", WIT_TEST_STREAMS_028)
            .expect("push streams 028");
        resolve
            .push_str("test-cli-028.wit", WIT_TEST_STDIN_028)
            .expect("push stdin 028");
        let pkg = resolve
            .push_str("consumer.wit", consumer_wit)
            .expect("push consumer");
        let world_id = resolve.packages[pkg]
            .worlds
            .values()
            .copied()
            .next()
            .expect("consumer package has one world");
        let mut module = wit_component::dummy_module(
            &resolve,
            world_id,
            ManglingAndAbi::Legacy(LiftLowerAbi::Sync),
        );
        wit_component::embed_component_metadata(
            &mut module,
            &resolve,
            world_id,
            StringEncoding::UTF8,
        )
        .expect("embed metadata");
        ComponentEncoder::default()
            .validate(true)
            .module(&module)
            .expect("encoder.module")
            .encode()
            .expect("encoder.encode")
    }

    /// F2 partial (2026-09-29) — WASMOS_COMPOSE_STRICT_VERSION=1
    /// upgrades version-skew findings into a hard error at
    /// `synthesize_adapters` time. Useful for CI to catch version
    /// drift proactively before pass-4 rejection.
    #[allow(unsafe_code)]
    #[test]
    fn f2_strict_version_mode_hard_errors() {
        // Build a two-consumer plan with mismatched versions.
        let a_wit = r#"
package test:consumer-a@0.1.0;
world a {
    import test:io/streams@0.2.6;
    import test:cli/stdin@0.2.6;
}
"#;
        let b_wit = r#"
package test:consumer-b@0.1.0;
world b {
    import test:io/streams@0.2.8;
    import test:cli/stdin@0.2.8;
}
"#;
        let a_bytes = build_test_component(a_wit);
        let b_bytes = build_test_component_028(b_wit);
        let plan = PlanV1 {
            version: "1".into(),
            root: ComponentId::from("a"),
            components: vec![
                ComponentSpec {
                    id: ComponentId::from("a"),
                    digest: Digest::default(),
                    source: None,
                },
                ComponentSpec {
                    id: ComponentId::from("b"),
                    digest: Digest::default(),
                    source: None,
                },
            ],
            bindings: vec![],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Strict,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        };
        let mut blobs: HashMap<String, Vec<u8>> = HashMap::new();
        blobs.insert("a".to_string(), a_bytes);
        blobs.insert("b".to_string(), b_bytes);

        // Save + restore strict-version env var around the call.
        let prior_strict = std::env::var_os("WASMOS_COMPOSE_STRICT_VERSION");
        let prior_disable =
            std::env::var_os("WASMOS_COMPOSE_DISABLE_CROSS_CONSUMER_SYNTH");
        // SAFETY: single-threaded test.
        unsafe {
            std::env::set_var("WASMOS_COMPOSE_STRICT_VERSION", "1");
            // Ensure cross-consumer is enabled to run detection.
            std::env::remove_var("WASMOS_COMPOSE_DISABLE_CROSS_CONSUMER_SYNTH");
        }
        let result = synthesize_adapters(&plan, &blobs);
        // SAFETY: restoration.
        unsafe {
            match prior_strict {
                Some(v) => std::env::set_var("WASMOS_COMPOSE_STRICT_VERSION", v),
                None => std::env::remove_var("WASMOS_COMPOSE_STRICT_VERSION"),
            }
            match prior_disable {
                Some(v) => {
                    std::env::set_var("WASMOS_COMPOSE_DISABLE_CROSS_CONSUMER_SYNTH", v)
                }
                None => {}
            }
        }
        let err = result.err().expect("strict-version should hard-error on skew");
        let msg = format!("{err:?}");
        assert!(
            msg.contains("F2 strict-version"),
            "expected F2 strict-version marker, got: {msg}",
        );
        assert!(
            msg.contains("version-skew"),
            "expected `version-skew` in error, got: {msg}",
        );
    }

    #[test]
    fn f2_version_skew_flagged_across_consumers() {
        // Consumer a at 0.2.6, consumer b at 0.2.8 — same shape,
        // different WASI patch version. F2 detection should surface
        // a version_skew=true tuple.
        let a_wit = r#"
package test:consumer-a@0.1.0;
world a {
    import test:io/streams@0.2.6;
    import test:cli/stdin@0.2.6;
}
"#;
        let b_wit = r#"
package test:consumer-b@0.1.0;
world b {
    import test:io/streams@0.2.8;
    import test:cli/stdin@0.2.8;
}
"#;
        let a_bytes = build_test_component(a_wit);
        let b_bytes = build_test_component_028(b_wit);
        let plan = PlanV1 {
            version: "1".into(),
            root: ComponentId::from("a"),
            components: vec![
                ComponentSpec {
                    id: ComponentId::from("a"),
                    digest: Digest::default(),
                    source: None,
                },
                ComponentSpec {
                    id: ComponentId::from("b"),
                    digest: Digest::default(),
                    source: None,
                },
            ],
            bindings: vec![],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Strict,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        };
        let mut blobs: HashMap<String, Vec<u8>> = HashMap::new();
        blobs.insert("a".to_string(), a_bytes);
        blobs.insert("b".to_string(), b_bytes);
        let conflicts = detect_cross_consumer_conflicts(&plan, &blobs).unwrap();
        assert_eq!(
            conflicts.len(),
            1,
            "expected exactly 1 version-skewed cross-consumer tuple, got {}: {conflicts:?}",
            conflicts.len(),
        );
        let c = &conflicts[0];
        assert!(
            c.version_skew,
            "expected version_skew=true on version-mismatched pair; got: {c:?}",
        );
        // The tuple's using/used imports name one specific consumer's
        // version (whichever a's imports_by_name enumerates first);
        // either concrete version is valid.
        assert!(c.using_import.contains("test:cli/stdin@"));
        assert!(c.used_import.contains("test:io/streams@"));
        assert_eq!(c.used_type_local_name, "input-stream");
    }
}
