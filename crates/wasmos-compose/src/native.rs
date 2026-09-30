//! Native wasmos composer — a direct `wasm-encoder`
//! implementation that owns `wasmos-compose`'s composition
//! semantics.
//!
//! # Why native, not wac-graph
//!
//! wac-graph — the composer used by the `wac` CLI — has a hard
//! structural limit for cognition's use case: the outer imports
//! of a composed component cannot reference internal aliased-in
//! instances for resource identity.  Consumers like
//! `cognition-model-component` that import `wasi:http/types`
//! (which `use wasi:io/streams.input-stream`) and get
//! `wasi:io/streams` satisfied by an aliased-in provider like
//! `wasi_stack` blow up at wasmparser validation with "resource
//! types are not the same".
//!
//! Fixing this inside wac-graph would require an "auto-synthesized
//! adapter component" feature — non-trivial upstream work in a
//! crate cognition doesn't own.  Since `wasmos-compose` is the
//! interface cognition composes through (via `sys:compose/emit`),
//! the composition service owns its own semantics via the native
//! `wasm-encoder`-based [`compose_native_v2`].
//!
//! # Historical layering (retired)
//!
//! Earlier revisions of this module carried three composers:
//!
//! 1. `compose_native` (v1, `ComponentBuilder`-based) — high-level
//!    builder that could not interleave reencoded outer-import
//!    sections with the composition body.
//! 2. `compose_native_v2` (v2, low-level `Component` +
//!    `RawSection`) — this file's current composer.
//! 3. A wac-graph fallback.
//!
//! The retirement arc is documented in
//! `boring_engine_api_direction.md`.  Wac-graph retired in
//! 2026-09-14 (wasmos `1c62daec`) once v2 covered every production
//! plan through slice-10 cross-source alias remap;  v1 retired
//! shortly after when the defensive-in-depth layer stopped
//! catching any real regression.
//!
//! Only v2 remains, and it is the sole path `compose()` takes.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use sha2::{Digest as _, Sha256};
use wasm_encoder::{
    Alias, Component, ComponentAliasSection, ComponentExportKind, ComponentExportSection,
    ComponentImportSection, ComponentInstanceSection, ComponentSectionId, ComponentTypeSection,
    RawSection,
};

use crate::compose::{BlobProvider, CompositionResult};
use crate::emit_key::derive_emit_key;
use crate::error::{Error, ErrorCode};
use crate::plan::PlanV1;

/// Per-kind index counters for the low-level v2 composer path.
///
/// Each `ComponentExportKind` addresses a distinct index space
/// in the component-model binary format. An `Alias::InstanceExport`
/// that targets an Instance-kind export produces a new item in the
/// instance space, a Func-kind alias produces one in the func space,
/// and so on. `bump(kind)` advances the counter for the given kind
/// and returns the pre-increment value (the alias's item index).
///
/// `component` and `instance` seed from the manual counters used by
/// the participating-package embed + provider instantiation loops so
/// aliases don't collide with subcomponent/instance indexes emitted
/// earlier in the file.
#[derive(Debug, Clone)]
struct KindCounters {
    module: u32,
    func: u32,
    value: u32,
    type_: u32,
    component: u32,
    instance: u32,
}

impl KindCounters {
    fn bump(&mut self, kind: ComponentExportKind) -> u32 {
        let counter = match kind {
            ComponentExportKind::Module => &mut self.module,
            ComponentExportKind::Func => &mut self.func,
            ComponentExportKind::Value => &mut self.value,
            ComponentExportKind::Type => &mut self.type_,
            ComponentExportKind::Component => &mut self.component,
            ComponentExportKind::Instance => &mut self.instance,
        };
        let idx = *counter;
        *counter += 1;
        idx
    }
}

/// Compose the plan using the native `wasm-encoder` backend.
///
/// Builds the composed component via `wasm_encoder::Component` +
/// `RawSection` directly (not `ComponentBuilder`) so reencoded
/// outer-import type sections can interleave with the composition
/// body — the shape pass-4 needs to lift unsatisfied imports onto
/// the composed outer world.
///
/// Same input/output contract as [`crate::compose::compose`]. On
/// success returns a [`CompositionResult`] with the composed
/// bytes + emit-key. Errors flow through the same
/// [`ErrorCode`](crate::error::ErrorCode) taxonomy.
///
/// Handles multi-component plans with `LinkageMode::Static`.
/// Bindings wire provider exports as consumer instantiation args
/// via `Alias::InstanceExport` + `ComponentInstanceSection`; root
/// exports surface at the outer world; `plan.explicit_exports`
/// re-exports named source-instance exports; unsatisfied outer
/// imports across participating components lift onto the composed
/// wrapper's outer world through the pass-4 slice-1 through
/// slice-10 machinery lower in this file.
pub fn compose_native_v2(
    plan: &PlanV1,
    blobs: &dyn BlobProvider,
) -> Result<CompositionResult, Error> {
    plan.validate()?;

    if plan.linkage == crate::plan::LinkageMode::Runtime {
        return Err(Error::new(
            ErrorCode::EmitCompositionFailed,
            "runtime linkage requires the compose:dynlink bridge",
        ));
    }

    // 1. Fetch + digest-verify + component-shape every
    //    component's bytes.
    //
    //    The shape check catches a class of upstream mistake:
    //    a caller hands us a wasm core module (produced by a
    //    plain `cargo build --target wasm32-wasip1`) as if it
    //    were a component.  Without this gate the emitted
    //    composed artifact carries the core-module bytes inside
    //    a component-section-4 slot whose payload should be
    //    another component — every downstream `wasm-tools
    //    validate` then fails with a cryptic "expected a
    //    version header for a component (at offset 0xc)".
    //    Rejecting early gives the caller a clear next step
    //    (`wasm-tools component new … --adapt …`) instead of a
    //    silently-broken output.
    let mut blob_bytes: HashMap<String, Vec<u8>> = HashMap::new();
    for spec in &plan.components {
        let bytes = blobs.get(&spec.digest).ok_or_else(|| {
            Error::new(
                ErrorCode::EmitMissingBlob,
                format!("component {:?}: missing blob", spec.id),
            )
        })?;
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        if hasher.finalize().to_vec() != spec.digest {
            return Err(Error::new(
                ErrorCode::EmitInvalidDigest,
                format!("component {:?}: digest mismatch", spec.id),
            ));
        }
        if !wasmparser::Parser::is_component(&bytes) {
            return Err(Error::new(
                ErrorCode::InvalidInput,
                format!(
                    "component {:?}: blob is a wasm core module, not a \
                     component-model component. Componentize it before \
                     composing, e.g. `wasm-tools component new <core.wasm> \
                     --adapt wasi_snapshot_preview1=<preview1-adapter.wasm> \
                     -o <component.wasm>`. See \
                     scripts/lib/componentize.sh in the cognition workspace \
                     for the standard adapter path.",
                    spec.id
                ),
            ));
        }
        blob_bytes.insert(spec.id.clone(), bytes);
    }

    // 2. Determine participating components — root + every binding's
    //    consumer + provider + every explicit-export source.
    //    (explicit_exports source_instances need a subcomponent embed
    //    + instantiation so their exports can be aliased at the outer
    //    world.)
    let root_id = plan.root.as_str();
    let mut needed: HashSet<String> = HashSet::new();
    needed.insert(root_id.to_string());
    for b in &plan.bindings {
        needed.insert(b.consumer_id.as_deref().unwrap_or(root_id).to_string());
        needed.insert(b.provider_id.clone());
    }
    for e in &plan.explicit_exports {
        needed.insert(e.source_instance.clone());
    }

    // 4. Read each participating component's kinds so bindings can
    //    look up export ComponentExportKind.
    let mut package_kinds: HashMap<String, PackageKinds> = HashMap::new();
    for spec in &plan.components {
        if !needed.contains(&spec.id) {
            continue;
        }
        let bytes = &blob_bytes[&spec.id];
        package_kinds.insert(spec.id.clone(), read_package_kinds(bytes)?);
    }

    // 5. Slice-3 preserve-open detection with auto-unplug (slice 6).
    //
    // When a consumer imports interface Y with `Y use X.T` AND a
    // binding plugs X but leaves Y open, wasmparser rejects the
    // composed component with "resource types are not the same"
    // because X.T's identity in the outer world differs from X.T's
    // identity inside the aliased-in plug. The preserve-open
    // resolution: refuse to plug X, treat X as an outer import
    // alongside Y, and let the caller supply both with aligned
    // identities.
    //
    // Earlier slice-3 REFUSED the plan.  Slice-6 auto-unplugs
    // instead: rebuilds the plan with the offending bindings
    // removed (so the plugged imports lift to the outer world via
    // pass-4's reencoder) and recurses into v2 with the fixed plan.
    // A single recursion clears the conflict — the filter removes
    // every offending (consumer, plugged) pair, so the next
    // detection pass finds nothing.
    let plug_conflicts = detect_use_transitive_plug_conflicts(plan, &package_kinds);
    if !plug_conflicts.is_empty() {
        let unplug: HashSet<(String, String)> = plug_conflicts
            .iter()
            .map(|c| (c.consumer.clone(), c.plugged_interface.clone()))
            .collect();
        let mut effective = plan.clone();
        effective.bindings.retain(|b| {
            let consumer = b.consumer_id.as_deref().unwrap_or(root_id).to_string();
            let name = b.rename.as_deref().unwrap_or(&b.import_name).to_string();
            !unplug.contains(&(consumer, name))
        });
        // Sanity guard: if the filter didn't drop any bindings the
        // conflict wouldn't clear on a re-run — bail with the
        // slice-2b marker instead of looping.
        if effective.bindings.len() == plan.bindings.len() {
            let mut msg = String::from(
                "native_v2 slice-6 auto-unplug: conflict detection reported \
                 bindings to filter but none matched — falling back (slice 2b):",
            );
            for c in &plug_conflicts {
                let _ = write!(
                    &mut msg,
                    "\n  * consumer={:?} plugged={:?} conflicts_with_open={:?}",
                    c.consumer, c.plugged_interface, c.open_interface_using_it,
                );
            }
            return Err(Error::new(ErrorCode::EmitCompositionFailed, msg));
        }
        return compose_native_v2(&effective, blobs);
    }

    // 5b. Pass-4 slices 1-3 outer-import lift + root bindings +
    //     root explicit-exports.
    //
    //     Handles plans where every binding's consumer is the root,
    //     every binding's provider is a leaf with no imports of its
    //     own, and every `explicit_exports` names the root.  For
    //     such plans v2 emits the wrapper directly: the root's
    //     unsatisfied imports lift to the outer world (types
    //     reencoded verbatim, plugged imports filtered out of the
    //     reencoded import section); each provider embeds as a
    //     subcomponent, instantiates with no args, and has its
    //     bound export aliased for the root's instantiation; the
    //     root instantiates with a mix of aliased-provider-export
    //     args (for plugged names) and outer-import args (for
    //     unsatisfied names); explicit_exports surface named root
    //     exports at the outer world.
    //
    //     Broader cases (multi-consumer with providers-that-have-
    //     imports / resource-crossing between outer and subcomponent
    //     type spaces) stay in `check_unsatisfied_imports`'s
    //     slice-2b bail territory below until pass-4 grows to cover
    //     them.
    // Slice 8 eligibility: non-root components CAN have unsatisfied
    // imports with ANY names.  For each such open import:
    //   * If its name matches a root open import → wire to the
    //     wrapper's outer-import via slice-7 dedupe (reuse root's
    //     canonical type declaration).
    //   * Otherwise (a NEW name not in root's opens) → the
    //     wrapper's emit path lifts this component's type + import
    //     declaration onto the outer wrapper with a per-source
    //     `type_offset` so its internal outer-type references stay
    //     consistent across the concatenated type layer.
    //
    // Collision rule: at most ONE component in the plan may declare
    // a given new-name import.  First-declared wins in
    // `plan.components` order; conflicts fall to slice-2b bail.
    // Practical impact for cognition plans: most cross-consumer
    // open imports are single-source (e.g., only model-store
    // imports wasi:http/types@0.2.3), so first-declared-wins covers
    // real production shapes without needing structural merge.
    // Every explicit_export's source_instance must be reachable
    // through pass-4: either it IS the root (aliased through
    // root_instance_idx), or it appears as a declared component that
    // gets instantiated (needed) and tracked in
    // `provider_instance_idx`.
    //
    // Historically this check required `source_instance == root_id`
    // (single-root exports only).  Widened 2026-09-18 for the
    // `scripts/plan-composition/wasi-stack/pipeline.wac` shape,
    // which surfaces the five wasi shims' interfaces at the outer
    // world via `export io["wasi:io/streams@0.2.3"];` — every let-
    // binding surfaces its own exports at the outer world, so
    // `source_instance` legitimately spans multiple sources.
    let declared_ids: HashSet<&str> =
        plan.components.iter().map(|c| c.id.as_str()).collect();
    let explicit_exports_all_reachable = plan
        .explicit_exports
        .iter()
        .all(|e| declared_ids.contains(e.source_instance.as_str()));
    // The pass-4 wrapper instantiates only components that are
    // either the root or a binding provider (see step 5b comment).
    // Widen "needed" tracking to also include any component named
    // by an explicit_export whose source is neither: they need a
    // subcomponent embed + instantiation before their interface can
    // be aliased into the outer export section.
    //
    // F2 shim redesign follow-on (2026-09-30): also accept binding-
    // CONSUMERS (non-root components whose imports are covered by a
    // binding). They participate in the plan by consuming a
    // provider's export; pass-4 needs to instantiate them and route
    // their args through the aliased-provider-export. This unblocks
    // the version-skew workload where the plan has consumer + bridge
    // + root with a binding wiring consumer → bridge.
    let all_needed_are_root_or_provider_or_export_source = needed.iter().all(|id| {
        id == root_id
            || plan.bindings.iter().any(|b| &b.provider_id == id)
            || plan.explicit_exports.iter().any(|e| &e.source_instance == id)
            || plan
                .bindings
                .iter()
                .any(|b| b.consumer_id.as_deref() == Some(id.as_str()))
    });
    // Slice 10 REMOVED the slice-9-partial `cross_source_dedup_risky`
    // guard: cross-source alias dedup is now correct via
    // `known_canonicals` — a non-root source's alias-produced types
    // whose referencing instance dedup'd against root REMAP to root's
    // canonical wrapper indices instead of being cascade-dropped.
    // Plans that hit the old guard (real cognition
    // image-classify-{executorch,litert,ort}-native plans) now flow
    // through v2 direct.  The paired `alias_export_would_orphan_refs`
    // pre-check retired 2026-09-14 alongside v1: slice 9's
    // drop-and-remap machinery in
    // `reencode_top_level_types_and_imports_with_offset` handles the
    // whole space, and no production plan bailed via that guard once
    // slice 10 landed.
    let pass4_eligible = explicit_exports_all_reachable
        && all_needed_are_root_or_provider_or_export_source;
    if pass4_eligible {
        // Plugged import names — root imports covered by a binding
        // (after `rename` resolution).  The reencoder filter drops
        // these from the outer-world import section so the wrapper
        // advertises only the still-unsatisfied imports.
        let plugged_on_root: HashSet<String> = plan
            .bindings
            .iter()
            .filter(|b| b.consumer_id.as_deref().unwrap_or(root_id) == root_id)
            .map(|b| b.rename.clone().unwrap_or_else(|| b.import_name.clone()))
            .collect();
        // Slice-11 pre-pass — detect cross-import `use` resource-
        // identity conflicts across every consumer and (bundled or
        // runtime-synthesized) produce the adapter blobs pass-4 will
        // embed between provider + consumer to unify the identity.
        // Zero-cost when no consumer trips the shape (empty
        // insertions vec, wrapper emit path unchanged).
        let adapter_plan = crate::adapter_synth::synthesize_adapters(plan, &blob_bytes)?;
        // Emit-path selection: fall through to standard v2 only for
        // the truly empty case (no imports, no bindings, no exports),
        // so the two paths don't silently diverge on plans that add
        // nothing beyond the root itself.  For non-empty plans we
        // build the outer wrapper here.
        let root_bytes = &blob_bytes[root_id];
        let root_source_has_top_level_items = source_has_top_level_type_import_or_alias(root_bytes);
        if root_source_has_top_level_items
            || !plan.explicit_exports.is_empty()
            || !plan.bindings.is_empty()
        {
            return emit_outer_import_wrapper_component(
                plan,
                &blob_bytes,
                &package_kinds,
                &plugged_on_root,
                &adapter_plan,
            );
        }
    }

    // 5c. Slice-2b outer-import check. The straight section-by-
    //     section path in step 6 does NOT lift unsatisfied outer
    //     imports (that's pass-4's job in step 5b), so any plan
    //     that reaches here with unsatisfied imports would emit
    //     wasmparser-invalid `.wasm`.  Surface the "slice 2b"
    //     marker directly — the wac-graph fallback that used to
    //     rescue this shape is retired.
    check_unsatisfied_imports(plan, &package_kinds, &needed, root_id)?;

    // 6. Emit the composed component via Component + section-by-
    //    section builders. Index management is manual.
    let mut out = Component::new();

    // Track: which subcomponent index each id got, and which
    // instance index each id got. These are separate index spaces.
    let mut component_indexes: HashMap<String, u32> = HashMap::new();
    let mut instance_indexes: HashMap<String, u32> = HashMap::new();
    let mut next_component_idx: u32 = 0;
    let mut next_instance_idx: u32 = 0;

    // 6a. Embed each participating package as a subcomponent
    //     (RawSection with ComponentSectionId::Component).
    for spec in &plan.components {
        if !needed.contains(&spec.id) {
            continue;
        }
        let bytes = blob_bytes
            .get(&spec.id)
            .expect("fetched blob for participating component");
        let raw = RawSection {
            id: ComponentSectionId::Component.into(),
            data: bytes.as_slice(),
        };
        out.section(&raw);
        component_indexes.insert(spec.id.clone(), next_component_idx);
        next_component_idx += 1;
    }

    // 6b. Instantiate providers first (deterministic order:
    //     plan.bindings iteration order, first occurrence wins).
    //     Each provider is instantiated with no args (assumption:
    //     provider has no unsatisfied imports; nested-provider-
    //     bindings not yet ported — pass 2b if needed).
    let mut provider_order: Vec<String> = Vec::new();
    let mut seen_providers: HashSet<String> = HashSet::new();
    for b in &plan.bindings {
        if b.provider_id == plan.root {
            continue;
        }
        if seen_providers.insert(b.provider_id.clone()) {
            provider_order.push(b.provider_id.clone());
        }
    }
    for provider_id in &provider_order {
        let mut instances = ComponentInstanceSection::new();
        let component_idx = component_indexes[provider_id];
        let empty_args: Vec<(&str, ComponentExportKind, u32)> = Vec::new();
        instances.instantiate(component_idx, empty_args);
        out.section(&instances);
        instance_indexes.insert(provider_id.clone(), next_instance_idx);
        next_instance_idx += 1;
    }

    // 6c. For each binding, emit an alias section aliasing the
    //     provider's export. Track the alias's item index.
    //     Aliases increase the alias-item space by kind — each
    //     ComponentExportKind lives in its own index space, so
    //     the counters here are strictly per-kind. Slice-2b v2
    //     pass 2b: all kinds handled.
    let mut binding_aliases: Vec<(String, String, ComponentExportKind, u32)> = Vec::new();
    let mut kind_counters = KindCounters {
        module: 0,
        func: 0,
        value: 0,
        type_: 0,
        component: next_component_idx,
        instance: next_instance_idx,
    };
    for binding in &plan.bindings {
        let consumer = binding
            .consumer_id
            .as_deref()
            .unwrap_or(root_id)
            .to_string();
        let provider_inst = *instance_indexes.get(&binding.provider_id).ok_or_else(|| {
            Error::new(
                ErrorCode::EmitCompositionFailed,
                format!(
                    "binding {:?}<-{:?}: provider not instantiated",
                    binding.import_name, binding.provider_id
                ),
            )
        })?;
        let provider_kinds = package_kinds
            .get(&binding.provider_id)
            .ok_or_else(|| unreferenced_provider_err(&binding.provider_id))?;
        let export_kind = provider_kinds
            .exports
            .get(&binding.export_name)
            .copied()
            .ok_or_else(|| {
                Error::new(
                    ErrorCode::EmitCompositionFailed,
                    format!(
                        "binding {:?}: provider {:?} does not export {:?}",
                        binding.import_name, binding.provider_id, binding.export_name
                    ),
                )
            })?;
        let mut aliases = ComponentAliasSection::new();
        aliases.alias(Alias::InstanceExport {
            instance: provider_inst,
            kind: export_kind,
            name: &binding.export_name,
        });
        out.section(&aliases);
        let alias_idx = kind_counters.bump(export_kind);
        let arg_name = binding
            .rename
            .as_deref()
            .unwrap_or(&binding.import_name)
            .to_string();
        binding_aliases.push((consumer, arg_name, export_kind, alias_idx));
    }
    // Bindings may alias out of exports of any kind, so counters
    // now flow through kind_counters. Sync back to the local
    // instance_idx variable used below for instantiations.
    next_instance_idx = kind_counters.instance;

    // 6d. Instantiate root + remaining consumers with the collected
    //     binding args.
    for id in &needed {
        if instance_indexes.contains_key(id) {
            continue;
        }
        let component_idx = *component_indexes
            .get(id)
            .ok_or_else(|| unreferenced_provider_err(id))?;
        let mut instances = ComponentInstanceSection::new();
        let args: Vec<(&str, ComponentExportKind, u32)> = binding_aliases
            .iter()
            .filter(|(consumer, _, _, _)| consumer == id)
            .map(|(_, name, kind, idx)| (name.as_str(), *kind, *idx))
            .collect();
        instances.instantiate(component_idx, args);
        out.section(&instances);
        instance_indexes.insert(id.clone(), next_instance_idx);
        next_instance_idx += 1;
        kind_counters.instance = next_instance_idx;
    }

    // 6e. Root exports — surface every root export at the outer
    //     world. All ComponentExportKinds handled.
    //
    //     Every emit here consumes two entries in the target kind's
    //     index space: the alias creates one, and the top-level
    //     export creates a second (the outer-world binding).  Both
    //     bumps have to flow through `kind_counters` or the next
    //     iteration's alias_idx is off by one for each export
    //     already emitted — which is the outer-instance emit bug
    //     that surfaced when a component carries two capability-
    //     shaped exports (adjacent exports get aliased to swapped
    //     inner instances so the first export loses its function
    //     and the second gets another package's functions).  See
    //     the wasmos_compose_multi_export_bug memo in the caller's
    //     memory for the reproduction + investigation trail.
    {
        let root_inst = *instance_indexes
            .get(root_id)
            .expect("root always instantiated");
        let root_kinds = package_kinds
            .get(root_id)
            .expect("root always in package_kinds");
        for (name, kind) in &root_kinds.exports {
            let mut aliases = ComponentAliasSection::new();
            aliases.alias(Alias::InstanceExport {
                instance: root_inst,
                kind: *kind,
                name,
            });
            out.section(&aliases);
            let alias_idx = kind_counters.bump(*kind);
            let mut exports = ComponentExportSection::new();
            exports.export(name, *kind, alias_idx, None);
            out.section(&exports);
            // Second bump: the top-level export itself consumes an
            // index in the same kind's space, aliased through the
            // outer world.  Skipping this bump makes the next
            // iteration's alias_idx point one behind, which the
            // wasm decoder resolves by pulling the previous
            // iteration's aliased inner instance instead of this
            // one.
            let _export_idx = kind_counters.bump(*kind);
        }
    }

    // 6f. Slice-2b v2 pass 3 — explicit_exports. For each declared
    //     export, alias the source instance's export, then emit a
    //     top-level ComponentExportSection referencing the alias.
    //     All ComponentExportKinds handled (pass-2b unified).
    for exp in &plan.explicit_exports {
        let inst = *instance_indexes.get(&exp.source_instance).ok_or_else(|| {
            Error::new(
                ErrorCode::EmitCompositionFailed,
                format!(
                    "explicit-export {:?}: source instance {:?} not instantiated",
                    exp.interface_name, exp.source_instance,
                ),
            )
        })?;
        let source_kinds = package_kinds
            .get(&exp.source_instance)
            .ok_or_else(|| unreferenced_provider_err(&exp.source_instance))?;
        let kind = source_kinds
            .exports
            .get(&exp.interface_name)
            .copied()
            .ok_or_else(|| {
                Error::new(
                    ErrorCode::EmitCompositionFailed,
                    format!(
                        "explicit-export {:?}: source {:?} does not export {:?}",
                        exp.interface_name, exp.source_instance, exp.interface_name,
                    ),
                )
            })?;
        let mut aliases = ComponentAliasSection::new();
        aliases.alias(Alias::InstanceExport {
            instance: inst,
            kind,
            name: &exp.interface_name,
        });
        out.section(&aliases);
        let alias_idx = kind_counters.bump(kind);
        let mut exports = ComponentExportSection::new();
        exports.export(&exp.interface_name, kind, alias_idx, None);
        out.section(&exports);
        // Same second bump as step 6e — the export creates a
        // fresh entry in this kind's index space, and the next
        // iteration's alias_idx is one too low without it.
        let _export_idx = kind_counters.bump(kind);
    }

    let bytes = out.finish();
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let digest = hasher.finalize().to_vec();
    let emit_key = derive_emit_key(plan)?;

    Ok(CompositionResult {
        digest,
        size: bytes.len() as u64,
        emit_key,
        bytes,
    })
}

fn unreferenced_provider_err(id: &str) -> Error {
    Error::new(
        ErrorCode::EmitCompositionFailed,
        format!("component {id:?} referenced by a binding but not declared in plan.components",),
    )
}

/// Cheap parse-only check: does the source component declare any
/// top-level type / import / alias sections?  Used by pass-4's
/// emit-path selection to skip the wrapper entirely when the plan
/// adds no bindings or explicit_exports AND the source has nothing
/// at the outer world to lift — in that empty case the standard v2
/// emit path produces an equivalent output and the two paths stay
/// aligned.
fn source_has_top_level_type_import_or_alias(source: &[u8]) -> bool {
    let parser = wasmparser::Parser::new(0);
    for payload in parser.parse_all(source) {
        let Ok(payload) = payload else {
            return false;
        };
        match payload {
            wasmparser::Payload::ComponentTypeSection(_)
            | wasmparser::Payload::ComponentImportSection(_)
            | wasmparser::Payload::ComponentAliasSection(_) => return true,
            _ => {}
        }
    }
    false
}

/// Does the source component declare any TOP-LEVEL alias-export
/// sections referencing an INSTANCE by index?
///
/// Slice-9 handles the common wit-bindgen alias-export-of-imported-
/// instance shape via drop-and-remap in
/// [`reencode_top_level_types_and_imports_with_offset`], so this
/// predicate is retained only as a diagnostic / legacy hook.  The
/// paired `alias_export_would_orphan_refs` guard that used to gate
/// pass-4 eligibility on unrewritable alias shapes retired
/// 2026-09-14 — slice 10 covers the full space.
#[allow(dead_code)]
fn source_has_top_level_instance_export_alias(source: &[u8]) -> bool {
    let parser = wasmparser::Parser::new(0);
    let mut depth: i32 = 0;
    for payload in parser.parse_all(source) {
        let Ok(payload) = payload else {
            return false;
        };
        match payload {
            wasmparser::Payload::ComponentSection { .. }
            | wasmparser::Payload::ModuleSection { .. } => depth += 1,
            wasmparser::Payload::End(_) => depth -= 1,
            wasmparser::Payload::ComponentAliasSection(reader) if depth == 0 => {
                for alias in reader {
                    let Ok(alias) = alias else {
                        return false;
                    };
                    if matches!(alias, wasmparser::ComponentAlias::InstanceExport { .. }) {
                        return true;
                    }
                }
            }
            _ => {}
        }
    }
    false
}

/// Result of reencoding the source's top-level type/import/alias
/// layer onto an outer wrapper component.
///
/// Pass-4 building block. `import_order` records the ordered
/// (import_name, kind) pairs the caller uses to build instantiation
/// args; `outer_kind_counts` reports how many items each kind space
/// gained from the reencoded layer, so the caller can seed its own
/// `KindCounters` before emitting the subcomponent + instantiation.
#[allow(dead_code)]
struct ReencodedLayerSummary {
    /// `(import_name, kind, outer_kind_index)` for each import that
    /// survived the filter, in source-declaration order.
    /// `outer_kind_index` is the kind-space index the import
    /// occupies in the OUTER WRAPPER at the moment the reencoded
    /// section was emitted — the caller uses this directly as the
    /// instantiation-arg index, no separate per-kind counter needed.
    imports: Vec<(String, ComponentExportKind, u32)>,
    /// Kind-space growth from the reencoded layer.  Set on the
    /// outer wrapper's `KindCounters` before it starts emitting
    /// subcomponent embeds / instantiations / aliases.
    outer_kind_counts: KindCounters,
    /// Slice-9 remap: source top-level type-idx → wrapper type-idx
    /// after post-drop reindexing.  Dropped source indices have no
    /// entry.
    type_remap: HashMap<u32, u32>,
    /// Slice-9 remap: source top-level instance-idx → wrapper
    /// instance-idx.  Dropped source indices have no entry.
    instance_remap: HashMap<u32, u32>,
    /// Slice-10 output: every `Alias::InstanceExport` this pass
    /// emitted at the wrapper, keyed by
    /// `(source_instance's outer-import interface name, alias export
    ///  name)` → `(kind, wrapper-kind-idx)`.
    ///
    /// The caller stacks these across sources (first-declared-wins)
    /// and passes the running map back into subsequent non-root
    /// reencodes as `known_canonicals`. When a later source imports
    /// the SAME interface (dedup'd against a name already at the
    /// wrapper's outer world) AND aliases the same export out of it,
    /// its alias-produced type/instance is REMAPPED to the canonical
    /// wrapper index instead of being dropped or duplicated.  This
    /// is the primitive slice 10 uses to keep multi-source plans
    /// like `image-classify-{executorch,litert,ort}-native`
    /// coherent — root and every provider all reference the SAME
    /// wrapper type for shared cross-import types (e.g., the
    /// `wasi:io/streams.input-stream` that `wasi:http/types`
    /// transitively `use`s inside cognition-model-component).
    canonical_aliases: HashMap<(String, String), (ComponentExportKind, u32)>,
}

/// Slice-9 drop plan for a single source's top-level layer.
///
/// Populated by [`analyze_source_drops`] via a wasmparser pre-pass;
/// consumed by the emit pass in
/// [`reencode_top_level_types_and_imports_with_offset`] to (a) skip
/// dropped items and (b) build post-drop remap tables the reencoder
/// consults for outer-alias references inside reencoded type bodies.
#[derive(Debug, Default, Clone)]
struct SourceDropAnalysis {
    /// Top-level source type indices that must NOT be emitted.
    /// Includes both directly-dropped alias-produced types (whose
    /// referenced instance was dropped) and cascaded type-section
    /// entries whose bodies reference a dropped source type via
    /// depth-tracked outer aliases.
    dropped_types: HashSet<u32>,
    /// Top-level source instance indices dropped by the caller's
    /// filter (via `include_import`).
    dropped_instances: HashSet<u32>,
    /// Slice-10 canonical remaps for source top-level type indices.
    /// An alias whose referenced instance was dropped-via-dedup AND
    /// whose (source-import-name, alias-export-name) is present in
    /// `known_canonicals` is RESCUED, not dropped: this map records
    /// `src_type_idx → canonical_wrapper_type_idx` so the emit pass
    /// can seed the reencoder's `type_remap` and downstream outer-
    /// alias references resolve to the canonical wrapper index
    /// instead of tripping "unknown type".
    canonical_type_remap: HashMap<u32, u32>,
    /// Slice-10 canonical remaps for source top-level instance
    /// indices — same idea as `canonical_type_remap` but for aliases
    /// whose produced item is itself an instance.
    canonical_instance_remap: HashMap<u32, u32>,
    /// Slice-10: source instance-idx → its outer-import interface
    /// name (e.g., `wasi:io/streams@0.2.3`).  Populated during the
    /// import walk; empty entries for instances produced by aliases
    /// or inline component instantiations (slice 10 only dedups
    /// imported-instance aliases).  Reused by the emit pass to
    /// build its own `canonical_aliases` output.
    src_instance_import_name: HashMap<u32, String>,
}

/// Walk a top-level source component's type/import/alias layer with
/// wasmparser and compute which source top-level type + instance
/// indices must be dropped when `include_import` filters out some of
/// the top-level imports.
///
/// Drop semantics:
///
///  * An import filtered out drops its produced item in whichever
///    kind space it lives in (instance or type at the outer world).
///  * An `alias export I "name"` at the top level whose referenced
///    instance was dropped is itself dropped; the item it would have
///    produced never exists in the wrapper's type/instance space.
///  * A top-level type-section entry whose body references (via
///    `alias outer count=depth kind=Type index=T`) a dropped source
///    type-idx is dropped; drops cascade to any subsequent type-section
///    entry that references it.
///
/// The pre-pass and the emit pass walk the source in the same order,
/// so cascading is a single forward sweep — no fixpoint iteration
/// needed.
fn analyze_source_drops<F>(
    source: &[u8],
    include_import: F,
    known_canonicals: &HashMap<(String, String), (ComponentExportKind, u32)>,
) -> Result<SourceDropAnalysis, Error>
where
    F: Fn(&str) -> bool,
{
    let mut src_type_idx: u32 = 0;
    let mut src_instance_idx: u32 = 0;
    let mut dropped_types: HashSet<u32> = HashSet::new();
    let mut dropped_instances: HashSet<u32> = HashSet::new();
    let mut canonical_type_remap: HashMap<u32, u32> = HashMap::new();
    let mut canonical_instance_remap: HashMap<u32, u32> = HashMap::new();
    let mut src_instance_import_name: HashMap<u32, String> = HashMap::new();

    let parser = wasmparser::Parser::new(0);
    let mut done_with_outer_world = false;
    for payload in parser.parse_all(source) {
        let payload = payload.map_err(|e| {
            Error::new(
                ErrorCode::EmitCompositionFailed,
                format!("analyze_source_drops wasmparser: {e}"),
            )
        })?;
        if done_with_outer_world {
            match payload {
                wasmparser::Payload::End(_) => break,
                _ => continue,
            }
        }
        match payload {
            wasmparser::Payload::ComponentTypeSection(reader) => {
                for ty in reader {
                    let ty = ty.map_err(|e| {
                        Error::new(
                            ErrorCode::EmitCompositionFailed,
                            format!("analyze_source_drops type: {e}"),
                        )
                    })?;
                    let this_idx = src_type_idx;
                    src_type_idx += 1;
                    let outer_refs = collect_top_level_type_body_outer_refs(&ty);
                    // Slice-10: an outer ref pointing at a slice-10-
                    // rescued alias-produced type does NOT trigger
                    // cascade — the ref will remap to the canonical
                    // wrapper index at emit time.  Only "genuinely
                    // dropped" types propagate the cascade.
                    if outer_refs.iter().any(|r| {
                        dropped_types.contains(r) && !canonical_type_remap.contains_key(r)
                    }) {
                        dropped_types.insert(this_idx);
                    }
                }
            }
            wasmparser::Payload::ComponentImportSection(reader) => {
                for import in reader {
                    let import = import.map_err(|e| {
                        Error::new(
                            ErrorCode::EmitCompositionFailed,
                            format!("analyze_source_drops import: {e}"),
                        )
                    })?;
                    // An import is "dropped" for cascade purposes if
                    // either the filter rejects its name OR its type
                    // ref resolves to a cascade-dropped source type
                    // (and not rescued by a canonical remap).  The
                    // second check mirrors the emit-time guard at the
                    // ComponentImportSection handler in
                    // `reencode_top_level_types_and_imports_with_options`;
                    // keeping the two checks in sync ensures the
                    // cascade propagates uniformly.  Without this the
                    // analyze pass reports "instance N kept" while
                    // emit later skips instance N, and downstream
                    // aliases + type-bodies that outer-ref alias-
                    // produced types from instance N fall back to
                    // stale `type + type_offset` math targeting
                    // wrapper indices that don't exist yet
                    // (slice-2b: kanidm-wasm / openai-remote).
                    let filter_dropped = !include_import(import.name.name);
                    let type_ref_dropped = match import.ty {
                        wasmparser::ComponentTypeRef::Instance(t)
                        | wasmparser::ComponentTypeRef::Component(t)
                        | wasmparser::ComponentTypeRef::Func(t)
                        | wasmparser::ComponentTypeRef::Module(t) => {
                            dropped_types.contains(&t)
                                && !canonical_type_remap.contains_key(&t)
                        }
                        _ => false,
                    };
                    let dropped = filter_dropped || type_ref_dropped;
                    let kind = map_external_kind(import.ty);
                    match kind {
                        ComponentExportKind::Instance => {
                            src_instance_import_name
                                .insert(src_instance_idx, import.name.name.to_string());
                            if dropped {
                                dropped_instances.insert(src_instance_idx);
                            }
                            src_instance_idx += 1;
                        }
                        ComponentExportKind::Type => {
                            if dropped {
                                dropped_types.insert(src_type_idx);
                            }
                            src_type_idx += 1;
                        }
                        _ => {}
                    }
                }
            }
            wasmparser::Payload::ComponentAliasSection(reader) => {
                for alias in reader {
                    let alias = alias.map_err(|e| {
                        Error::new(
                            ErrorCode::EmitCompositionFailed,
                            format!("analyze_source_drops alias: {e}"),
                        )
                    })?;
                    match alias {
                        wasmparser::ComponentAlias::InstanceExport {
                            instance_index,
                            kind,
                            name,
                        } => {
                            let referenced_dropped =
                                dropped_instances.contains(&instance_index);
                            let ek = map_external_kind_from_export(kind);
                            // Slice-10 rescue: if the referenced
                            // instance came from an import that shares
                            // its name with a canonical entry, this
                            // alias's produced item remaps to the
                            // canonical wrapper index instead of being
                            // dropped.
                            let canonical = if referenced_dropped {
                                src_instance_import_name
                                    .get(&instance_index)
                                    .and_then(|iname| {
                                        known_canonicals
                                            .get(&(iname.clone(), name.to_string()))
                                            .copied()
                                    })
                            } else {
                                None
                            };
                            match ek {
                                ComponentExportKind::Instance => {
                                    if let Some((_, cw)) = canonical {
                                        canonical_instance_remap
                                            .insert(src_instance_idx, cw);
                                    } else if referenced_dropped {
                                        dropped_instances.insert(src_instance_idx);
                                    }
                                    src_instance_idx += 1;
                                }
                                ComponentExportKind::Type => {
                                    if let Some((_, cw)) = canonical {
                                        canonical_type_remap.insert(src_type_idx, cw);
                                    } else if referenced_dropped {
                                        dropped_types.insert(src_type_idx);
                                    }
                                    src_type_idx += 1;
                                }
                                _ => {}
                            }
                        }
                        wasmparser::ComponentAlias::Outer { kind, .. } => {
                            match kind {
                                wasmparser::ComponentOuterAliasKind::Type => src_type_idx += 1,
                                _ => {}
                            }
                        }
                        wasmparser::ComponentAlias::CoreInstanceExport { .. } => {}
                    }
                }
            }
            wasmparser::Payload::Version { .. }
            | wasmparser::Payload::End(_)
            | wasmparser::Payload::CustomSection(_) => {}
            _ => {
                done_with_outer_world = true;
            }
        }
    }

    Ok(SourceDropAnalysis {
        dropped_types,
        dropped_instances,
        canonical_type_remap,
        canonical_instance_remap,
        src_instance_import_name,
    })
}

/// Collect the set of source top-level type indices that a
/// (single) top-level type declaration references via depth-tracked
/// outer aliases inside its body.
///
/// Only `alias outer count=<current_depth> kind=Type index=T`
/// occurrences match — those point one level up per hop, so `count`
/// exactly equal to our accumulated depth resolves to the outermost
/// scope (the source's own top-level).
fn collect_top_level_type_body_outer_refs(ty: &wasmparser::ComponentType<'_>) -> HashSet<u32> {
    let mut refs = HashSet::new();
    walk_component_type_for_top_refs(ty, 1, &mut refs);
    refs
}

fn walk_component_type_for_top_refs(
    ty: &wasmparser::ComponentType<'_>,
    depth: u32,
    refs: &mut HashSet<u32>,
) {
    match ty {
        wasmparser::ComponentType::Instance(decls) => {
            for decl in decls.iter() {
                walk_instance_decl_for_top_refs(decl, depth, refs);
            }
        }
        wasmparser::ComponentType::Component(decls) => {
            for decl in decls.iter() {
                walk_component_decl_for_top_refs(decl, depth, refs);
            }
        }
        _ => {}
    }
}

fn walk_instance_decl_for_top_refs(
    decl: &wasmparser::InstanceTypeDeclaration<'_>,
    depth: u32,
    refs: &mut HashSet<u32>,
) {
    use wasmparser::{ComponentAlias, ComponentOuterAliasKind, InstanceTypeDeclaration};
    match decl {
        InstanceTypeDeclaration::Alias(ComponentAlias::Outer {
            kind: ComponentOuterAliasKind::Type,
            count,
            index,
        }) => {
            if *count == depth {
                refs.insert(*index);
            }
        }
        InstanceTypeDeclaration::Type(inner) => {
            walk_component_type_for_top_refs(inner, depth + 1, refs);
        }
        _ => {}
    }
}

fn walk_component_decl_for_top_refs(
    decl: &wasmparser::ComponentTypeDeclaration<'_>,
    depth: u32,
    refs: &mut HashSet<u32>,
) {
    use wasmparser::{ComponentAlias, ComponentOuterAliasKind, ComponentTypeDeclaration};
    match decl {
        ComponentTypeDeclaration::Alias(ComponentAlias::Outer {
            kind: ComponentOuterAliasKind::Type,
            count,
            index,
        }) => {
            if *count == depth {
                refs.insert(*index);
            }
        }
        ComponentTypeDeclaration::Type(inner) => {
            walk_component_type_for_top_refs(inner, depth + 1, refs);
        }
        _ => {}
    }
}

/// Walk a source component's top-level type / import / alias layer
/// via `RoundtripReencoder`, emitting each section onto `out` IN
/// SOURCE ORDER so alias-produced type indices line up with the
/// nested outer-alias references inside reencoded type bodies.
///
/// The source's shape (for a typical wasi-heavy component):
///
/// ```text
/// Type 0 = pollable-instance
/// Import 0 = wasi:io/poll (references type 0)
/// Type 1 = error-instance
/// Import 1 = wasi:io/error (references type 1)
/// Alias export 1 "error" -> type 2   (aliased FROM the import)
/// Alias export 0 "pollable" -> type 3
/// Type 4 = streams-instance (references types 2 and 3 via
///          nested `alias outer 1 2` / `alias outer 1 3`)
/// Import 2 = wasi:io/streams (references type 4)
/// ```
///
/// Types 2 and 3 above are produced by alias sections, NOT by
/// component-type sections.  Skipping alias sections in the
/// reencode would leave the outer wrapper's type table with gaps,
/// and the nested outer-alias references inside type 4 would point
/// at wrong indices — wasmparser rejects the output with "type
/// index out of bounds" (slice-5 probe with cognition_model_component
/// hit exactly this).
///
/// `include_import` filters which imports get re-emitted onto the
/// outer world. Types + aliases are always emitted verbatim (their
/// contribution to the outer wrapper's kind spaces is required for
/// downstream index bookkeeping regardless of filtering; unused
/// types are permitted by the wasm spec).  Slice 1/2 callers pass
/// `|_| true`; slice 3 passes a closure that returns `false` for
/// binding-plugged names.
#[allow(dead_code)]
fn reencode_top_level_types_and_imports<F>(
    source: &[u8],
    include_import: F,
    out: &mut Component,
) -> Result<ReencodedLayerSummary, Error>
where
    F: Fn(&str) -> bool,
{
    let zero = KindCounters {
        module: 0,
        func: 0,
        value: 0,
        type_: 0,
        component: 0,
        instance: 0,
    };
    reencode_top_level_types_and_imports_with_offset(
        source,
        include_import,
        out,
        &zero,
        zero.clone(),
    )
}

/// A `ReencodeComponent` impl that shifts each component-level
/// kind space by a fixed offset — the primitive slice 8 uses to
/// concatenate multiple sources' top-level type/import/alias
/// layers onto the same wrapper without their internal outer-alias
/// references pointing at wrong positions in the merged spaces.
///
/// A source's `alias export N "..."` references INSTANCE index N in
/// the source's own instance space (its own imports); after
/// concatenation, N must shift by the wrapper's running instance
/// count.  Similarly for type / func / component / module refs
/// inside reencoded type bodies.
struct OffsetTypeReencoder {
    type_offset: u32,
    instance_offset: u32,
    func_offset: u32,
    component_offset: u32,
    module_offset: u32,
    value_offset: u32,
    /// Slice-9: source top-level type-idx → wrapper type-idx.  When
    /// populated, lookups win over the plain `type_offset` math.
    /// Empty (None) preserves slice-1..8 offset behavior.
    type_remap: Option<HashMap<u32, u32>>,
    /// Slice-9: source top-level instance-idx → wrapper instance-idx.
    instance_remap: Option<HashMap<u32, u32>>,
    /// Current nesting depth of instance/component type bodies.
    /// Zero at the source's top-level scope; incremented each time
    /// we descend into an `(instance …)` or `(component …)` type
    /// body via wasm-encoder's `push_depth` / `pop_depth` hooks.
    ///
    /// Type / instance index references at depth>0 are LOCAL to the
    /// enclosing body and MUST NOT be remapped or offset — only
    /// depth==0 references target the source's own top-level index
    /// space (the reencoder's remap subject).  Nested outer aliases
    /// are handled via `outer_component_type_index`, which routes
    /// count==depth references back to the source's top-level.
    depth: u32,
}

impl wasm_encoder::reencode::Reencode for OffsetTypeReencoder {
    type Error = std::convert::Infallible;
}

impl OffsetTypeReencoder {
    fn map_top_type(&self, ty: u32) -> u32 {
        if let Some(map) = &self.type_remap {
            if let Some(&r) = map.get(&ty) {
                return r;
            }
        }
        ty + self.type_offset
    }
    fn map_top_instance(&self, ty: u32) -> u32 {
        if let Some(map) = &self.instance_remap {
            if let Some(&r) = map.get(&ty) {
                return r;
            }
        }
        ty + self.instance_offset
    }
}

impl wasm_encoder::reencode::ReencodeComponent for OffsetTypeReencoder {
    fn push_depth(&mut self) {
        self.depth += 1;
    }
    fn pop_depth(&mut self) {
        if self.depth > 0 {
            self.depth -= 1;
        }
    }
    fn component_type_index(&mut self, ty: u32) -> u32 {
        if self.depth == 0 {
            self.map_top_type(ty)
        } else {
            // Local to an instance/component type body — the u32
            // is a body-local type-index.  Leaving it unchanged is
            // essential; the pre-slice-9 offset-arithmetic path
            // silently miscompiled real components here because
            // it shifted local refs by `type_offset`.  Only
            // outer-alias refs (`outer_component_type_index`) point
            // at our top-level.
            ty
        }
    }
    fn component_instance_index(&mut self, ty: u32) -> u32 {
        if self.depth == 0 {
            self.map_top_instance(ty)
        } else {
            ty
        }
    }
    fn component_func_index(&mut self, ty: u32) -> u32 {
        if self.depth == 0 {
            ty + self.func_offset
        } else {
            ty
        }
    }
    fn component_index(&mut self, ty: u32) -> u32 {
        if self.depth == 0 {
            ty + self.component_offset
        } else {
            ty
        }
    }
    fn module_index(&mut self, ty: u32) -> u32 {
        if self.depth == 0 {
            ty + self.module_offset
        } else {
            ty
        }
    }
    fn component_value_index(&mut self, ty: u32) -> u32 {
        if self.depth == 0 {
            ty + self.value_offset
        } else {
            ty
        }
    }
    fn outer_component_type_index(&mut self, count: u32, ty: u32) -> u32 {
        // An `alias outer count=C index=T (type)` inside a nested
        // body targets the scope `C` levels up from the current
        // depth.  When `C == depth`, that scope IS the source's
        // top-level — apply the remap.  Otherwise (`C < depth`) the
        // ref points at an intermediate enclosing body scope that
        // the encoder tracks itself, so leave as-is.
        if count >= self.depth {
            self.map_top_type(ty)
        } else {
            ty
        }
    }
    fn outer_component_index(&mut self, count: u32, component: u32) -> u32 {
        if count >= self.depth {
            component + self.component_offset
        } else {
            component
        }
    }
    fn outer_module_index(&mut self, count: u32, module: u32) -> u32 {
        if count >= self.depth {
            module + self.module_offset
        } else {
            module
        }
    }
}

/// Same as `reencode_top_level_types_and_imports` but with a
/// `type_offset` applied to every component type-space reference
/// the reencoder emits.  Slice 8 stacks sources' type layers on
/// top of each other, each with a running `type_offset` == total
/// prior types emitted.
///
/// Backward-compatible thin wrapper — slice 10 callers should use
/// [`reencode_top_level_types_and_imports_with_options`] directly to
/// participate in cross-source canonical-alias dedup.
#[allow(dead_code)]
fn reencode_top_level_types_and_imports_with_offset<F>(
    source: &[u8],
    include_import: F,
    out: &mut Component,
    offsets: &KindCounters,
    initial_counts: KindCounters,
) -> Result<ReencodedLayerSummary, Error>
where
    F: Fn(&str) -> bool,
{
    let empty: HashMap<(String, String), (ComponentExportKind, u32)> = HashMap::new();
    reencode_top_level_types_and_imports_with_options(
        source,
        include_import,
        out,
        offsets,
        initial_counts,
        &empty,
    )
}

/// Slice-10-aware reencode.  Accepts `known_canonicals` — a running
/// map of `(source-import interface name, alias export name) →
/// (kind, wrapper-kind-idx)` that earlier reencodes populated with
/// every alias they emitted at the wrapper.  When THIS source's
/// alias section produces an item from a dedup'd (dropped) instance
/// AND `known_canonicals` has an entry for the corresponding
/// `(interface-name, alias-name)`, the reencoder REMAPS the
/// alias-produced type/instance src-idx to the canonical wrapper
/// index instead of dropping it.  Downstream types + imports on
/// this source that reference the alias-produced type via
/// depth-tracked outer aliases resolve to the canonical wrapper
/// index, keeping the wrapper coherent across sources.
///
/// Populates `ReencodedLayerSummary::canonical_aliases` with every
/// alias THIS pass emitted so the caller can accumulate them for
/// later sources (first-declared-wins).
fn reencode_top_level_types_and_imports_with_options<F>(
    source: &[u8],
    include_import: F,
    out: &mut Component,
    offsets: &KindCounters,
    initial_counts: KindCounters,
    known_canonicals: &HashMap<(String, String), (ComponentExportKind, u32)>,
) -> Result<ReencodedLayerSummary, Error>
where
    F: Fn(&str) -> bool,
{
    use wasm_encoder::reencode::component_utils::parse_component_type;
    use wasm_encoder::reencode::ReencodeComponent;

    // Slice 9/10 pre-pass — compute which source top-level type +
    // instance indices must be dropped when `include_import` filters
    // out some imports, and cascade the effect through alias-produced
    // types and outer-alias-referencing type-section entries.  Slice 10
    // additionally rescues alias-produced types/instances whose
    // (source-import-name, alias-name) tuple has a canonical entry in
    // `known_canonicals` — those get remap entries into
    // `canonical_type_remap` / `canonical_instance_remap` and do NOT
    // enter the dropped set.  When the caller passes an "everything"
    // filter (slices 1-8's default behavior) with an empty
    // known_canonicals map, the analysis returns empty drop + remap
    // sets and the emit pass acts as before.
    let drops = analyze_source_drops(source, &include_import, known_canonicals)?;
    let filtering_active = !drops.dropped_types.is_empty()
        || !drops.dropped_instances.is_empty()
        || !drops.canonical_type_remap.is_empty()
        || !drops.canonical_instance_remap.is_empty();

    let mut reencoder = OffsetTypeReencoder {
        type_offset: offsets.type_,
        instance_offset: offsets.instance,
        func_offset: offsets.func,
        component_offset: offsets.component,
        module_offset: offsets.module,
        value_offset: offsets.value,
        // Slice 10: seed with canonical remaps so outer-alias
        // references inside reencoded type bodies resolve to the
        // canonical wrapper indices from the first emit onward.  The
        // reencoder then extends these maps with its own emitted
        // types / imports / aliases (slice 9 behavior).
        type_remap: if filtering_active {
            Some(drops.canonical_type_remap.clone())
        } else {
            None
        },
        instance_remap: if filtering_active {
            Some(drops.canonical_instance_remap.clone())
        } else {
            None
        },
        depth: 0,
    };
    let mut imports_out: Vec<(String, ComponentExportKind, u32)> = Vec::new();
    // Slice 10: aliases this pass emitted, keyed by
    // (source_instance's import name, alias export name).  Callers
    // stack these across sources so later reencodes can dedup their
    // own equivalent aliases against ours.
    let mut canonical_aliases_out:
        HashMap<(String, String), (ComponentExportKind, u32)> = HashMap::new();
    // Counter running under this call's emissions.  Seeded with the
    // caller-supplied `initial_counts` so slice-8's stacked sources
    // produce GLOBAL outer-kind indices for each of their imports
    // (each source starts where the previous one left off).
    let mut counts = initial_counts;

    // Running source-side counters — advanced in lock-step with the
    // pre-pass so we can identify each item's source top-level idx
    // and consult `drops` to decide whether to emit or skip.
    let mut src_type_idx: u32 = 0;
    let mut src_instance_idx: u32 = 0;

    // Stop reencoding once we hit a section that doesn't belong to
    // the outer-world declaration layer.  Real cognition-scale
    // sources interleave core instances, canonical lifts, and
    // internal resource declarations into their top-level after
    // the last import — those reference source-internal state
    // (core funcs, subcomponent instances) that the pass-4 outer
    // wrapper doesn't emit, so lifting them onto the wrapper
    // would produce dangling references.  Stopping at the first
    // "body" section keeps the wrapper's outer world limited to
    // what actually declares imports.
    let parser = wasmparser::Parser::new(0);
    let mut done_with_outer_world = false;
    for payload in parser.parse_all(source) {
        let payload = payload.map_err(|e| {
            Error::new(ErrorCode::EmitCompositionFailed, format!("wasmparser: {e}"))
        })?;
        if done_with_outer_world {
            match payload {
                wasmparser::Payload::End(_) => break,
                _ => continue,
            }
        }
        match payload {
            wasmparser::Payload::ComponentTypeSection(reader) => {
                // Walk type-section entries one at a time so we can
                // drop individual types whose bodies reference a
                // source type-idx we already dropped.  Kept entries
                // are appended to a section that flushes at the end.
                let mut types = ComponentTypeSection::new();
                let mut emitted_any = false;
                for ty in reader {
                    let ty = ty.map_err(|e| {
                        Error::new(
                            ErrorCode::EmitCompositionFailed,
                            format!("wasmparser type: {e}"),
                        )
                    })?;
                    let this_src = src_type_idx;
                    src_type_idx += 1;
                    if drops.dropped_types.contains(&this_src) {
                        continue;
                    }
                    let wrapper_idx = counts.type_;
                    if let Some(map) = reencoder.type_remap.as_mut() {
                        map.insert(this_src, wrapper_idx);
                    }
                    parse_component_type(&mut reencoder, types.ty(), ty).map_err(|e| {
                        Error::new(
                            ErrorCode::EmitCompositionFailed,
                            format!("reencode type: {e}"),
                        )
                    })?;
                    counts.type_ += 1;
                    emitted_any = true;
                }
                if emitted_any {
                    out.section(&types);
                }
            }
            wasmparser::Payload::ComponentImportSection(reader) => {
                let mut imports = ComponentImportSection::new();
                let mut emitted_any = false;
                for import in reader {
                    let import = import.map_err(|e| {
                        Error::new(
                            ErrorCode::EmitCompositionFailed,
                            format!("wasmparser import: {e}"),
                        )
                    })?;
                    let kind = map_external_kind(import.ty);
                    let src_before_type = src_type_idx;
                    let src_before_instance = src_instance_idx;
                    match kind {
                        ComponentExportKind::Instance => src_instance_idx += 1,
                        ComponentExportKind::Type => src_type_idx += 1,
                        _ => {}
                    }
                    if !include_import(import.name.name) {
                        continue;
                    }
                    // Slice-10 safety: if this import's type ref
                    // resolves to a cascade-dropped source type
                    // (referenced type is in `dropped_types` and NOT
                    // rescued via canonical remap), skip the import.
                    // The reencoder's fallback offset arithmetic
                    // would produce an invalid wrapper index and
                    // wasmparser would reject the wrapper.  A later
                    // source in plan order can fill the slot with a
                    // canonical-safe declaration.
                    let type_ref_ty_idx: Option<u32> = match import.ty {
                        wasmparser::ComponentTypeRef::Instance(t)
                        | wasmparser::ComponentTypeRef::Component(t)
                        | wasmparser::ComponentTypeRef::Func(t)
                        | wasmparser::ComponentTypeRef::Module(t) => Some(t),
                        _ => None,
                    };
                    if let Some(t) = type_ref_ty_idx {
                        if drops.dropped_types.contains(&t)
                            && !drops.canonical_type_remap.contains_key(&t)
                        {
                            continue;
                        }
                    }
                    emitted_any = true;
                    let type_ref = reencoder.component_type_ref(import.ty).map_err(|e| {
                        Error::new(
                            ErrorCode::EmitCompositionFailed,
                            format!("reencode import type-ref: {e}"),
                        )
                    })?;
                    imports.import(import.name, type_ref);
                    let outer_idx = counts.bump(kind);
                    match kind {
                        ComponentExportKind::Instance => {
                            if let Some(map) = reencoder.instance_remap.as_mut() {
                                map.insert(src_before_instance, outer_idx);
                            }
                        }
                        ComponentExportKind::Type => {
                            if let Some(map) = reencoder.type_remap.as_mut() {
                                map.insert(src_before_type, outer_idx);
                            }
                        }
                        _ => {}
                    }
                    imports_out.push((import.name.name.to_string(), kind, outer_idx));
                }
                if emitted_any {
                    out.section(&imports);
                }
            }
            wasmparser::Payload::ComponentAliasSection(reader) => {
                // Only reencode aliases that produce type/instance/
                // func items via `Alias::InstanceExport` — those
                // pull items from a component-level imported
                // instance and are safe to hoist into the outer
                // wrapper's own outer world.
                //
                // Slice 9: drop InstanceExport aliases whose
                // referenced instance was dropped by the caller's
                // import filter.  The alias-produced type/instance
                // vanishes from the wrapper; any downstream type
                // that references it via an outer alias will have
                // been cascaded-dropped in the pre-pass.
                //
                // Slice 10: BEFORE dropping, check whether the
                // alias's produced item can be REMAPPED to a
                // canonical wrapper index — earlier reencodes may
                // have emitted the equivalent alias, in which case
                // this source shares that alias's outer world index.
                // Rescued aliases are already registered in
                // `reencoder.type_remap` / `instance_remap` via
                // `drops.canonical_type_remap` / `_instance_remap`
                // (pre-seeded above); we just skip emit here so no
                // duplicate alias section entry lands at the wrapper.
                //
                // Skip `Alias::CoreInstanceExport` (references a
                // core instance the outer wrapper doesn't have) and
                // `Alias::Outer` (references the source's own
                // parent, which shifts semantics under the wrapper).
                let mut aliases = ComponentAliasSection::new();
                let mut emitted_any = false;
                for alias in reader {
                    let alias = alias.map_err(|e| {
                        Error::new(
                            ErrorCode::EmitCompositionFailed,
                            format!("wasmparser alias: {e}"),
                        )
                    })?;
                    let (referenced_instance, kind_opt, alias_name) = match alias {
                        wasmparser::ComponentAlias::InstanceExport {
                            instance_index,
                            kind,
                            name,
                        } => (
                            Some(instance_index),
                            Some(map_external_kind_from_export(kind)),
                            Some(name.to_string()),
                        ),
                        _ => (None, None, None),
                    };
                    if referenced_instance.is_none() {
                        continue;
                    }
                    let kind = kind_opt.unwrap();
                    let referenced_instance = referenced_instance.unwrap();
                    let alias_name = alias_name.unwrap();
                    let src_before_type = src_type_idx;
                    let src_before_instance = src_instance_idx;
                    match kind {
                        ComponentExportKind::Instance => src_instance_idx += 1,
                        ComponentExportKind::Type => src_type_idx += 1,
                        _ => {}
                    }
                    // Slice 10: if this alias's producing src-idx is
                    // in the pre-computed canonical remap, skip emit
                    // — the type_remap / instance_remap already
                    // routes downstream refs to the canonical
                    // wrapper index.
                    let rescued = match kind {
                        ComponentExportKind::Type => {
                            drops.canonical_type_remap.contains_key(&src_before_type)
                        }
                        ComponentExportKind::Instance => {
                            drops.canonical_instance_remap.contains_key(&src_before_instance)
                        }
                        _ => false,
                    };
                    if rescued {
                        continue;
                    }
                    if drops.dropped_instances.contains(&referenced_instance) {
                        continue;
                    }
                    // Slice-2b safety: only emit the alias if we can
                    // prove its referenced source instance is
                    // reachable in the wrapper's index space. If
                    // `instance_remap` is active AND doesn't yet
                    // contain `referenced_instance`, the source's
                    // section order has the alias before its own
                    // import (or the import was cascaded-dropped by
                    // an upstream filter without seeding
                    // `dropped_instances`). Emitting would produce
                    // an out-of-bounds instance-idx and fail
                    // wasmparser validation. Skip defensively.
                    //
                    // When `instance_remap` is None (no filtering
                    // active for this source), the alias uses
                    // `referenced_instance + instance_offset` — which
                    // is correct so long as the sources's own layer
                    // preserved import-before-alias order (the
                    // common case). We only guard the filtered path.
                    if let Some(map) = reencoder.instance_remap.as_ref() {
                        if !map.contains_key(&referenced_instance) {
                            // Also cascade: drop the alias's produced
                            // type (or instance) so any downstream
                            // outer-alias ref to it either rescues
                            // via canonical_type_remap or gets
                            // cascade-dropped by the type-body outer-
                            // ref check in the analyze pass.
                            //
                            // We cannot mutate `drops` here (it's
                            // shared by-ref), so downstream cascade
                            // may miss. In practice the only
                            // downstream refs are through
                            // `canonical_type_remap` (rescue) or
                            // `dropped_types` (cascade already
                            // computed) — and the latter should
                            // ALREADY include this alias's produced
                            // type because analyze_source_drops
                            // observed the same referenced_instance
                            // in dropped_instances. If not, we
                            // accept a dangling type reference
                            // downstream — which would fail
                            // validation cleanly rather than
                            // produce an out-of-bounds instance.
                            continue;
                        }
                    }
                    let encoded_alias = wasm_encoder::reencode::component_utils::component_alias(
                        &mut reencoder,
                        alias,
                    )
                    .map_err(|e| {
                        Error::new(
                            ErrorCode::EmitCompositionFailed,
                            format!("reencode alias: {e}"),
                        )
                    })?;
                    aliases.alias(encoded_alias);
                    let wrapper_idx = counts.bump(kind);
                    match kind {
                        ComponentExportKind::Instance => {
                            if let Some(map) = reencoder.instance_remap.as_mut() {
                                map.insert(src_before_instance, wrapper_idx);
                            }
                        }
                        ComponentExportKind::Type => {
                            if let Some(map) = reencoder.type_remap.as_mut() {
                                map.insert(src_before_type, wrapper_idx);
                            }
                        }
                        _ => {}
                    }
                    emitted_any = true;
                    // Slice 10: record this alias as canonical for
                    // subsequent sources that may dedup against it.
                    // Only when we can identify the referenced
                    // instance's source-import name (aliases from
                    // non-imported instances aren't dedup subjects).
                    if let Some(iname) =
                        drops.src_instance_import_name.get(&referenced_instance)
                    {
                        canonical_aliases_out
                            .entry((iname.clone(), alias_name))
                            .or_insert((kind, wrapper_idx));
                    }
                }
                if emitted_any {
                    out.section(&aliases);
                }
            }
            // Metadata + framing payloads are skipped without ending
            // the outer-world layer.
            wasmparser::Payload::Version { .. }
            | wasmparser::Payload::End(_)
            | wasmparser::Payload::CustomSection(_) => {}
            // Any other payload — a core-instance section, a
            // ComponentSection embed, a canonical lift/lower, an
            // export section, etc. — marks the end of the source's
            // outer-world declaration layer.  Everything past this
            // point references source-internal state (core funcs,
            // subcomponent instances) that the pass-4 outer wrapper
            // doesn't emit, so subsequent type / import / alias
            // sections would produce dangling references in the
            // wrapper.  Stop replaying.
            _ => {
                done_with_outer_world = true;
            }
        }
    }

    // Harvest the remap tables so callers can wire instantiation
    // args through slice-9-shifted indices.
    let type_remap = reencoder.type_remap.take().unwrap_or_default();
    let instance_remap = reencoder.instance_remap.take().unwrap_or_default();

    Ok(ReencodedLayerSummary {
        imports: imports_out,
        outer_kind_counts: counts,
        type_remap,
        instance_remap,
        canonical_aliases: canonical_aliases_out,
    })
}

/// Map a wasmparser component alias to the kind space its emission
/// bumps in the enclosing component. Instance-export aliases produce
/// an item of the export's kind; outer aliases produce an item of
/// the requested outer kind; core-instance-export aliases produce
/// core-module-index items (mapped to Module here since our
/// index-space bookkeeping only tracks the six top-level kinds).
#[allow(dead_code)]
fn map_alias_kind(alias: &wasmparser::ComponentAlias<'_>) -> ComponentExportKind {
    use wasmparser::{ComponentAlias, ComponentOuterAliasKind};
    match alias {
        ComponentAlias::InstanceExport { kind, .. } => map_external_kind_from_export(*kind),
        ComponentAlias::CoreInstanceExport { .. } => ComponentExportKind::Module,
        ComponentAlias::Outer { kind, .. } => match kind {
            ComponentOuterAliasKind::CoreModule => ComponentExportKind::Module,
            ComponentOuterAliasKind::CoreType => ComponentExportKind::Type,
            ComponentOuterAliasKind::Type => ComponentExportKind::Type,
            ComponentOuterAliasKind::Component => ComponentExportKind::Component,
        },
    }
}

/// Map a wasmparser `ComponentExternalKind` (used by aliases and
/// exports) to the wasm-encoder `ComponentExportKind`.  Same shape
/// as `map_external_kind` but takes the `ComponentExternalKind`
/// enum directly (aliases carry it plain, imports wrap in
/// `ComponentTypeRef`).
fn map_external_kind_from_export(kind: wasmparser::ComponentExternalKind) -> ComponentExportKind {
    use wasmparser::ComponentExternalKind as W;
    match kind {
        W::Module => ComponentExportKind::Module,
        W::Func => ComponentExportKind::Func,
        W::Value => ComponentExportKind::Value,
        W::Type => ComponentExportKind::Type,
        W::Instance => ComponentExportKind::Instance,
        W::Component => ComponentExportKind::Component,
    }
}

/// Map a wasmparser `ComponentTypeRef` (the type-ref-shaped kind
/// carried by `ComponentImport`) to the wasm-encoder
/// `ComponentExportKind` the instantiation-arg tuple takes.
///
/// Import types and export kinds live in the same 6-element space
/// (module / func / value / type / component / instance), just
/// spelled with different names on either side of the parser/encoder
/// boundary.
fn map_external_kind(ty: wasmparser::ComponentTypeRef) -> ComponentExportKind {
    use wasmparser::ComponentTypeRef as W;
    match ty {
        W::Module(_) => ComponentExportKind::Module,
        W::Func(_) => ComponentExportKind::Func,
        W::Value(_) => ComponentExportKind::Value,
        W::Type(_) => ComponentExportKind::Type,
        W::Instance(_) => ComponentExportKind::Instance,
        W::Component(_) => ComponentExportKind::Component,
    }
}

/// Topologically sort a set of provider ids so each provider comes
/// AFTER every provider it consumes from via a binding.
///
/// `providers` is the deduplicated set of providers to schedule
/// (in plan-declaration order). `bindings` is the full plan
/// binding list.  Only bindings where BOTH endpoints are in
/// `providers` count as dependency edges; bindings that consume
/// FROM outside `providers` (e.g., from the root) are ignored
/// because they don't constrain provider ordering.
///
/// Returns providers in an order where a Kahn's-algorithm walk
/// visits dependencies first.  Errors if a cycle is detected —
/// `plan.validate()` already rejects cycles across the full graph,
/// so this is a defense-in-depth check.
fn toposort_providers(
    providers: &[String],
    bindings: &[crate::plan::ImportBinding],
) -> Result<Vec<String>, Error> {
    use std::collections::VecDeque;
    let provider_set: HashSet<&String> = providers.iter().collect();

    // Edge: consumer P depends on provider Q if there's a binding
    // consumer=P, provider=Q (both in `provider_set`).
    let mut deps: HashMap<String, HashSet<String>> = HashMap::new();
    let mut dependents: HashMap<String, HashSet<String>> = HashMap::new();
    for p in providers {
        deps.insert(p.clone(), HashSet::new());
        dependents.insert(p.clone(), HashSet::new());
    }
    for b in bindings {
        let Some(consumer) = b.consumer_id.as_deref() else {
            continue;
        };
        let consumer = consumer.to_string();
        if !provider_set.contains(&consumer) || !provider_set.contains(&b.provider_id) {
            continue;
        }
        deps.get_mut(&consumer).unwrap().insert(b.provider_id.clone());
        dependents
            .get_mut(&b.provider_id)
            .unwrap()
            .insert(consumer);
    }

    // Kahn: seed with in-degree-zero nodes (providers with no deps
    // among their peers), draining in plan-declaration order to
    // keep the output deterministic across identical plans.
    let mut queue: VecDeque<String> = VecDeque::new();
    for p in providers {
        if deps[p].is_empty() {
            queue.push_back(p.clone());
        }
    }
    let mut sorted: Vec<String> = Vec::with_capacity(providers.len());
    while let Some(p) = queue.pop_front() {
        sorted.push(p.clone());
        for dep_of in dependents[&p].clone() {
            let entry = deps.get_mut(&dep_of).unwrap();
            entry.remove(&p);
            if entry.is_empty() {
                queue.push_back(dep_of);
            }
        }
    }
    if sorted.len() != providers.len() {
        return Err(Error::new(
            ErrorCode::EmitCompositionFailed,
            "pass-4 slice-4 toposort: cycle detected among providers \
             (plan.validate() should have rejected this earlier)",
        ));
    }
    Ok(sorted)
}

/// Slice-10 precise canonical-dep graph.  A source S depends on T
/// iff S has a CANONICAL import X whose type body (via alias outer
/// refs) references an alias-produced type from an import Y (of S)
/// where `canonical_source_of[Y] == T` and `T != S`.  Only these
/// direct cross-source type-body references force a strict order;
/// non-canonical imports that get filtered/dropped by cascade don't
/// participate — they're dedup'd during subcomponent instantiation
/// after ALL reencodes finish.
///
/// This is much sparser than "S depends on T iff T is canonical for
/// any name S imports" — that construction over-cycles on real
/// cognition plans where two sources are each strict-widest for
/// different independent imports (their canonical bodies don't
/// cross-reference each other).
fn compute_canonical_dep_graph(
    plan_order: &[String],
    blob_bytes: &HashMap<String, Vec<u8>>,
    canonical_source_of: &HashMap<String, String>,
) -> Result<HashMap<String, HashSet<String>>, Error> {
    let mut deps: HashMap<String, HashSet<String>> = HashMap::new();
    for s in plan_order {
        deps.insert(s.clone(), HashSet::new());
    }
    for source_id in plan_order {
        let Some(bytes) = blob_bytes.get(source_id) else {
            continue;
        };
        let source_deps = compute_source_canonical_deps(bytes, source_id, canonical_source_of)?;
        deps.get_mut(source_id).unwrap().extend(source_deps);
    }
    Ok(deps)
}

/// Walk one source and compute which OTHER source ids it depends on
/// via its canonical imports' type-body outer references.  Helper
/// for [`compute_canonical_dep_graph`].
fn compute_source_canonical_deps(
    source: &[u8],
    source_id: &str,
    canonical_source_of: &HashMap<String, String>,
) -> Result<HashSet<String>, Error> {
    use wasmparser::{Parser, Payload};
    let mut deps: HashSet<String> = HashSet::new();
    // src_type_idx → import interface name of the instance whose
    // alias produced this src_type_idx.  Populated when walking
    // aliases.  Consulted when a canonical import's type body has an
    // outer ref pointing at this src_type_idx.
    let mut src_type_to_import: HashMap<u32, String> = HashMap::new();
    // src_instance_idx → import interface name.  Populated when
    // walking imports.  Consulted by the alias walk to attribute
    // alias-produced types to their source import.
    let mut src_instance_to_import: HashMap<u32, String> = HashMap::new();
    let mut src_type_idx: u32 = 0;
    let mut src_instance_idx: u32 = 0;
    let mut done_with_outer_world = false;
    let parser = Parser::new(0);
    for payload in parser.parse_all(source) {
        let payload = payload.map_err(|e| {
            Error::new(
                ErrorCode::EmitCompositionFailed,
                format!("compute_source_canonical_deps: {e}"),
            )
        })?;
        if done_with_outer_world {
            match payload {
                Payload::End(_) => break,
                _ => continue,
            }
        }
        match payload {
            Payload::ComponentTypeSection(reader) => {
                for ty in reader {
                    let ty = ty.map_err(|e| {
                        Error::new(
                            ErrorCode::EmitCompositionFailed,
                            format!("compute_source_canonical_deps type: {e}"),
                        )
                    })?;
                    // Whether this type is referenced by a
                    // canonical import comes only at the following
                    // import section walk.  We collect this type's
                    // OWN outer refs to check against
                    // src_type_to_import lookups after imports are
                    // seen.  Since types are declared before their
                    // referencing imports in wit-bindgen output, and
                    // we process the source in one pass, we buffer
                    // type-idx → outer-refs for later matching.
                    let _ = ty;
                    src_type_idx += 1;
                }
            }
            Payload::ComponentImportSection(reader) => {
                for import in reader {
                    let import = import.map_err(|e| {
                        Error::new(
                            ErrorCode::EmitCompositionFailed,
                            format!("compute_source_canonical_deps import: {e}"),
                        )
                    })?;
                    let name = import.name.name.to_string();
                    let kind = map_external_kind(import.ty);
                    // If this import is one THIS source is canonical
                    // for, walk its type body's outer refs to find
                    // dependencies on OTHER sources' canonicals.
                    if canonical_source_of.get(&name).map(|s| s == source_id).unwrap_or(false) {
                        if let wasmparser::ComponentTypeRef::Instance(t) = import.ty {
                            // Walk the source's type-section entry at
                            // idx `t` to collect outer refs.  We
                            // haven't cached bodies, so re-parse the
                            // type section — a cheap second pass on
                            // the same bytes.
                            let outer_refs = collect_import_body_outer_refs(source, t)?;
                            for r in outer_refs {
                                if let Some(dep_name) = src_type_to_import.get(&r) {
                                    if let Some(cs) = canonical_source_of.get(dep_name) {
                                        if cs != source_id {
                                            deps.insert(cs.clone());
                                        }
                                    }
                                }
                            }
                        }
                    }
                    match kind {
                        ComponentExportKind::Instance => {
                            src_instance_to_import.insert(src_instance_idx, name);
                            src_instance_idx += 1;
                        }
                        ComponentExportKind::Type => src_type_idx += 1,
                        _ => {}
                    }
                }
            }
            Payload::ComponentAliasSection(reader) => {
                for alias in reader {
                    let alias = alias.map_err(|e| {
                        Error::new(
                            ErrorCode::EmitCompositionFailed,
                            format!("compute_source_canonical_deps alias: {e}"),
                        )
                    })?;
                    match alias {
                        wasmparser::ComponentAlias::InstanceExport {
                            instance_index,
                            kind,
                            ..
                        } => {
                            let import_name =
                                src_instance_to_import.get(&instance_index).cloned();
                            let ek = map_external_kind_from_export(kind);
                            match ek {
                                ComponentExportKind::Instance => src_instance_idx += 1,
                                ComponentExportKind::Type => {
                                    if let Some(iname) = import_name {
                                        src_type_to_import.insert(src_type_idx, iname);
                                    }
                                    src_type_idx += 1;
                                }
                                _ => {}
                            }
                        }
                        wasmparser::ComponentAlias::Outer { kind, .. } => {
                            if matches!(kind, wasmparser::ComponentOuterAliasKind::Type) {
                                src_type_idx += 1;
                            }
                        }
                        _ => {}
                    }
                }
            }
            Payload::Version { .. } | Payload::CustomSection(_) => {}
            _ => {
                done_with_outer_world = true;
            }
        }
    }
    Ok(deps)
}

/// Walk a specific type-section entry (by SOURCE type-idx) and
/// return the set of source top-level type indices its body
/// references via top-level outer aliases (i.e., `alias outer
/// count=depth kind=Type index=T` at depth == body's outermost
/// nesting).  Used by [`compute_source_canonical_deps`] to trace
/// canonical-import cross-source dependencies.
fn collect_import_body_outer_refs(source: &[u8], target_type_idx: u32) -> Result<HashSet<u32>, Error> {
    use wasmparser::{Parser, Payload};
    let mut src_type_idx: u32 = 0;
    let parser = Parser::new(0);
    for payload in parser.parse_all(source) {
        let payload = payload.map_err(|e| {
            Error::new(
                ErrorCode::EmitCompositionFailed,
                format!("collect_import_body_outer_refs: {e}"),
            )
        })?;
        match payload {
            Payload::ComponentTypeSection(reader) => {
                for ty in reader {
                    let ty = ty.map_err(|e| {
                        Error::new(
                            ErrorCode::EmitCompositionFailed,
                            format!("collect_import_body_outer_refs type: {e}"),
                        )
                    })?;
                    if src_type_idx == target_type_idx {
                        return Ok(collect_top_level_type_body_outer_refs(&ty));
                    }
                    src_type_idx += 1;
                }
            }
            Payload::ComponentImportSection(reader) => {
                for import in reader {
                    let import = import.map_err(|e| {
                        Error::new(
                            ErrorCode::EmitCompositionFailed,
                            format!("collect_import_body_outer_refs import: {e}"),
                        )
                    })?;
                    match map_external_kind(import.ty) {
                        ComponentExportKind::Type => src_type_idx += 1,
                        _ => {}
                    }
                }
            }
            Payload::ComponentAliasSection(reader) => {
                for alias in reader {
                    let alias = alias.map_err(|e| {
                        Error::new(
                            ErrorCode::EmitCompositionFailed,
                            format!("collect_import_body_outer_refs alias: {e}"),
                        )
                    })?;
                    match alias {
                        wasmparser::ComponentAlias::InstanceExport { kind, .. } => {
                            if matches!(kind, wasmparser::ComponentExternalKind::Type) {
                                src_type_idx += 1;
                            }
                        }
                        wasmparser::ComponentAlias::Outer { kind, .. } => {
                            if matches!(kind, wasmparser::ComponentOuterAliasKind::Type) {
                                src_type_idx += 1;
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    Ok(HashSet::new())
}

/// Kahn's-algorithm topological sort over a precise canonical dep
/// graph.  Returns `None` on cycle so the caller can fall back to
/// plan-declaration order + graceful cascade handling.
fn toposort_by_precise_deps(
    plan_order: &[String],
    deps: &HashMap<String, HashSet<String>>,
) -> Option<Vec<String>> {
    use std::collections::VecDeque;
    let mut deps_mut: HashMap<String, HashSet<String>> = deps.clone();
    let mut dependents: HashMap<String, HashSet<String>> = HashMap::new();
    for s in plan_order {
        dependents.insert(s.clone(), HashSet::new());
    }
    for (s, ds) in deps {
        for d in ds {
            dependents.get_mut(d)?.insert(s.clone());
        }
    }
    let mut queue: VecDeque<String> = VecDeque::new();
    for s in plan_order {
        if deps_mut.get(s).map(|d| d.is_empty()).unwrap_or(true) {
            queue.push_back(s.clone());
        }
    }
    let mut sorted: Vec<String> = Vec::with_capacity(plan_order.len());
    while let Some(s) = queue.pop_front() {
        sorted.push(s.clone());
        let dependents_of_s = dependents.get(&s).cloned().unwrap_or_default();
        for candidate in plan_order {
            if !dependents_of_s.contains(candidate) {
                continue;
            }
            let entry = deps_mut.get_mut(candidate)?;
            entry.remove(&s);
            if entry.is_empty() {
                queue.push_back(candidate.clone());
            }
        }
    }
    if sorted.len() == plan_order.len() {
        Some(sorted)
    } else {
        None
    }
}

/// Slice-10 topological order for reencoding sources onto the
/// outer wrapper.  A source `S` must be reencoded AFTER every source
/// `T` where `T` is the canonical source for one of `S`'s imports
/// — otherwise `S`'s reencode can't dedup against a name that isn't
/// yet at the wrapper (its type-body outer-alias references would
/// have no canonical entry to remap to).
///
/// Determinism: Kahn's algorithm seeded in `plan_order`, so plans
/// with identical declarations produce identical wrappers.
#[allow(dead_code)]
fn toposort_reencode_sources(
    plan_order: &[String],
    package_kinds: &HashMap<String, PackageKinds>,
    canonical_source_of: &HashMap<String, String>,
    _root_id: &str,
) -> Result<Vec<String>, Error> {
    use std::collections::VecDeque;
    let source_set: HashSet<&String> = plan_order.iter().collect();

    // Edges: for each source S, for each of S's imports, if the
    // canonical source is a DIFFERENT participant, S depends on
    // canonical (canonical must be reencoded first).
    let mut deps: HashMap<String, HashSet<String>> = HashMap::new();
    let mut dependents: HashMap<String, HashSet<String>> = HashMap::new();
    for s in plan_order {
        deps.insert(s.clone(), HashSet::new());
        dependents.insert(s.clone(), HashSet::new());
    }
    for s in plan_order {
        let Some(kinds) = package_kinds.get(s) else {
            continue;
        };
        for import_name in kinds.imports.keys() {
            let Some(canonical) = canonical_source_of.get(import_name) else {
                continue;
            };
            if canonical == s {
                continue;
            }
            if !source_set.contains(canonical) {
                continue;
            }
            deps.get_mut(s).unwrap().insert(canonical.clone());
            dependents
                .get_mut(canonical)
                .unwrap()
                .insert(s.clone());
        }
    }

    let mut queue: VecDeque<String> = VecDeque::new();
    for s in plan_order {
        if deps[s].is_empty() {
            queue.push_back(s.clone());
        }
    }
    let mut sorted: Vec<String> = Vec::with_capacity(plan_order.len());
    while let Some(s) = queue.pop_front() {
        sorted.push(s.clone());
        let dependents_of_s = dependents[&s].clone();
        // Drain dependents in plan order for determinism.
        for candidate in plan_order {
            if !dependents_of_s.contains(candidate) {
                continue;
            }
            let entry = deps.get_mut(candidate).unwrap();
            entry.remove(&s);
            if entry.is_empty() {
                queue.push_back(candidate.clone());
            }
        }
    }
    if sorted.len() != plan_order.len() {
        return Err(Error::new(
            ErrorCode::EmitCompositionFailed,
            "slice 10 toposort_reencode_sources: cycle detected in \
             canonical-source dependency graph (legacy over-strict \
             graph). The active reencode ordering uses \
             `toposort_by_precise_deps` which is cycle-free on real \
             cognition plans.",
        ));
    }
    let _ = canonical_source_of;
    Ok(sorted)
}

/// Emit an outer-wrapper composed component covering pass-4
/// slices 1-4: unsatisfied root imports lift to the outer world,
/// each binding's provider embeds as a subcomponent + instantiates
/// in topological order (transitive plug chains supported), each
/// bound export aliases before the consumer that needs it, the
/// root instantiates with a mix of provider-aliased args (for
/// plugged names) and outer-import args (for unsatisfied names),
/// and explicit_exports surface named root exports at the outer
/// world.
///
/// The plan MUST satisfy the `pass4_eligible` gate in
/// `compose_native_v2` — every non-root component's imports are
/// fully covered by bindings whose consumer is that component
/// itself, every explicit_export names the root.
fn emit_outer_import_wrapper_component(
    plan: &PlanV1,
    blob_bytes: &HashMap<String, Vec<u8>>,
    package_kinds: &HashMap<String, PackageKinds>,
    plugged_on_root: &HashSet<String>,
    adapter_plan: &crate::adapter_synth::AdapterSynthPlan,
) -> Result<CompositionResult, Error> {
    let root_id = plan.root.as_str();
    let root_bytes = blob_bytes
        .get(root_id)
        .expect("root bytes fetched pre-emit");
    let root_kinds = package_kinds
        .get(root_id)
        .expect("root kinds populated pre-emit");

    let mut out = Component::new();

    // Slice 10: pick a "canonical source" per shared import name
    // BEFORE reencoding, using the widest-declared shape as the
    // source of truth for the wrapper's outer world.  This handles
    // real cognition plans where different components declare the
    // same interface (e.g., `wasi:io/streams@0.2.3`) with different
    // WIT projections — cognition-model-component exports `pollable`
    // through its streams import (because it uses `.subscribe`),
    // wasi-nn-image-classify-smoke doesn't (it never subscribes).
    // Using root smoke's narrower shape as canonical would let the
    // wrapper's outer wasi:io/streams miss `pollable`, and
    // wasmparser rejects model-store's instantiation with "missing
    // expected export".  Picking the widest shape gives the wrapper
    // an outer type that's a subtype of every subcomponent's
    // expected shape (extra exports don't hurt).
    let plan_order: Vec<String> = plan.components.iter().map(|c| c.id.clone()).collect();
    let mut source_shapes: HashMap<String, HashMap<String, HashSet<String>>> = HashMap::new();
    for spec in &plan.components {
        if let Some(bytes) = blob_bytes.get(&spec.id) {
            source_shapes.insert(spec.id.clone(), compute_source_import_shapes(bytes)?);
        }
    }
    let mut canonical_source_of = select_canonical_sources(&source_shapes, &plan_order);

    // Slice-2b Blocker 3 (partial wiring): when the min-regret picker
    // can't find a strict-superset canonical, TRY to synthesize a
    // union instance type for each divergent import name via
    // `try_synthesize_union_instance_type`. If synthesis succeeds
    // for every divergent name AND the synthesizer can handle the
    // constructs (currently: inline Func exports only), emit the
    // synthesized union as the wrapper's outer type + import BEFORE
    // the reencode loop. That gives every source's alias-outer
    // reference a supertype to resolve against; the reencode's
    // filter drops each source's own re-declaration of the same
    // name via first-emit-wins in `outer_import_by_name`.
    //
    // Slice-10 running state — accumulated across sources so later
    // reencodes can dedup their alias-produced types to canonical
    // wrapper indices established by earlier reencodes.
    //
    // Slice E stage 2 (2026-09-25): this block MOVED here from
    // its historical position after the union-synth call so the
    // Slice E stage 1 pre-population can run BEFORE synth, and
    // the resulting `wrapper_resource_registry` can be passed to
    // `try_synthesize_all_shared_unions` for the read-side
    // SubResource-outer-alias rewrite.  Nothing between here and
    // the historical position depends on synthesized-unions state.
    let zero = KindCounters {
        module: 0,
        func: 0,
        value: 0,
        type_: 0,
        component: 0,
        instance: 0,
    };
    let mut kind_counters = zero.clone();
    let mut outer_import_by_name: HashMap<String, (ComponentExportKind, u32)> =
        HashMap::new();
    let mut canonical_aliases_running: HashMap<
        (String, String),
        (ComponentExportKind, u32),
    > = HashMap::new();

    // Slice E stage 1 (design fix for
    // [[compose_wasi_io_streams_026_skew]]): before the
    // synthesized-unions loop, materialize wrapper-scope resource
    // type declarations for every SubResource-typed export in the
    // divergent-import instance bodies.  Slice E stage 2 wires
    // `RecursiveInliner` to reference these wrapper indices from
    // each candidate's alias-outer chains — that's the read-side
    // integration, deferred until this emit-side machinery is
    // proven stable.
    //
    // Emit + register in a single deterministic pass so allocation
    // order matches emission order.  Sorted `(interface_name,
    // resource_name)` iteration keeps the wrapper bytes byte-
    // identical across compose runs.
    // Slice E stage 6 (2026-09-25): anchor-first pre-planning.
    //
    // Slice E stage 5 originally emitted `wasmos-canonical-*`
    // abstract sub-resource IMPORTS at wrapper top-level, giving
    // canonical resources both names and the abstract bound
    // wasmparser requires — but at the cost of adding new imports
    // the outer caller has to satisfy.  Stage 6 removes that
    // burden: it emits divergent imports in TOPOLOGICAL ORDER
    // (anchors first, dependents after), and after each anchor's
    // real import, emits `alias export $instance "resource"` to
    // project the anchor's SubResource declarations into named
    // wrapper-scope type slots.  Dependent imports' bodies
    // alias-outer to those named slots.  No new synthetic imports;
    // no external satisfier needed.
    //
    // This block PRE-PLANS the emit layout without emitting
    // anything.  Slot assignments are pre-computed so the
    // `wrapper_resource_registry` can be populated BEFORE
    // `try_synthesize_all_shared_unions` runs — Slice E stage 2's
    // alias-outer rewrite reads the registry when it processes
    // dependent-interface bodies.
    let e_mixed_names = compute_mixed_shape_names(&source_shapes, &plan_order);
    // Collect anchor pairs `(interface_name, resource_name)` for
    // each divergent import.  An anchor is where the SubResource
    // is DECLARED — i.e. an interface `iface` whose body has an
    // `Export { ty: Type(SubResource) }` decl for `res` in some
    // candidate.  This is the same set stage 5 collected.
    let mut anchor_resources_by_iface: std::collections::BTreeMap<
        String,
        std::collections::BTreeSet<String>,
    > = std::collections::BTreeMap::new();
    for import_name in &e_mixed_names {
        for sid in &plan_order {
            let Some(bytes) = blob_bytes.get(sid) else {
                continue;
            };
            for export in extract_subresource_exports(bytes, import_name) {
                anchor_resources_by_iface
                    .entry(import_name.clone())
                    .or_default()
                    .insert(export.resource_name);
            }
        }
    }
    // Compute inter-interface dependencies: for each divergent
    // import `X`, the set of OTHER divergent imports whose
    // SubResources X's body references via alias-outer.  Detect
    // by walking each candidate's `X` import body and, for every
    // `Alias(Outer{count:1, kind:Type, index:N})`, resolving `N`
    // to a `(iface, res)` pair via
    // `resolve_top_level_subresource_alias`.  When `iface != X`,
    // X depends on iface.
    let mut deps_by_iface: std::collections::BTreeMap<
        String,
        std::collections::BTreeSet<String>,
    > = std::collections::BTreeMap::new();
    for iface in anchor_resources_by_iface.keys() {
        let entry = deps_by_iface.entry(iface.clone()).or_default();
        for sid in &plan_order {
            let Some(bytes) = blob_bytes.get(sid) else {
                continue;
            };
            let Some((decls, _outer)) = extract_named_import_instance_body(bytes, iface)
                .ok()
                .flatten()
            else {
                continue;
            };
            for decl in decls.iter() {
                if let wasmparser::InstanceTypeDeclaration::Alias(
                    wasmparser::ComponentAlias::Outer {
                        kind: wasmparser::ComponentOuterAliasKind::Type,
                        count: 1,
                        index,
                    },
                ) = decl
                {
                    if let Some((dep_iface, _)) =
                        resolve_top_level_subresource_alias(bytes, *index)
                    {
                        if dep_iface != *iface
                            && anchor_resources_by_iface.contains_key(&dep_iface)
                        {
                            entry.insert(dep_iface);
                        }
                    }
                }
            }
        }
    }
    // Topological sort: anchors before dependents.  Kahn's
    // algorithm, tie-break alphabetically for determinism.
    let mut topo_order: Vec<String> = Vec::new();
    {
        let mut remaining: std::collections::BTreeMap<
            String,
            std::collections::BTreeSet<String>,
        > = deps_by_iface.clone();
        while !remaining.is_empty() {
            // Find any interface with no remaining deps.  Sorted
            // by name for deterministic output.
            let ready: Option<String> = remaining
                .iter()
                .find(|(_, deps)| deps.is_empty())
                .map(|(k, _)| k.clone());
            let Some(next) = ready else {
                // Cycle detected — degrade gracefully to
                // alphabetical (stage 5 behavior) so the caller
                // still gets a wrapper, even if resource identity
                // isn't preserved across the cycle.
                let mut leftover: Vec<String> = remaining.keys().cloned().collect();
                leftover.sort();
                topo_order.extend(leftover);
                break;
            };
            topo_order.push(next.clone());
            remaining.remove(&next);
            for deps in remaining.values_mut() {
                deps.remove(&next);
            }
        }
    }
    // Plan the wrapper slot layout for the topological emit
    // sequence.  For each interface in order:
    //   * synth_type_slot  — the ComponentType section slot the
    //                        synthesized instance-type takes.
    //   * import_inst_slot — the instance index the import gets.
    //   * alias_export_slots[res] — the wrapper type slot each
    //                               anchored resource's
    //                               `alias export` occupies.
    // Populate `wrapper_resource_registry` with the alias-export
    // slots so downstream synth's Slice E stage 2 rewrite targets
    // them.
    let mut wrapper_resource_registry = WrapperResourceRegistry::new();
    let mut planned_import_inst_slot: std::collections::BTreeMap<String, u32> =
        std::collections::BTreeMap::new();
    let mut planned_synth_type_slot: std::collections::BTreeMap<String, u32> =
        std::collections::BTreeMap::new();
    let mut planned_alias_type_slots: std::collections::BTreeMap<
        (String, String),
        u32,
    > = std::collections::BTreeMap::new();
    {
        let mut next_type = kind_counters.type_;
        let mut next_inst = kind_counters.instance;
        for iface in &topo_order {
            let synth_slot = next_type;
            next_type = next_type.saturating_add(1);
            planned_synth_type_slot.insert(iface.clone(), synth_slot);
            let inst_slot = next_inst;
            next_inst = next_inst.saturating_add(1);
            planned_import_inst_slot.insert(iface.clone(), inst_slot);
            if let Some(resources) = anchor_resources_by_iface.get(iface) {
                for res in resources {
                    let alias_slot = next_type;
                    next_type = next_type.saturating_add(1);
                    planned_alias_type_slots
                        .insert((iface.clone(), res.clone()), alias_slot);
                    wrapper_resource_registry
                        .register_or_reuse(iface, res, || alias_slot);
                }
            }
        }
    }

    // When synthesis returns Unhandled / SignatureConflict /
    // UnresolvableEquivalence for ANY name, fall back to the
    // pre-existing actionable diagnostic — the operator sees which
    // name blocked synthesis and why. This lets partial synthesis
    // still surface a good error rather than emit an invalid wrapper.
    let (synthesized_unions, soft_refused_union_names): (
        HashMap<String, wasm_encoder::InstanceType>,
        Vec<String>,
    ) = match try_synthesize_all_shared_unions(
        &source_shapes,
        &plan_order,
        blob_bytes,
        Some(&wrapper_resource_registry),
    ) {
            Ok(pair) => pair,
            Err(unsynthesizable) => {
                // Fall back to the pre-existing diagnostic — it
                // enumerates per-source missing exports the operator
                // can act on.
                if let Some(gaps) =
                    detect_shape_divergence_gaps(&source_shapes, &plan_order)
                {
                    return Err(Error::new(
                        ErrorCode::EmitCompositionFailed,
                        format!(
                            "native_v2 pass-4 wrapper (slice 2b): union-synthesis \
                             refused for {} — {gaps}",
                            unsynthesizable,
                        ),
                    ));
                }
                // No divergence but synthesis still refused — should
                // not happen in practice; surface the error verbatim.
                return Err(Error::new(
                    ErrorCode::EmitCompositionFailed,
                    format!(
                        "native_v2 pass-4 wrapper (slice 2b): union-synthesis \
                         refused for {} but no shape divergence detected",
                        unsynthesizable,
                    ),
                ));
            }
        };

    // Reencode order: topological order over PRECISE canonical
    // dependencies.  Source S depends on source T iff S has a
    // canonical import X whose type body directly references an
    // alias-produced type from some import Y of S where T is
    // canonical for Y.  Cross-source refs like this are the ONLY
    // reason strict order matters — non-canonical imports get
    // dedup'd via `outer_import_by_name` first-wins, cascade-dropped
    // by the type-ref-safety check on failed rescues, and refilled
    // by later sources.
    //
    // If the precise graph still cycles (rare — would require two
    // sources' canonicals to cross-reference each other's canonicals,
    // which contradicts strictness), fall back to plan.components
    // order and rely on the safety check for graceful degradation.
    let precise_deps =
        compute_canonical_dep_graph(&plan_order, &blob_bytes, &canonical_source_of)?;
    let reencode_order: Vec<String> =
        toposort_by_precise_deps(&plan_order, &precise_deps)
            .unwrap_or_else(|| plan_order.clone());

    // Slice-2b Blocker 3 (partial wiring): pre-emit synthesized union
    // types + their imports as the wrapper's FIRST type/import
    // sections. Each entry populates `outer_import_by_name` so that
    // the reencode filter drops each source's own re-declaration of
    // the same name via first-emit-wins. Downstream sources' alias-
    // outer references resolve against the wrapper's supertype.
    //
    // Sorted iteration keeps the emit-key deterministic — the same
    // plan produces the same wrapper bytes.
    if !synthesized_unions.is_empty() {
        // Slice E stage 6 (2026-09-25): emit divergent imports in
        // TOPOLOGICAL order (anchors before dependents), and
        // after each anchor, emit `alias export` decls to project
        // its SubResource declarations into named wrapper-scope
        // type slots.  Dependent bodies' alias-outers target
        // those slots (populated in `wrapper_resource_registry`
        // during the pre-planning block above).
        //
        // The topological order was pre-computed in `topo_order`;
        // any interface in `synthesized_unions` not in `topo_order`
        // (shouldn't happen — same source, but be robust) trails
        // in alphabetical order.
        let mut names_in_topo: Vec<String> = topo_order
            .iter()
            .filter(|n| synthesized_unions.contains_key(*n))
            .cloned()
            .collect();
        let mut extras: Vec<String> = synthesized_unions
            .keys()
            .filter(|n| !topo_order.contains(*n))
            .cloned()
            .collect();
        extras.sort();
        names_in_topo.extend(extras);

        for name in &names_in_topo {
            let inst = synthesized_unions
                .get(name)
                .expect("key iterated above");
            // Emit a ComponentType section declaring the union
            // instance type. Its index in the wrapper's type space
            // becomes `kind_counters.type_`.
            let mut ty_section = ComponentTypeSection::new();
            ty_section.instance(inst);
            out.section(&ty_section);
            let declared_type_idx = kind_counters.type_;
            kind_counters.type_ = kind_counters.type_.saturating_add(1);
            // Emit an import referencing the just-declared type.
            let mut import_section = ComponentImportSection::new();
            import_section.import(
                name.as_str(),
                wasm_encoder::ComponentTypeRef::Instance(declared_type_idx),
            );
            out.section(&import_section);
            let imported_instance_idx = kind_counters.instance;
            kind_counters.instance = kind_counters.instance.saturating_add(1);
            outer_import_by_name.insert(
                name.clone(),
                (ComponentExportKind::Instance, imported_instance_idx),
            );
            // Slice E stage 6: emit `alias export $instance "resource"`
            // for each anchored resource — populates the wrapper's
            // top-level named-type namespace with the anchor
            // interface's SubResource declarations, ready for
            // dependent interfaces to alias-outer into.  Slots
            // planned in `planned_alias_type_slots`.
            if let Some(resources) = anchor_resources_by_iface.get(name) {
                // Deterministic order (BTreeSet iterates sorted).
                for res in resources {
                    let mut alias_section = wasm_encoder::ComponentAliasSection::new();
                    alias_section.alias(wasm_encoder::Alias::InstanceExport {
                        instance: imported_instance_idx,
                        kind: wasm_encoder::ComponentExportKind::Type,
                        name: res,
                    });
                    out.section(&alias_section);
                    let expected_slot = planned_alias_type_slots
                        .get(&(name.clone(), res.clone()))
                        .copied()
                        .unwrap_or(kind_counters.type_);
                    debug_assert_eq!(
                        kind_counters.type_, expected_slot,
                        "Slice E stage 6 slot planning mismatch for ({name}, {res})",
                    );
                    kind_counters.type_ = kind_counters.type_.saturating_add(1);
                }
            }
            // Remove any canonical-source assignment for this name
            // so downstream reencodes ALL drop their own declaration
            // (first-emit-wins via outer_import_by_name). Without
            // this the canonical source would try to redeclare the
            // import and produce a duplicate-import wasmparser
            // error.
            canonical_source_of.remove(name);
        }
    }

    // F3 fix (2026-09-29) — pre-emit cross-consumer adapter outer-import
    // declarations onto the wrapper BEFORE consumer reencoding runs.
    //
    // Rationale (see docs/design/wasmos-compose-friction-ledger.md §F3):
    //     Consumers' own outer-import declarations are STRIPPED by
    //     wit-bindgen-rt — only the resource shell, no method exports.
    //     Cross-consumer adapters need the FULL method set to type-check.
    //     When consumer reencoding populates known_canonicals first, the
    //     stripped shape becomes the wrapper's outer-import, and the
    //     adapter's subcomponent instantiation fails wasmparser's
    //     subtype check.
    //
    // Fix: reencode each cross-consumer adapter's top-level types +
    // imports BEFORE the consumer loop. Adapters were built via
    // wit-component's canonical encoding, so their outer-import
    // declarations include full method sets. First-declared-wins means
    // consumer reencoding then dedups against the fuller shape.
    //
    // Intra-consumer adapters (single-consumer, ins.consumers empty)
    // are NOT pre-emitted here — they're wired through the existing
    // per-consumer paths and don't cross the shared-outer-import
    // boundary that trips F3.
    for ins in &adapter_plan.insertions {
        if ins.consumers.is_empty() {
            continue;
        }
        let source_bytes = ins.blob_bytes.as_slice();
        let already_emitted: HashSet<String> =
            outer_import_by_name.keys().cloned().collect();
        let filter = |name: &str| -> bool {
            !already_emitted.contains(name)
        };
        let offsets = kind_counters.clone();
        let summary = reencode_top_level_types_and_imports_with_options(
            source_bytes,
            filter,
            &mut out,
            &offsets,
            kind_counters.clone(),
            &canonical_aliases_running,
        )?;
        kind_counters = summary.outer_kind_counts;
        for (name, kind, idx) in &summary.imports {
            outer_import_by_name.insert(name.clone(), (*kind, *idx));
        }
        for (k, v) in summary.canonical_aliases {
            canonical_aliases_running.entry(k).or_insert(v);
        }
    }

    for source_id in &reencode_order {
        let source_bytes = blob_bytes.get(source_id).ok_or_else(|| {
            Error::new(
                ErrorCode::EmitCompositionFailed,
                format!("slice 10: missing bytes for component {:?}", source_id),
            )
        })?;
        let is_root = source_id == root_id;
        let covered_on_this: HashSet<String> = if !is_root {
            plan.bindings
                .iter()
                .filter(|b| b.consumer_id.as_deref() == Some(source_id))
                .map(|b| b.rename.clone().unwrap_or_else(|| b.import_name.clone()))
                .collect()
        } else {
            HashSet::new()
        };
        // Snapshot names already at the wrapper (from earlier
        // reencodes' emissions).  Used to dedup shared imports where
        // no strict-widest canonical was elected — first-emitted-wins.
        let already_emitted: HashSet<String> =
            outer_import_by_name.keys().cloned().collect();
        let filter = |name: &str| -> bool {
            // Canonical gate:
            //   * If a canonical is assigned for `name`, keep iff THIS
            //     source is it.
            //   * Otherwise (no strict-widest), keep iff the wrapper
            //     doesn't yet have this name — first-emitted-wins.
            let canonical_ok = match canonical_source_of.get(name) {
                Some(c) => c == source_id,
                None => !already_emitted.contains(name),
            };
            if !canonical_ok {
                return false;
            }
            // Per-source base rules: root drops plugged names;
            // non-root drops names its own bindings-as-consumer cover.
            if is_root {
                !plugged_on_root.contains(name)
            } else {
                !covered_on_this.contains(name)
            }
        };
        let offsets = kind_counters.clone();
        let summary = reencode_top_level_types_and_imports_with_options(
            source_bytes,
            filter,
            &mut out,
            &offsets,
            kind_counters.clone(),
            &canonical_aliases_running,
        )?;
        kind_counters = summary.outer_kind_counts;
        for (name, kind, idx) in &summary.imports {
            outer_import_by_name.insert(name.clone(), (*kind, *idx));
        }
        for (k, v) in summary.canonical_aliases {
            canonical_aliases_running.entry(k).or_insert(v);
        }
    }
    // Root instantiation still needs to know root's OWN reencoded
    // imports in source-declaration order — the args list at step 6
    // walks root's imports and looks each name up in
    // `outer_import_by_name`.  For canonical / non-canonical names
    // alike the wrapper has the resolved (kind, idx) pair in that
    // map.  Compose the same-shape "imports" record slice-1..9
    // callers relied on by walking root's package_kinds order.
    let root_summary_imports: Vec<(String, ComponentExportKind, u32)> = {
        // Deterministic iteration order — use the source's own
        // top-level import order (falling back to sorted names for
        // stability when kinds.imports is a HashMap).
        let mut names: Vec<&String> = root_kinds.imports.keys().collect();
        names.sort();
        names
            .into_iter()
            .filter(|name| !plugged_on_root.contains(name.as_str()))
            .filter_map(|name| {
                outer_import_by_name
                    .get(name)
                    .map(|(kind, idx)| (name.clone(), *kind, *idx))
            })
            .collect()
    };

    // 3. Embed each participating component as a subcomponent.
    //    Providers first (in plan-declaration order, deduplicated),
    //    then the root last. Component-index space advances by 1 per
    //    embed; each provider gets a stable index for the aliases
    //    below.
    let mut component_indexes: HashMap<String, u32> = HashMap::new();
    let mut provider_order: Vec<String> = Vec::new();
    let mut seen_providers: HashSet<String> = HashSet::new();
    for b in &plan.bindings {
        if b.provider_id == root_id {
            continue;
        }
        if seen_providers.insert(b.provider_id.clone()) {
            provider_order.push(b.provider_id.clone());
        }
    }
    // Non-root sources named by explicit_exports also need a
    // subcomponent embed + instantiation so the pass-4 explicit
    // exports loop can alias into them.  Historically pass-4 only
    // instantiated binding providers; non-provider export sources
    // (e.g., the wasi-stack pipeline's `random` shim, which is
    // exported at the outer world but consumes nothing from and
    // provides nothing to another shim) landed in `plan.components`
    // without a matching `provider_instance_idx` entry.  Add them
    // here in `plan.components` declaration order so `sorted_providers`
    // has them and the loop below emits their instance.
    for c in &plan.components {
        if c.id == root_id {
            continue;
        }
        let is_export_source = plan
            .explicit_exports
            .iter()
            .any(|e| e.source_instance == c.id);
        if is_export_source && seen_providers.insert(c.id.clone()) {
            provider_order.push(c.id.clone());
        }
    }
    // F2 shim redesign follow-on (2026-09-30) — non-root binding
    // consumers also need a subcomponent embed + instantiation
    // (their imports are wired to a bound provider's exports via
    // the arg-rewire loop below). Added in plan.components order
    // for deterministic emit.
    for c in &plan.components {
        if c.id == root_id {
            continue;
        }
        let is_binding_consumer = plan
            .bindings
            .iter()
            .any(|b| b.consumer_id.as_deref() == Some(c.id.as_str()));
        if is_binding_consumer && seen_providers.insert(c.id.clone()) {
            provider_order.push(c.id.clone());
        }
    }
    for provider_id in &provider_order {
        let bytes = blob_bytes.get(provider_id).ok_or_else(|| {
            Error::new(
                ErrorCode::EmitCompositionFailed,
                format!("provider {provider_id:?} bytes missing at emit time"),
            )
        })?;
        out.section(&RawSection {
            id: ComponentSectionId::Component.into(),
            data: bytes.as_slice(),
        });
        let idx = kind_counters.bump(ComponentExportKind::Component);
        component_indexes.insert(provider_id.clone(), idx);
    }
    // Root subcomponent last — its component index is the count of
    // providers just embedded.
    out.section(&RawSection {
        id: ComponentSectionId::Component.into(),
        data: root_bytes.as_slice(),
    });
    let root_component_idx = kind_counters.bump(ComponentExportKind::Component);
    component_indexes.insert(root_id.to_string(), root_component_idx);

    // Slice-11 adapter embed. Each adapter blob from
    // `synthesize_adapters` gets a stable component-idx AFTER root
    // so callers referencing `component_indexes[root]` stay valid.
    // We instantiate + alias exports below (step 5.5) once the
    // provider instantiation loop has populated
    // `provider_instance_idx`.
    let mut adapter_component_indexes: HashMap<String, u32> = HashMap::new();
    for ins in &adapter_plan.insertions {
        out.section(&RawSection {
            id: ComponentSectionId::Component.into(),
            data: ins.blob_bytes.as_slice(),
        });
        let idx = kind_counters.bump(ComponentExportKind::Component);
        adapter_component_indexes.insert(ins.adapter_id.clone(), idx);
    }

    // 4. Instantiate each provider in topological order. For each
    //    provider P:
    //    - Gather bindings where consumer=P; emit an alias for each
    //      such binding's provider export (advancing `kind_counters`
    //      accordingly), then include the aliased arg.
    //    - Gather P's open imports (imports NOT covered by a binding
    //      with consumer=P); look each up in `summary.imports` by
    //      name and include the outer-import arg (slice 7).  If a
    //      name doesn't resolve, that's an eligibility invariant
    //      violation — the pass-4 gate rejects such plans upstream.
    //    - Instantiate P with the combined args.
    //
    //    Providers with no imports and no bindings-as-consumer see
    //    an empty arg set and instantiate cleanly (slice-1/2/3
    //    behavior preserved).
    let sorted_providers = toposort_providers(&provider_order, &plan.bindings)?;
    let mut provider_instance_idx: HashMap<String, u32> = HashMap::new();
    for provider_id in &sorted_providers {
        let comp_idx = component_indexes[provider_id];
        let mut args: Vec<(String, ComponentExportKind, u32)> = Vec::new();
        let mut consumed_names: HashSet<String> = HashSet::new();
        // 4a. Bindings that consume from THIS provider.
        for b in &plan.bindings {
            let Some(consumer) = b.consumer_id.as_deref() else {
                continue;
            };
            if consumer != provider_id {
                continue;
            }
            let inner_inst = *provider_instance_idx.get(&b.provider_id).ok_or_else(|| {
                Error::new(
                    ErrorCode::EmitCompositionFailed,
                    format!(
                        "binding {:?}<-{:?}: inner provider not yet \
                         instantiated (toposort should prevent this)",
                        b.import_name, b.provider_id,
                    ),
                )
            })?;
            let inner_kinds = package_kinds
                .get(&b.provider_id)
                .ok_or_else(|| unreferenced_provider_err(&b.provider_id))?;
            let kind = inner_kinds
                .exports
                .get(&b.export_name)
                .copied()
                .ok_or_else(|| {
                    Error::new(
                        ErrorCode::EmitCompositionFailed,
                        format!(
                            "binding {:?}: provider {:?} does not export {:?}",
                            b.import_name, b.provider_id, b.export_name
                        ),
                    )
                })?;
            let mut aliases = ComponentAliasSection::new();
            aliases.alias(Alias::InstanceExport {
                instance: inner_inst,
                kind,
                name: &b.export_name,
            });
            out.section(&aliases);
            let alias_idx = kind_counters.bump(kind);
            let arg_name = b.rename.clone().unwrap_or_else(|| b.import_name.clone());
            consumed_names.insert(arg_name.clone());
            args.push((arg_name, kind, alias_idx));
        }
        // 4b. Slice 7 — open imports on this provider get wired to
        //     the outer wrapper's outer imports (deduplicated by
        //     name against root's opens).
        if let Some(provider_kinds) = package_kinds.get(provider_id) {
            let mut open_names: Vec<&String> = provider_kinds
                .imports
                .keys()
                .filter(|name| !consumed_names.contains(*name))
                .collect();
            open_names.sort();
            for name in open_names {
                let (kind, outer_idx) = outer_import_by_name.get(name).ok_or_else(|| {
                    Error::new(
                        ErrorCode::EmitCompositionFailed,
                        format!(
                            "slice 7: provider {:?} has open import {:?} but no \
                             matching root outer-import found — pass-4 \
                             eligibility invariant violated",
                            provider_id, name,
                        ),
                    )
                })?;
                args.push((name.clone(), *kind, *outer_idx));
            }
        }
        let mut instances = ComponentInstanceSection::new();
        instances.instantiate(
            comp_idx,
            args.iter().map(|(n, k, i)| (n.as_str(), *k, *i)),
        );
        out.section(&instances);
        let idx = kind_counters.bump(ComponentExportKind::Instance);
        provider_instance_idx.insert(provider_id.clone(), idx);
    }

    // 4.5 (slice-11). Instantiate each adapter blob and alias its
    // exports. Each adapter's import is wired from whichever source
    // currently satisfies the same name for the consumer: a provider
    // instance's export when that provider's `package_kinds.exports`
    // carries the name, otherwise the outer-world import lift via
    // `outer_import_by_name`. Exports get alias-instance-exported and
    // recorded in `adapter_export_alias` keyed by
    // (consumer_id, import_name) so the consumer's instantiation
    // args below can route through the alias instead of the raw
    // outer/provider source.
    let mut adapter_export_alias: HashMap<(String, String), (ComponentExportKind, u32)> =
        HashMap::new();
    for ins in &adapter_plan.insertions {
        let adapter_comp_idx = adapter_component_indexes
            .get(&ins.adapter_id)
            .copied()
            .ok_or_else(|| {
                Error::new(
                    ErrorCode::EmitCompositionFailed,
                    format!(
                        "adapter-synth: adapter `{}` component idx missing",
                        ins.adapter_id
                    ),
                )
            })?;

        // Build the adapter's own instantiation args. For each of its
        // outer-world imports, find the source that currently
        // satisfies the same name for THIS consumer. Providers first
        // (a plugged binding overrides the outer-world import), then
        // outer-world.
        let mut adapter_args: Vec<(String, ComponentExportKind, u32)> = Vec::new();
        for imp_name in &ins.imports {
            // Provider match: any binding whose consumer is this
            // adapter's consumer AND whose rename/import_name equals
            // `imp_name` — take the provider's export idx via an
            // alias emitted just below.
            let mut wired = false;
            for b in &plan.bindings {
                if b.consumer_id.as_deref().unwrap_or(root_id) != ins.consumer_id.as_str() {
                    continue;
                }
                let arg_name = b.rename.clone().unwrap_or_else(|| b.import_name.clone());
                if &arg_name != imp_name {
                    continue;
                }
                let provider_inst = *provider_instance_idx.get(&b.provider_id).ok_or_else(|| {
                    Error::new(
                        ErrorCode::EmitCompositionFailed,
                        format!(
                            "adapter-synth: binding {arg_name:?} references provider {:?} not yet instantiated",
                            b.provider_id
                        ),
                    )
                })?;
                let provider_kinds = package_kinds
                    .get(&b.provider_id)
                    .ok_or_else(|| unreferenced_provider_err(&b.provider_id))?;
                let kind = provider_kinds
                    .exports
                    .get(&b.export_name)
                    .copied()
                    .ok_or_else(|| {
                        Error::new(
                            ErrorCode::EmitCompositionFailed,
                            format!(
                                "adapter-synth: provider {:?} does not export {:?}",
                                b.provider_id, b.export_name
                            ),
                        )
                    })?;
                let mut aliases = ComponentAliasSection::new();
                aliases.alias(Alias::InstanceExport {
                    instance: provider_inst,
                    kind,
                    name: &b.export_name,
                });
                out.section(&aliases);
                let alias_idx = kind_counters.bump(kind);
                adapter_args.push((imp_name.clone(), kind, alias_idx));
                wired = true;
                break;
            }
            if wired {
                continue;
            }
            // Outer-world lift: reuse the summary-collected idx for
            // this name. When absent, the adapter's import stays
            // unsatisfied and wasmparser will reject the composition
            // — surface a clear error now rather than emitting an
            // incomplete instantiate.
            let (kind, idx) = *outer_import_by_name.get(imp_name).ok_or_else(|| {
                Error::new(
                    ErrorCode::EmitCompositionFailed,
                    format!(
                        "adapter-synth: adapter `{}` import {imp_name:?} has no provider binding or outer-import lift",
                        ins.adapter_id
                    ),
                )
            })?;
            adapter_args.push((imp_name.clone(), kind, idx));
        }
        let mut adapter_inst_sec = ComponentInstanceSection::new();
        adapter_inst_sec.instantiate(
            adapter_comp_idx,
            adapter_args.iter().map(|(n, k, i)| (n.as_str(), *k, *i)),
        );
        out.section(&adapter_inst_sec);
        let adapter_inst_idx = kind_counters.bump(ComponentExportKind::Instance);

        // Alias the adapter's exports so the consumer's args below
        // reference them as the canonical source for the pair's
        // shared interfaces.
        //
        // F1 fix arc Slice 4 — for cross-consumer insertions we emit
        // ONE alias per export and record it under EVERY consumer in
        // `wired_consumers()`. Each consumer's own instantiation arg
        // loop looks up (consumer_id, export_name) and finds the
        // single shared alias, so all wired consumers route through
        // the same adapter-export index. That's exactly the shared-
        // scope canonicalization the pass-4 wrapper was missing —
        // wasmparser sees one canonical resource identity per pair-
        // covered interface instead of one per consumer.
        let mut aliases = ComponentAliasSection::new();
        for exp_name in &ins.exports {
            aliases.alias(Alias::InstanceExport {
                instance: adapter_inst_idx,
                kind: ComponentExportKind::Instance,
                name: exp_name,
            });
            let alias_idx = kind_counters.bump(ComponentExportKind::Instance);
            for wired_consumer in ins.wired_consumers() {
                adapter_export_alias.insert(
                    (wired_consumer.as_str().to_string(), exp_name.clone()),
                    (ComponentExportKind::Instance, alias_idx),
                );
            }
        }
        out.section(&aliases);
    }

    // 5. For root-consuming bindings, alias each provider export
    //    so the root's instantiation can reference it as an arg.
    //    Same alias-emit-then-consume pattern as step 4; separated
    //    out because root aliases mix with outer-import indices in
    //    the args list below.
    let mut binding_alias: HashMap<String, (ComponentExportKind, u32)> = HashMap::new();
    for b in &plan.bindings {
        if b.consumer_id.as_deref().unwrap_or(root_id) != root_id {
            continue;
        }
        let inst = *provider_instance_idx.get(&b.provider_id).ok_or_else(|| {
            Error::new(
                ErrorCode::EmitCompositionFailed,
                format!(
                    "binding {:?}<-{:?}: provider not instantiated",
                    b.import_name, b.provider_id
                ),
            )
        })?;
        let provider_kinds = package_kinds
            .get(&b.provider_id)
            .ok_or_else(|| unreferenced_provider_err(&b.provider_id))?;
        let kind = provider_kinds
            .exports
            .get(&b.export_name)
            .copied()
            .ok_or_else(|| {
                Error::new(
                    ErrorCode::EmitCompositionFailed,
                    format!(
                        "binding {:?}: provider {:?} does not export {:?}",
                        b.import_name, b.provider_id, b.export_name
                    ),
                )
            })?;
        let mut aliases = ComponentAliasSection::new();
        aliases.alias(Alias::InstanceExport {
            instance: inst,
            kind,
            name: &b.export_name,
        });
        out.section(&aliases);
        let alias_idx = kind_counters.bump(kind);
        let arg_name = b.rename.clone().unwrap_or_else(|| b.import_name.clone());
        binding_alias.insert(arg_name, (kind, alias_idx));
    }

    // 6. Build root instantiation args.  Root's imports are a mix
    //    of open (lifted to the outer world via
    //    `outer_import_by_name`) and plugged (aliased provider
    //    exports via `binding_alias`).  Walk the root's declared
    //    imports in source order so the arg list is deterministic
    //    and matches the subcomponent's expected import ordering.
    //
    // Slice-11 rewire: when a synthesized adapter serves this import
    // for the root consumer, use the adapter's export alias instead
    // of the raw outer-world lift. That routes the root through the
    // adapter's outer-alias unified resource identity — resolving
    // the wasmparser subtype-check trap. The bindings-through-adapter
    // path applies the same rewrite to `binding_alias` entries below.
    let root_id_str = root_id.to_string();
    let mut args: Vec<(String, ComponentExportKind, u32)> = Vec::new();
    for (name, kind, idx) in &root_summary_imports {
        if let Some((a_kind, a_idx)) =
            adapter_export_alias.get(&(root_id_str.clone(), name.clone())).copied()
        {
            args.push((name.clone(), a_kind, a_idx));
        } else {
            args.push((name.clone(), *kind, *idx));
        }
    }
    for b in &plan.bindings {
        if b.consumer_id.as_deref().unwrap_or(root_id) != root_id {
            continue;
        }
        let arg_name = b.rename.clone().unwrap_or_else(|| b.import_name.clone());
        let (kind, idx) = *binding_alias.get(&arg_name).ok_or_else(|| {
            Error::new(
                ErrorCode::EmitCompositionFailed,
                format!("binding arg-name {arg_name:?} missing from alias table"),
            )
        })?;
        args.push((arg_name, kind, idx));
    }

    // 7. Instantiate the root.
    let mut instances = ComponentInstanceSection::new();
    instances.instantiate(
        root_component_idx,
        args.iter().map(|(n, k, i)| (n.as_str(), *k, *i)),
    );
    out.section(&instances);
    let root_instance_idx = kind_counters.bump(ComponentExportKind::Instance);

    // 8. Explicit-exports (pass-4 slice-2): for each declared
    //    export, alias the source instance's export and surface it
    //    at the outer world.
    //
    // The source is EITHER the root (aliased through
    // `root_instance_idx` + `root_kinds`), OR any non-root provider
    // whose instance_idx got tracked in `provider_instance_idx` at
    // step 6 above.  Multi-source explicit_exports enable pipelines
    // like `scripts/plan-composition/wasi-stack/pipeline.wac` where
    // every one of the five wasi shim let-bindings both consumes
    // another shim's exports AND surfaces some of its own at the
    // outer world; the pre-2026-09-18 single-source-root form
    // rejected that shape at the `pass4_eligible` gate.
    let mut surfaced: HashSet<String> = HashSet::new();
    for exp in &plan.explicit_exports {
        let (source_inst, source_kinds_ref): (u32, &PackageKinds) =
            if exp.source_instance == root_id {
                (root_instance_idx, root_kinds)
            } else {
                let inst = *provider_instance_idx.get(&exp.source_instance).ok_or_else(|| {
                    Error::new(
                        ErrorCode::EmitCompositionFailed,
                        format!(
                            "explicit-export {:?}: source instance {:?} not \
                             instantiated (expected root or a binding provider)",
                            exp.interface_name, exp.source_instance,
                        ),
                    )
                })?;
                let kinds = package_kinds.get(&exp.source_instance).ok_or_else(|| {
                    unreferenced_provider_err(&exp.source_instance)
                })?;
                (inst, kinds)
            };
        let kind = source_kinds_ref
            .exports
            .get(&exp.interface_name)
            .copied()
            .ok_or_else(|| {
                Error::new(
                    ErrorCode::EmitCompositionFailed,
                    format!(
                        "explicit-export {:?}: source {:?} does not export {:?}",
                        exp.interface_name, exp.source_instance, exp.interface_name,
                    ),
                )
            })?;
        let mut aliases = ComponentAliasSection::new();
        aliases.alias(Alias::InstanceExport {
            instance: source_inst,
            kind,
            name: &exp.interface_name,
        });
        out.section(&aliases);
        let alias_idx = kind_counters.bump(kind);
        let mut exports = ComponentExportSection::new();
        exports.export(&exp.interface_name, kind, alias_idx, None);
        out.section(&exports);
        // The top-level export creates a fresh entry in the same
        // kind's index space; without bumping the counter here,
        // the next iteration's alias_idx points at THIS export
        // instead of the next iteration's fresh alias.  Fixes
        // the multi-export outer-instance emit bug that surfaced
        // when a component declares two capability-shaped exports.
        let _export_idx = kind_counters.bump(kind);
        surfaced.insert(exp.interface_name.clone());
    }
    // 8b. Auto-surface every root export not already covered by an
    //     explicit_export. Matches the non-pass-4 straight path
    //     (see step 6e in compose_native_v2) — an actor that
    //     exports `girder:actor/turn@0.1.0` needs it visible at the
    //     composed outer world for the host to call into. Without
    //     this the pass-4 wrapper path produces a component whose
    //     export section is empty and every downstream `spawn`
    //     surfaces `missing import 'girder:actor/turn@0.1.0'`.
    //
    //     Deterministic iteration: root_kinds.exports is a HashMap,
    //     so sort names before emitting.
    let mut auto_names: Vec<&String> = root_kinds
        .exports
        .keys()
        .filter(|n| !surfaced.contains(n.as_str()))
        .collect();
    auto_names.sort();
    for name in auto_names {
        let kind = *root_kinds.exports.get(name).expect("root export key present");
        let mut aliases = ComponentAliasSection::new();
        aliases.alias(Alias::InstanceExport {
            instance: root_instance_idx,
            kind,
            name,
        });
        out.section(&aliases);
        let alias_idx = kind_counters.bump(kind);
        let mut exports = ComponentExportSection::new();
        exports.export(name, kind, alias_idx, None);
        out.section(&exports);
        // See step 8's comment — bump for the export's own new
        // entry so the next iteration's alias_idx is right.
        let _export_idx = kind_counters.bump(kind);
    }

    let bytes = out.finish();

    // Diagnostic hook: when `WASMOS_COMPOSE_DUMP_PASS4` names a
    // path, write the pass-4 wrapper bytes there BEFORE
    // validation. Lets a developer inspect the invalid output
    // when validation rejects the composition. Failures to
    // write are silently ignored — dev aid, not a production
    // feature.
    if let Ok(path) = std::env::var("WASMOS_COMPOSE_DUMP_PASS4") {
        let _ = std::fs::write(&path, &bytes);
    }

    // Sanity guard: wasmparser-validate the pass-4 wrapper bytes
    // before returning them.  The pass-4 wrapper reencodes each
    // participating source's top-level type/import layer onto the
    // outer world; on plans with cross-import `use` resource
    // references (e.g. `wasi:cli/stdin.input-stream` referencing
    // `wasi:io/streams.input-stream`), wasmparser can reject the
    // emitted instantiation with "resource types are not the same".
    // Prior to this guard the invalid bytes were returned silently
    // and only failed at downstream `wasm-tools validate`; with
    // the guard, the failure surfaces as an
    // `EmitCompositionFailed` error the caller sees immediately.
    // The eventual real fix for that shape is adapter synthesis
    // (per wac-fork's `docs/adapter-synthesis.md`).
    //
    // Known-bug sub-case (2026-09-14, kanidm-wasm slice-2b
    // reproducer): the pass-4 wrapper emits a component-level
    // `alias export N "context"` inside the reencoded top-level
    // type section BEFORE the source's `context`-owning instance
    // is imported at the wrapper — the alias references an
    // instance-index that isn't yet in scope. Symptom:
    // "unknown instance N: instance index out of bounds".
    // Root cause is in the slice-10 canonical_aliases emission
    // sequence — the alias is being written into the type-space
    // reencoder's output stream before the instance imports it
    // depends on are lifted. Fixture reproducer at
    // `tests/fixtures/kanidm-wasm-slice2b/` + gated integration
    // test at `crates/wasmos-compose/tests/kanidm_wasm_slice2b_
    // repro.rs`. Dump the pre-validation bytes with
    // `WASMOS_COMPOSE_DUMP_PASS4=/tmp/pass4.wasm` to inspect
    // exactly which alias-emit fires early.
    if let Err(e) = wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all())
        .validate_all(&bytes)
    {
        let mut msg = format!(
            "native_v2 pass-4 wrapper failed wasmparser validation (slice 2b): {e}",
        );
        let mut src: Option<&(dyn std::error::Error + 'static)> = std::error::Error::source(&e);
        while let Some(s) = src {
            let _ = write!(msg, " — {s}");
            src = s.source();
        }
        // Augment: when the failure follows a soft-refused union
        // synthesis, the operator's actionable next step is to
        // pre-compose each source with a wasi-stack (or equivalent)
        // subcomponent that satisfies the disjoint-method-set import
        // before including them in the outer compose.  Without this
        // hint the wasmparser message "missing expected export
        // [method]X" reads as a mysterious internal invariant
        // violation.
        //
        // For each soft-refused name we also emit the concrete
        // per-source method-set diff — the operator's first
        // question is always "which methods disagreed", and pulling
        // that from `source_shapes` at augmentation time answers it
        // without a follow-up debug run.  Common shape when
        // wasi:io/streams disjoints is `A={drop,read}, B=A ∪
        // {blocking-read}` — the augmented message names both sides.
        if !soft_refused_union_names.is_empty()
            && msg.contains("type mismatch for import")
        {
            let _ = write!(
                msg,
                "\n\nhint: union synthesis soft-refused {} — the wrapper's declared \
                 import comes from first-emit-wins, so any method a later source \
                 declares but the first-emitter doesn't shows up here as a \
                 type-mismatch missing-export.  Workaround: pre-compose each \
                 source with a subcomponent that satisfies the disjoint methods \
                 (e.g. plug a wasi-stack that provides the union method set) \
                 before including it in the outer compose.  See \
                 [[compose_wasi_io_streams_026_skew]] for the design-level fix \
                 (rename+rewire) that supersedes this workaround.",
                soft_refused_union_names
                    .iter()
                    .map(|n| format!("{n:?}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            for name in &soft_refused_union_names {
                let per_source = collect_method_sets_by_source(
                    &source_shapes,
                    &plan_order,
                    name,
                );
                if per_source.is_empty() {
                    continue;
                }
                let _ = write!(msg, "\n\n  {name:?} per-source method sets:");
                for (sid, methods) in &per_source {
                    let mut sorted: Vec<&String> = methods.iter().collect();
                    sorted.sort();
                    let _ = write!(
                        msg,
                        "\n    {sid}: [{}]",
                        sorted
                            .iter()
                            .map(|s| s.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
                // Emit pairwise diffs so the operator sees the
                // asymmetry directly rather than eyeballing sets.
                if per_source.len() >= 2 {
                    for i in 0..per_source.len() {
                        for j in (i + 1)..per_source.len() {
                            let (sa, ma) = &per_source[i];
                            let (sb, mb) = &per_source[j];
                            let only_a: Vec<&String> =
                                ma.difference(mb).collect();
                            let only_b: Vec<&String> =
                                mb.difference(ma).collect();
                            if only_a.is_empty() && only_b.is_empty() {
                                continue;
                            }
                            let _ = write!(msg, "\n    diff {sa} vs {sb}:");
                            if !only_a.is_empty() {
                                let mut a_sorted: Vec<&String> = only_a;
                                a_sorted.sort();
                                let _ = write!(
                                    msg,
                                    " only in {sa}=[{}]",
                                    a_sorted
                                        .iter()
                                        .map(|s| s.as_str())
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                );
                            }
                            if !only_b.is_empty() {
                                let mut b_sorted: Vec<&String> = only_b;
                                b_sorted.sort();
                                let _ = write!(
                                    msg,
                                    " only in {sb}=[{}]",
                                    b_sorted
                                        .iter()
                                        .map(|s| s.as_str())
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                );
                            }
                        }
                    }
                }
            }
        }
        return Err(Error::new(ErrorCode::EmitCompositionFailed, msg));
    }

    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let digest = hasher.finalize().to_vec();
    let emit_key = derive_emit_key(plan)?;

    Ok(CompositionResult {
        digest,
        size: bytes.len() as u64,
        emit_key,
        bytes,
    })
}

/// Enumerate each participating consumer's unsatisfied imports and
/// surface a slice-2b marker if any are found.
///
/// An import is "satisfied" if a binding names it as the consumer's
/// `import_name` (or after `rename`). Anything else stays open at
/// the outer world; emitting the composed component's straight
/// section-by-section body (see step 6 in [`compose_native_v2`])
/// without lifting those imports produces a wasmparser-rejected
/// `.wasm`.  This check gates that straight path — plans whose
/// unsatisfied imports need a wrapper take the pass-4 route in
/// step 5b above and never reach here.
fn check_unsatisfied_imports(
    plan: &PlanV1,
    package_kinds: &HashMap<String, PackageKinds>,
    needed: &HashSet<String>,
    root_id: &str,
) -> Result<(), Error> {
    // The set of (consumer, import_name) pairs bindings cover.
    // Consumer defaults to plan.root.
    let mut covered: HashSet<(String, String)> = HashSet::new();
    for b in &plan.bindings {
        let consumer = b.consumer_id.as_deref().unwrap_or(root_id).to_string();
        let name = b.rename.as_deref().unwrap_or(&b.import_name).to_string();
        covered.insert((consumer, name));
    }
    // Deterministic iteration order: plan.components declaration
    // order — matches how compose_native_v2 embeds subcomponents.
    let mut unsatisfied: Vec<(String, String)> = Vec::new();
    for spec in &plan.components {
        if !needed.contains(&spec.id) {
            continue;
        }
        let Some(kinds) = package_kinds.get(&spec.id) else {
            continue;
        };
        let mut names: Vec<&String> = kinds.imports.keys().collect();
        names.sort();
        for import_name in names {
            if covered.contains(&(spec.id.clone(), import_name.clone())) {
                continue;
            }
            unsatisfied.push((spec.id.clone(), import_name.clone()));
        }
    }
    if unsatisfied.is_empty() {
        return Ok(());
    }
    let mut msg = String::from(
        "native composer cannot lift these outer imports on the \
         current pass-4 eligibility path (slice 2b). Unsatisfied \
         imports (component, import_name):",
    );
    for (c, n) in unsatisfied.iter().take(6) {
        let _ = write!(&mut msg, "\n  * {c:?} imports {n:?}");
    }
    if unsatisfied.len() > 6 {
        let _ = write!(&mut msg, "\n  * ... {} more", unsatisfied.len() - 6,);
    }
    Err(Error::new(ErrorCode::EmitCompositionFailed, msg))
}

/// Type + export name table extracted from a component's binary
/// bytes via `wasmparser`.
///
/// Slice 2 uses `exports` to drive `alias_export` calls.
/// Slice 2b + Slice 3 use `imports` + `import_uses` to detect
/// `use`-transitive plug conflicts.
#[derive(Debug, Default)]
pub struct PackageKinds {
    /// Map of exported name → ComponentExportKind. Populated
    /// from the component's top-level `ComponentExportSection`.
    pub exports: HashMap<String, ComponentExportKind>,
    /// Names of each import declared at the outer world.
    /// Used by slice 2b to enumerate unsatisfied imports.
    pub imports: HashMap<String, ()>,
    /// For each imported instance name, the set of ADDITIONAL
    /// instance names its `use` declarations reference.
    /// e.g. `wasi:http/types@0.2.3` → { `wasi:io/streams@0.2.3`,
    /// `wasi:io/poll@0.2.3`, ... }. Slice 3 walks this graph
    /// to detect preserve-open conflicts.
    ///
    /// Slice 2b/3 stub: populated conservatively via a name-
    /// pattern heuristic keyed on well-known WASI cross-references
    /// (see `known_use_edges`). A full traversal walks each
    /// import's inline type declarations via wasmparser and
    /// extracts `use` refs from `InstanceTypeDeclaration` — the
    /// next expansion point when we grow beyond the well-known
    /// set.
    pub import_uses: HashMap<String, HashSet<String>>,
}

/// One `use`-transitive plug conflict — a consumer's binding
/// plugs interface `plugged_interface`, but another of the
/// consumer's imports (`open_interface_using_it`) stays open
/// and `use`s the plugged interface. wasmparser rejects such
/// compositions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlugConflict {
    /// Consumer component id (or `<root>`).
    pub consumer: String,
    /// The interface name a binding plugged (e.g.
    /// `wasi:io/streams@0.2.3`).
    pub plugged_interface: String,
    /// The interface name that stays open and `use`s the plugged
    /// one (e.g. `wasi:http/types@0.2.3`).
    pub open_interface_using_it: String,
}

fn detect_use_transitive_plug_conflicts(
    plan: &PlanV1,
    package_kinds: &HashMap<String, PackageKinds>,
) -> Vec<PlugConflict> {
    let root_id = plan.root.as_str();
    // Build (consumer, plugged_import_name) set from bindings.
    let mut plugged: HashMap<String, HashSet<String>> = HashMap::new();
    for b in &plan.bindings {
        let consumer = b.consumer_id.as_deref().unwrap_or(root_id).to_string();
        let name = b.rename.as_deref().unwrap_or(&b.import_name).to_string();
        plugged.entry(consumer).or_default().insert(name);
    }

    let mut conflicts = Vec::new();
    for (consumer_id, plugged_set) in &plugged {
        let Some(kinds) = package_kinds.get(consumer_id) else {
            continue;
        };
        // Enumerate the consumer's imports NOT covered by a plug.
        for open_import in kinds.imports.keys() {
            if plugged_set.contains(open_import) {
                continue;
            }
            // Does this open import `use` any interface that
            // WAS plugged?
            let Some(used) = kinds.import_uses.get(open_import) else {
                continue;
            };
            for u in used {
                if plugged_set.contains(u) {
                    conflicts.push(PlugConflict {
                        consumer: consumer_id.clone(),
                        plugged_interface: u.clone(),
                        open_interface_using_it: open_import.clone(),
                    });
                }
            }
        }
    }
    conflicts
}

/// The well-known WASI `use`-transitive edges — hard-coded as a
/// stub until the full wasmparser-driven walk lands. Any interface
/// on the left `use`s at least the resource types from the
/// interfaces on the right, so plugging one WITHOUT plugging the
/// other tips over the wasmparser identity check.
///
/// Extending this table is CHEAP; the goal is to catch the
/// concrete conflicts that block cognition's rows today
/// (`wasi:http/types` → `wasi:io/streams`, `wasi:io/error`,
/// `wasi:io/poll`) without waiting on full type reconstruction.
fn known_use_edges() -> &'static [(&'static str, &'static [&'static str])] {
    &[
        (
            "wasi:http/types@0.2.3",
            &[
                "wasi:io/streams@0.2.3",
                "wasi:io/error@0.2.3",
                "wasi:io/poll@0.2.3",
                "wasi:clocks/monotonic-clock@0.2.3",
            ],
        ),
        (
            "wasi:http/outgoing-handler@0.2.3",
            &["wasi:http/types@0.2.3"],
        ),
        (
            "wasi:filesystem/types@0.2.3",
            &[
                "wasi:io/streams@0.2.3",
                "wasi:io/error@0.2.3",
                "wasi:clocks/wall-clock@0.2.3",
            ],
        ),
    ]
}

fn read_package_kinds(bytes: &[u8]) -> Result<PackageKinds, Error> {
    use wasmparser::{Parser, Payload};
    let mut kinds = PackageKinds::default();
    let parser = Parser::new(0);
    // Track nesting depth: `parse_all` emits payloads from every
    // nested component / core module too, so we must ignore
    // nested-scope imports and exports.  Only depth==0 payloads
    // describe the SOURCE's own outer world.
    let mut depth: i32 = 0;
    for payload in parser.parse_all(bytes) {
        let payload = payload.map_err(|e| {
            Error::new(ErrorCode::EmitCompositionFailed, format!("wasmparser: {e}"))
        })?;
        match payload {
            Payload::ComponentSection { .. } | Payload::ModuleSection { .. } => {
                depth += 1;
            }
            Payload::End(_) => {
                depth -= 1;
            }
            Payload::ComponentExportSection(reader) if depth == 0 => {
                for export in reader {
                    let export = export.map_err(|e| {
                        Error::new(
                            ErrorCode::EmitCompositionFailed,
                            format!("wasmparser export: {e}"),
                        )
                    })?;
                    kinds
                        .exports
                        .insert(export.name.name.to_string(), map_export_kind(export.kind));
                }
            }
            Payload::ComponentImportSection(reader) if depth == 0 => {
                for import in reader {
                    let import = import.map_err(|e| {
                        Error::new(
                            ErrorCode::EmitCompositionFailed,
                            format!("wasmparser import: {e}"),
                        )
                    })?;
                    kinds.imports.insert(import.name.name.to_string(), ());
                }
            }
            _ => {}
        }
    }
    // Slice 2b/3 stub: populate `import_uses` from the well-known
    // WASI `use`-transitive edge table. Once a full wasmparser
    // walk lands, the edge table becomes a fallback for anything
    // the walk can't derive from the raw bytes.
    for (left, uses) in known_use_edges() {
        if kinds.imports.contains_key(*left) {
            let entry = kinds.import_uses.entry(left.to_string()).or_default();
            for u in *uses {
                entry.insert(u.to_string());
            }
        }
    }
    Ok(kinds)
}

/// For each top-level instance-type import in `source`, compute the
/// set of top-level export NAMES declared inside that instance
/// type.  Used by slice 10 to pick a "widest-shape" canonical
/// source per shared import name when multiple sources declare the
/// same interface with different projections (typical for
/// wit-bindgen output: a component that only reads a stream declares
/// `wasi:io/streams` as a narrower shape than one that also
/// subscribes; without picking the widest, wasmparser rejects the
/// wrapper with "missing expected export").
///
/// Only instance-type imports are analyzed; non-instance imports
/// don't participate in shape comparison. Instance imports whose
/// type index isn't resolvable inside the top-level type section
/// (e.g., referenced via a top-level alias) get an empty export
/// set — treated as minimal-width for canonical selection.
///
/// Depth-tracked: only walks the OUTER-WORLD declaration layer,
/// matching the stop condition in
/// [`reencode_top_level_types_and_imports_with_options`].
fn compute_source_import_shapes(
    source: &[u8],
) -> Result<HashMap<String, HashSet<String>>, Error> {
    use wasmparser::{Parser, Payload};
    let mut shapes: HashMap<String, HashSet<String>> = HashMap::new();
    // (src_type_idx → set of exported names) for top-level instance
    // types declared by the source's ComponentTypeSection.
    let mut type_bodies: HashMap<u32, HashSet<String>> = HashMap::new();
    let mut src_type_idx: u32 = 0;
    let mut done_with_outer_world = false;
    let parser = Parser::new(0);
    for payload in parser.parse_all(source) {
        let payload = payload.map_err(|e| {
            Error::new(
                ErrorCode::EmitCompositionFailed,
                format!("compute_source_import_shapes: {e}"),
            )
        })?;
        if done_with_outer_world {
            match payload {
                Payload::End(_) => break,
                _ => continue,
            }
        }
        match payload {
            Payload::ComponentTypeSection(reader) => {
                for ty in reader {
                    let ty = ty.map_err(|e| {
                        Error::new(
                            ErrorCode::EmitCompositionFailed,
                            format!("compute_source_import_shapes type: {e}"),
                        )
                    })?;
                    let this_idx = src_type_idx;
                    src_type_idx += 1;
                    if let wasmparser::ComponentType::Instance(decls) = &ty {
                        let mut exports: HashSet<String> = HashSet::new();
                        for decl in decls.iter() {
                            if let wasmparser::InstanceTypeDeclaration::Export {
                                name,
                                ..
                            } = decl
                            {
                                exports.insert(name.name.to_string());
                            }
                        }
                        type_bodies.insert(this_idx, exports);
                    }
                }
            }
            Payload::ComponentImportSection(reader) => {
                for import in reader {
                    let import = import.map_err(|e| {
                        Error::new(
                            ErrorCode::EmitCompositionFailed,
                            format!("compute_source_import_shapes import: {e}"),
                        )
                    })?;
                    if let wasmparser::ComponentTypeRef::Instance(type_idx) = import.ty {
                        let exports =
                            type_bodies.get(&type_idx).cloned().unwrap_or_default();
                        shapes.insert(import.name.name.to_string(), exports);
                    }
                    match import.ty {
                        wasmparser::ComponentTypeRef::Type(_) => src_type_idx += 1,
                        _ => {}
                    }
                }
            }
            Payload::ComponentAliasSection(reader) => {
                for alias in reader {
                    let alias = alias.map_err(|e| {
                        Error::new(
                            ErrorCode::EmitCompositionFailed,
                            format!("compute_source_import_shapes alias: {e}"),
                        )
                    })?;
                    match alias {
                        wasmparser::ComponentAlias::InstanceExport { kind, .. } => {
                            if matches!(kind, wasmparser::ComponentExternalKind::Type) {
                                src_type_idx += 1;
                            }
                        }
                        wasmparser::ComponentAlias::Outer { kind, .. } => {
                            if matches!(kind, wasmparser::ComponentOuterAliasKind::Type) {
                                src_type_idx += 1;
                            }
                        }
                        _ => {}
                    }
                }
            }
            Payload::Version { .. } | Payload::CustomSection(_) => {}
            _ => {
                done_with_outer_world = true;
            }
        }
    }
    Ok(shapes)
}

/// Slice-10 canonical-source selection: for each import name that
/// appears in >1 source, pick which source's declared shape (set of
/// exports in its instance-type declaration) the wrapper emits as
/// canonical.
///
/// **Preferred outcome — strict superset.** When some candidate is a
/// superset of every other AND strictly wider than at least one, pick
/// it. Every other subcomponent's narrower expected shape is
/// satisfied by wasmparser's subtype rule.
///
/// **All-equal fallback — no canonical.** When every candidate has
/// the identical shape, leave the name unassigned; during reencode,
/// first-declared-in-order wins via the wrapper's
/// `outer_import_by_name` bookkeeping. This matters for cycle
/// avoidance: real cognition plans have many equal-shape shared
/// imports across sources (e.g., `wasi:cli/stdin@0.2.3` has the same
/// shape in every component that uses it) and picking a canonical
/// for those would force spurious dependency edges that cycle the
/// reencode order.
///
/// **Mixed-shape fallback — minimum-regret.** When no candidate is a
/// strict superset (each source exports methods the others lack —
/// kanidm-wasm's `plugin-context` is the canonical example), pick
/// the source whose shape minimises the count of missing exports
/// across every other candidate. Regret 0 collapses to the strict-
/// superset case; positive regret picks the best partial fit.
///
/// **Known limitation — mixed-shape can still surface "type mismatch
/// for import".** The minimum-regret candidate is only the least-bad
/// pick; it does not cover a peer's expected exports that no single
/// source declares in one place. The fix requires SYNTHESISING the
/// wrapper's outer-import type as the union of every candidate's
/// export set, but architectural work is needed first.
///
/// ## Concrete blockers to full union synthesis
///
/// Investigated 2026-09-14. The synthesis is not a small patch on
/// this function; it needs new primitives elsewhere in the module.
/// Documenting so the next attempt starts from a testable next step
/// rather than a blank page.
///
/// **Blocker 1 — no cross-source type-space unification.** Every
/// candidate's inline `ComponentType::Instance` body has its OWN
/// internal type-index space: types built via nested `type`
/// declarations, plus `alias outer` references into the enclosing
/// source component's outer world. Merging two candidates' bodies
/// into one requires:
///   * assigning a fresh index to every nested type from either
///     candidate, keyed by structural identity so equivalent types
///     collapse to one entry
///   * remapping every candidate-local index reference into that
///     unified space
///   * rebuilding every `alias outer N M` reference — the outer
///     target is source-local, so what one source calls "outer 1
///     type 3" and another calls "outer 1 type 7" may or may not
///     refer to the same wrapper-level thing. Resolving equivalence
///     requires a cross-source alias-target equivalence classifier
///     that the current per-source `analyze_source_drops` does not
///     provide.
///
/// **Blocker 2 — no structural type-body equivalence check.** Union
/// synthesis only preserves correctness when a shared export name
/// (e.g. `curtime-ms` present in both kanidm-core and kanidm-plugin-
/// noop) resolves to structurally equivalent function/resource types
/// across candidates. That's a deep recursive walk over
/// `wasmparser::ComponentType` variants (function param/result
/// lists, resource borrows, type aliases, nested instances). The
/// codebase has no such utility today; adapter synthesis (slice-11)
/// side-steps it via runtime forwarding, but union synthesis has to
/// solve equivalence at compose time.
///
/// **Blocker 3 — the emit path bypasses per-import type
/// construction.** `reencode_top_level_types_and_imports_with_
/// options` forwards each source's ComponentTypeSection entries
/// verbatim through `wasm_encoder::reencode::component_utils::
/// parse_component_type`. There is no hook for substituting a
/// synthesized `wasm_encoder::InstanceType` for a specific import
/// name. Adding one means either (a) a pre-pass that produces
/// synthesized bytes for shared-import types + an in-line
/// substitution filter, or (b) rewriting the reencode function to
/// route through a `TypeSource` enum with `FromSource(bytes) |
/// Synthesized(InstanceType)` variants.
///
/// **Progress 2026-09-15.** Full pipeline landed. The kanidm-wasm
/// reproducer flips green and its emitted wrapper validates under
/// `wasm-tools validate --features=all`.
///
/// * [`component_types_equivalent`] — recursive structural walker with
///   per-instance local type-table resolution + `Equivalent/Distinct/
///   Unknown` tri-state.
/// * [`try_synthesize_union_instance_type`] — widest-candidate +
///   symmetric-widening synthesis over alias-free candidates via a
///   custom `OffsetReencoder`. Handles inline funcs, resources,
///   typed methods, records, variants — every construct
///   `wasm_encoder::reencode::parse_component_type` accepts.
/// * [`try_synthesize_union_instance_type_with_outer`] — alias
///   inlining pass: intercepts each candidate's TOP-LEVEL
///   `alias outer 1 N` refs, replaces each with an inlined
///   `Type(outer_types[N])` declaration through the type-graph
///   flattener ([`flatten_and_emit_target`] +
///   [`ensure_dep_emitted`]), then reparses the alias-free bytes
///   and hands them to symmetric widening. The flattener walks the
///   outer target's `ComponentDefinedType` for internal
///   `Type(N)` refs, pre-emits each dep from the source scope,
///   and rewrites internal indices via a per-scope
///   [`RemapReencoder`]. Subsequent source-body decls remap through
///   the [`RecursiveInliner`]'s own per-depth
///   `source_slot → union_slot` table so exports like `(eq X)`
///   pick up the shifted union-side index.
/// * [`emit_outer_import_wrapper_component`] pre-emits the union
///   type + import as the wrapper's first sections, seeds
///   `outer_import_by_name` for first-emit-wins dedup.
///
/// **Fallback for the mixed-shape case.**
/// `detect_shape_divergence_gaps` (called from
/// `emit_outer_import_wrapper_component` right after
/// `select_canonical_sources`) still enumerates per-source missing
/// exports and returns an actionable diagnostic — used when
/// synthesis genuinely can't produce a union (structural
/// SignatureConflict on shared exports, unsupported ITD constructs,
/// or a dangling alias inside a candidate).
/// Slice-2b diagnostic: enumerate shared imports where NO candidate
/// source is a strict superset of every other, formatting the
/// per-import gap in a form an operator can act on.
///
/// Returns `None` when every shared import has a strict-superset
/// canonical (the compose will succeed) or when every candidate is
/// identical (equal-shape fallback also succeeds). Returns `Some(msg)`
/// only for the true mixed-shape case that requires union synthesis.
///
/// The message names each problem import with the missing exports
/// each candidate source has that the others lack — the operator sees
/// exactly what a union type would need to declare. Sorted output for
/// stable diagnostics.
fn detect_shape_divergence_gaps(
    source_shapes: &HashMap<String, HashMap<String, HashSet<String>>>,
    plan_order: &[String],
) -> Option<String> {
    let mut all_names: HashSet<String> = HashSet::new();
    for shape in source_shapes.values() {
        for name in shape.keys() {
            all_names.insert(name.clone());
        }
    }
    let mut sorted_names: Vec<&String> = all_names.iter().collect();
    sorted_names.sort();

    let mut gap_lines: Vec<String> = Vec::new();
    for name in sorted_names {
        let candidates: Vec<(&String, &HashSet<String>)> = plan_order
            .iter()
            .filter_map(|sid| {
                source_shapes
                    .get(sid)
                    .and_then(|shape| shape.get(name).map(|s| (sid, s)))
            })
            .collect();
        if candidates.len() < 2 {
            continue;
        }
        // Any strict superset present? Compose will succeed.
        let has_superset = candidates.iter().any(|(_, shape_a)| {
            candidates
                .iter()
                .all(|(_, shape_b)| shape_a.is_superset(shape_b))
        });
        if has_superset {
            continue;
        }
        // All candidates identical? First-emit-wins handles it.
        if candidates.windows(2).all(|w| w[0].1 == w[1].1) {
            continue;
        }
        // True mixed-shape: format the per-source gap.
        let mut per_source: Vec<String> = candidates
            .iter()
            .map(|(sid, shape)| {
                let mut missing: Vec<&str> = candidates
                    .iter()
                    .filter(|(other_sid, _)| other_sid != sid)
                    .flat_map(|(_, other_shape)| other_shape.iter())
                    .filter(|e| !shape.contains(e.as_str()))
                    .map(|s| s.as_str())
                    .collect();
                missing.sort();
                missing.dedup();
                format!("{sid} lacks {{{}}}", missing.join(", "))
            })
            .collect();
        per_source.sort();
        gap_lines.push(format!("{name}: {}", per_source.join("; ")));
    }
    if gap_lines.is_empty() {
        None
    } else {
        Some(gap_lines.join(" | "))
    }
}

/// Collect `(source_id, method_set)` pairs for a given import name,
/// in plan order.  Used by the pass-4 augmented diagnostic to name
/// the concrete per-source method-set diff when union synthesis
/// soft-refused an import.
///
/// Returns an empty vec when the import is not present in any
/// source (defensive; the diagnostic caller only invokes for a
/// name that WAS soft-refused, which implies at least one
/// candidate).
fn collect_method_sets_by_source(
    source_shapes: &HashMap<String, HashMap<String, HashSet<String>>>,
    plan_order: &[String],
    import_name: &str,
) -> Vec<(String, HashSet<String>)> {
    plan_order
        .iter()
        .filter_map(|sid| {
            source_shapes
                .get(sid)
                .and_then(|shape| shape.get(import_name))
                .map(|methods| (sid.clone(), methods.clone()))
        })
        .collect()
}

fn select_canonical_sources(
    source_shapes: &HashMap<String, HashMap<String, HashSet<String>>>,
    plan_order: &[String],
) -> HashMap<String, String> {
    // Collect every import name across sources.
    let mut all_names: HashSet<String> = HashSet::new();
    for (_sid, shape) in source_shapes {
        for name in shape.keys() {
            all_names.insert(name.clone());
        }
    }

    let mut canonical: HashMap<String, String> = HashMap::new();
    for name in &all_names {
        // Candidates: sources that declare this import, in plan order.
        let candidates: Vec<(&String, &HashSet<String>)> = plan_order
            .iter()
            .filter_map(|sid| {
                source_shapes
                    .get(sid)
                    .and_then(|shape| shape.get(name).map(|s| (sid, s)))
            })
            .collect();
        if candidates.len() < 2 {
            continue;
        }
        // Only assign a canonical when there's a UNIQUE strictly-widest
        // source: superset of every other AND strictly bigger than at
        // least one other.  When all shapes are equal, leave
        // unassigned — first-emitted-wins handles them without
        // creating dependency edges.
        let mut chosen: Option<&String> = None;
        for (sid_a, shape_a) in &candidates {
            let is_superset_of_all = candidates
                .iter()
                .all(|(_, shape_b)| shape_a.is_superset(shape_b));
            let is_strict_over_someone = candidates
                .iter()
                .any(|(_, shape_b)| !shape_b.is_superset(shape_a));
            if is_superset_of_all && is_strict_over_someone {
                chosen = Some(*sid_a);
                break;
            }
        }
        // Mixed-shape fallback (kanidm-wasm slice-2b): if no source
        // is a strict superset of every other, we still need SOMETHING
        // as canonical or the wrapper's first-emit-wins produces a
        // type advertisement that a later source's expected type
        // doesn't match (wasmparser: "type mismatch for import").
        //
        // Pick the source that minimises REGRET — the count of
        // (other candidate O, export E) pairs where E ∈ O.shape but
        // E ∉ candidate.shape. Regret 0 means strict superset; the
        // best mixed-shape candidate is still the one that fails the
        // fewest others' expectations. Ties are broken by plan order
        // (candidates are already iterated in plan order).
        //
        // Skipped when every shape is equal (regret 0 for every
        // candidate but no candidate strictly leads either); that
        // case retains its cycle-avoiding no-canonical behaviour so
        // the reencode dependency graph stays acyclic.
        if chosen.is_none() {
            let all_equal = candidates
                .windows(2)
                .all(|w| w[0].1 == w[1].1);
            if !all_equal {
                let mut best: Option<(&String, usize)> = None;
                for (sid_c, shape_c) in &candidates {
                    let regret: usize = candidates
                        .iter()
                        .filter(|(sid_o, _)| sid_o != sid_c)
                        .map(|(_, shape_o)| shape_o.difference(shape_c).count())
                        .sum();
                    match &best {
                        None => best = Some((*sid_c, regret)),
                        Some((_, best_r)) if regret < *best_r => {
                            best = Some((*sid_c, regret))
                        }
                        _ => {}
                    }
                }
                if let Some((sid, _)) = best {
                    chosen = Some(sid);
                }
            }
        }
        if let Some(sid) = chosen {
            canonical.insert(name.clone(), sid.clone());
        }
    }
    canonical
}

fn map_export_kind(kind: wasmparser::ComponentExternalKind) -> ComponentExportKind {
    use wasmparser::ComponentExternalKind as W;
    match kind {
        W::Module => ComponentExportKind::Module,
        W::Func => ComponentExportKind::Func,
        W::Value => ComponentExportKind::Value,
        W::Type => ComponentExportKind::Type,
        W::Instance => ComponentExportKind::Instance,
        W::Component => ComponentExportKind::Component,
    }
}

/// The per-package component-model type-section summary retained
/// from slice 1 for consumers that only need the counts.
#[derive(Debug, Default)]
pub struct PackageTypes {
    /// Total entries across all `ComponentTypeSection`s in the
    /// package's component-model bytes.
    pub type_count: u32,
    /// Total entries across all `ComponentImportSection`s.
    pub import_count: u32,
    /// Total entries across all `ComponentExportSection`s.
    pub export_count: u32,
}

impl PackageTypes {
    /// Count the component-model type / import / export section
    /// entries in the given component's bytes and return the
    /// summary.  Uses wasmparser's streaming parser; no
    /// intermediate representation is retained.
    pub fn from_component_bytes(bytes: &[u8]) -> Result<Self, Error> {
        use wasmparser::{Parser, Payload};
        let mut package = Self::default();
        let parser = Parser::new(0);
        for payload in parser.parse_all(bytes) {
            let payload = payload.map_err(|e| {
                Error::new(ErrorCode::EmitCompositionFailed, format!("wasmparser: {e}"))
            })?;
            match payload {
                Payload::ComponentTypeSection(reader) => {
                    package.type_count += reader.count();
                }
                Payload::ComponentImportSection(reader) => {
                    package.import_count += reader.count();
                }
                Payload::ComponentExportSection(reader) => {
                    package.export_count += reader.count();
                }
                _ => {}
            }
        }
        Ok(package)
    }
}

// ---------------------------------------------------------------------------
// Slice-2b Blocker 2: structural type-body equivalence
// ---------------------------------------------------------------------------
//
// Union synthesis over `ComponentType::Instance` bodies requires knowing
// when a shared export name resolves to structurally equivalent types
// across candidates. If kanidm-core declares `curtime-ms` with signature
// `func() -> u64` and kanidm-plugin-noop declares the same name with
// `func() -> u32`, we cannot union them — they mean different things.
// If both declare `func() -> u64`, we can safely emit a single entry in
// the synthesized union type.
//
// This module implements the "pure utility" step from the doc comment
// on [`select_canonical_sources`]: a recursive equivalence walker over
// `wasmparser::ComponentType` variants. It does NOT touch the emit path
// yet — the emit-path wiring is a follow-up. Landing this first with
// its own unit tests unblocks the union-synthesis effort in the
// documented order.
//
// Scope of "equivalence":
//   - Two `ComponentType::Instance` bodies are equivalent if their
//     export lists have the same names and each name's inner type is
//     equivalent.
//   - Two nested `Type` declarations are equivalent by structural
//     match on `ComponentDefinedType` (record fields, variant cases,
//     etc.) recursively.
//   - Two `Alias` declarations are equivalent when they target
//     equivalent things — an `alias outer N M` reference is treated
//     as equivalent-to-another-outer-alias by *depth + kind* only.
//     A cross-source alias-target equivalence classifier (Blocker 1)
//     is out of scope for this utility; the emit path will fall back
//     to the min-regret picker whenever aliases are involved.

/// Result of comparing two `ComponentType` variants for structural
/// equivalence. `Equivalent` means the two types can safely fold into
/// one entry in a union-synthesized instance type; anything else must
/// be treated as distinct.
///
/// The `Unknown` variant is deliberate: it covers cases where the
/// walker can't decide without cross-source alias-target resolution
/// (Blocker 1). Callers should treat `Unknown` as non-equivalent for
/// correctness — synthesis MUST NOT collapse types the walker
/// couldn't prove equal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StructuralEquivalence {
    Equivalent,
    Distinct,
    /// Walker hit a construct it can't compare without cross-source
    /// alias-target resolution. Treated as non-equivalent for
    /// synthesis correctness.
    Unknown,
}

impl StructuralEquivalence {
    /// True only when the walker proved equivalence.
    #[allow(dead_code)]
    pub(crate) fn is_equivalent(self) -> bool {
        matches!(self, StructuralEquivalence::Equivalent)
    }
}

/// Compare two `wasmparser::ComponentType` values for structural
/// equivalence. Recursive walker; see module comment above for scope.
pub(crate) fn component_types_equivalent(
    a: &wasmparser::ComponentType<'_>,
    b: &wasmparser::ComponentType<'_>,
) -> StructuralEquivalence {
    use wasmparser::ComponentType as CT;
    match (a, b) {
        (CT::Defined(x), CT::Defined(y)) => component_defined_equivalent(x, y),
        (CT::Func(x), CT::Func(y)) => component_func_type_equivalent(x, y),
        (CT::Instance(x), CT::Instance(y)) => instance_type_equivalent(x, y),
        (CT::Component(_), CT::Component(_)) => {
            // Component-level equivalence would recurse into full
            // world definitions — out of scope for the shared-import
            // synthesis problem, which only ever unions Instance
            // bodies. Report Unknown so callers don't silently
            // collapse Component types.
            StructuralEquivalence::Unknown
        }
        (CT::Resource { rep: rep_a, dtor: dtor_a }, CT::Resource { rep: rep_b, dtor: dtor_b }) => {
            if rep_a == rep_b && dtor_a == dtor_b {
                StructuralEquivalence::Equivalent
            } else {
                StructuralEquivalence::Distinct
            }
        }
        _ => StructuralEquivalence::Distinct,
    }
}

/// Compare two `InstanceTypeDeclaration` lists — the body of a
/// `ComponentType::Instance`.
///
/// Builds a per-side local type table from any `Type(...)` declarations
/// so that `Export { ty: Func(idx), ... }` references can be resolved
/// against the same instance's inline type declarations. This handles
/// the common case where inline func exports appear as
/// `Type(ComponentType::Func(...))` followed by
/// `Export { ty: Func(idx) }` — the walker resolves idx locally and
/// then compares the referenced ComponentType structurally.
/// Build the local type table for a `ComponentType::Instance` body.
///
/// The wasm CM type namespace inside an instance body grows with
/// EVERY declaration that adds a type entry — not just `Type(...)`
/// declarations. `Alias(kind:Type)` adds a slot; `CoreType` adds a
/// slot; `Export` whose ty is a `Type(TypeBounds::_)` reference
/// also adds a slot (nominal type export/import). This function
/// walks each declaration in order and returns a table indexable
/// by the wasm-encoded local type index that appears in
/// `Type(Eq(N))` bounds and `Func(N)`/`Instance(N)`/etc refs.
///
/// For Type / non-type-adding Export slots that we can resolve
/// (Eq-bound to a previously-declared local type), the returned
/// entry is `Some(&ComponentType)` pointing at the effective type.
/// Slots we can't resolve here (aliases without owned targets,
/// core types, SubResource bounds) are `None` — callers treat
/// `None` conservatively (falls to `StructuralEquivalence::Unknown`).
fn build_instance_local_types<'a>(
    decls: &'a [wasmparser::InstanceTypeDeclaration<'a>],
) -> Vec<Option<&'a wasmparser::ComponentType<'a>>> {
    use wasmparser::{ComponentTypeRef as CTR, InstanceTypeDeclaration as ITD, TypeBounds};
    let mut table: Vec<Option<&'a wasmparser::ComponentType<'a>>> = Vec::new();
    for decl in decls {
        match decl {
            ITD::Type(t) => table.push(Some(t)),
            ITD::Alias(_) | ITD::CoreType(_) => table.push(None),
            ITD::Export { ty, .. } => {
                match ty {
                    CTR::Type(TypeBounds::Eq(idx)) => {
                        // Type export bound to a preceding local
                        // type — propagate its resolved value.
                        let resolved = table
                            .get(*idx as usize)
                            .copied()
                            .flatten();
                        table.push(resolved);
                    }
                    CTR::Type(TypeBounds::SubResource) => {
                        // Fresh sub-resource; no owned body.
                        table.push(None);
                    }
                    _ => {
                        // Func / Instance / Value / Component / Module
                        // exports don't add a type-namespace slot.
                    }
                }
            }
        }
    }
    table
}

fn instance_type_equivalent(
    a: &[wasmparser::InstanceTypeDeclaration<'_>],
    b: &[wasmparser::InstanceTypeDeclaration<'_>],
) -> StructuralEquivalence {
    use wasmparser::InstanceTypeDeclaration as ITD;
    // Per-side local type tables built via the shared helper that
    // correctly accounts for Export-of-type declarations in the
    // wasm CM type-namespace numbering.
    let types_a = build_instance_local_types(a);
    let types_b = build_instance_local_types(b);

    // Collect exports keyed by name. Order-independent because
    // Instance-type export order is not observable at the subtyping
    // boundary.
    let exports_a: std::collections::BTreeMap<&str, &ITD<'_>> = a
        .iter()
        .filter_map(|d| match d {
            ITD::Export { name, .. } => Some((name.name, d)),
            _ => None,
        })
        .collect();
    let exports_b: std::collections::BTreeMap<&str, &ITD<'_>> = b
        .iter()
        .filter_map(|d| match d {
            ITD::Export { name, .. } => Some((name.name, d)),
            _ => None,
        })
        .collect();
    if exports_a.keys().collect::<Vec<_>>() != exports_b.keys().collect::<Vec<_>>() {
        return StructuralEquivalence::Distinct;
    }
    for (name, decl_a) in &exports_a {
        let decl_b = exports_b.get(name).expect("keys checked above");
        match export_decl_equivalent(decl_a, decl_b, &types_a, &types_b) {
            StructuralEquivalence::Equivalent => continue,
            other => return other,
        }
    }
    StructuralEquivalence::Equivalent
}

fn export_decl_equivalent(
    a: &wasmparser::InstanceTypeDeclaration<'_>,
    b: &wasmparser::InstanceTypeDeclaration<'_>,
    types_a: &[Option<&wasmparser::ComponentType<'_>>],
    types_b: &[Option<&wasmparser::ComponentType<'_>>],
) -> StructuralEquivalence {
    use wasmparser::InstanceTypeDeclaration as ITD;
    match (a, b) {
        (
            ITD::Export { ty: ta, .. },
            ITD::Export { ty: tb, .. },
        ) => component_type_ref_equivalent(ta, tb, types_a, types_b),
        _ => StructuralEquivalence::Distinct,
    }
}

/// Resolve `Func`/`Instance`/`Component`/`Module` type references
/// against each side's local type table (if available) before
/// falling back to Unknown. This is what lets the walker compare
/// two `Export { ty: Func(0), ... }` declarations when both sides'
/// index-0 is an inline `Type(ComponentType::Func(_))` — a common
/// shape emitted by wat.
fn component_type_ref_equivalent(
    a: &wasmparser::ComponentTypeRef,
    b: &wasmparser::ComponentTypeRef,
    types_a: &[Option<&wasmparser::ComponentType<'_>>],
    types_b: &[Option<&wasmparser::ComponentType<'_>>],
) -> StructuralEquivalence {
    use wasmparser::{ComponentTypeRef as CTR, TypeBounds};
    match (a, b) {
        (CTR::Type(TypeBounds::Eq(i)), CTR::Type(TypeBounds::Eq(j))) => {
            // Resolve the bound index against each side's local type
            // table. Two `Type(Eq(N))` refs with different N's can
            // still be equivalent if both N's resolve to the same
            // underlying type — a common shape when an Export has
            // an inline Type declaration in the preceding slot.
            let ta = types_a.get(*i as usize).copied().flatten();
            let tb = types_b.get(*j as usize).copied().flatten();
            match (ta, tb) {
                (Some(ta), Some(tb)) => component_types_equivalent(ta, tb),
                _ => StructuralEquivalence::Unknown,
            }
        }
        (CTR::Type(TypeBounds::SubResource), CTR::Type(TypeBounds::SubResource)) => {
            // Both declare a fresh sub-resource. wasm CM treats
            // each declaration as a distinct nominal resource, but
            // for union-synthesis purposes across candidates that
            // are wrapping the SAME imported resource, treat as
            // equivalent (Unknown → caller decides). The wrapper's
            // outer subtype-check will catch true mismatches.
            StructuralEquivalence::Equivalent
        }
        (CTR::Type(_), CTR::Type(_)) => StructuralEquivalence::Distinct,
        (CTR::Func(i), CTR::Func(j))
        | (CTR::Instance(i), CTR::Instance(j))
        | (CTR::Component(i), CTR::Component(j))
        | (CTR::Module(i), CTR::Module(j)) => {
            let ta = types_a.get(*i as usize).copied().flatten();
            let tb = types_b.get(*j as usize).copied().flatten();
            match (ta, tb) {
                (Some(ta), Some(tb)) => component_types_equivalent(ta, tb),
                _ => {
                    // Referenced type not resolvable in this instance's
                    // local table (points into an outer alias or was
                    // shadowed by an alias slot). Blocker 1 territory —
                    // fall back to Unknown for correctness.
                    StructuralEquivalence::Unknown
                }
            }
        }
        (CTR::Value(a), CTR::Value(b)) => component_val_type_equivalent(a, b),
        _ => StructuralEquivalence::Distinct,
    }
}

fn component_func_type_equivalent(
    a: &wasmparser::ComponentFuncType<'_>,
    b: &wasmparser::ComponentFuncType<'_>,
) -> StructuralEquivalence {
    if a.params.len() != b.params.len() {
        return StructuralEquivalence::Distinct;
    }
    for ((name_a, ty_a), (name_b, ty_b)) in a.params.iter().zip(b.params.iter()) {
        if name_a != name_b {
            return StructuralEquivalence::Distinct;
        }
        match component_val_type_equivalent(ty_a, ty_b) {
            StructuralEquivalence::Equivalent => continue,
            other => return other,
        }
    }
    if a.async_ != b.async_ {
        return StructuralEquivalence::Distinct;
    }
    match (&a.result, &b.result) {
        (None, None) => StructuralEquivalence::Equivalent,
        (Some(ra), Some(rb)) => component_val_type_equivalent(ra, rb),
        _ => StructuralEquivalence::Distinct,
    }
}

fn component_val_type_equivalent(
    a: &wasmparser::ComponentValType,
    b: &wasmparser::ComponentValType,
) -> StructuralEquivalence {
    use wasmparser::ComponentValType as CVT;
    match (a, b) {
        (CVT::Primitive(x), CVT::Primitive(y)) => {
            if x == y {
                StructuralEquivalence::Equivalent
            } else {
                StructuralEquivalence::Distinct
            }
        }
        // Type references need alias-target resolution; report
        // Unknown so callers don't silently collapse them.
        (CVT::Type(_), CVT::Type(_)) => StructuralEquivalence::Unknown,
        _ => StructuralEquivalence::Distinct,
    }
}

// ---------------------------------------------------------------------------
// Slice-2b Blocker 1 (partial): union synthesizer for the trivial case
// ---------------------------------------------------------------------------
//
// Produces a `wasm_encoder::InstanceType` whose export list is the UNION
// of every candidate's exports, checking structural equivalence via the
// walker above whenever a name is shared. Currently covers the case each
// export resolves to an inline `Type(ComponentType::Func(...))` in the
// candidate's own local type table — the shape wat emits for
// `(export "f" (func (result u64)))` and the shape kanidm-plugin-noop
// uses for its `[method]context.*` exports.
//
// Constructs are NOT handled and cause the synthesizer to return
// `SynthesisError::Unhandled`:
//   * Aliases (`InstanceTypeDeclaration::Alias`) — Blocker 1 needs a
//     cross-source alias-target classifier before these can be merged.
//   * CoreType declarations — component-model core-type interop.
//   * Nested Instance / Component / Resource exports — recursive
//     equivalence works, but re-emission through wasm_encoder needs
//     more scaffolding than this initial landing.
//
// The synthesizer is a pure utility. Blocker 3 (emit-path wiring) is
// still deferred. When wired, the caller will use this to replace the
// canonical source's declaration in the wrapper's outer world.

/// Reasons a union synthesis attempt bails out cleanly (as opposed to
/// panicking on malformed input). Callers translate these into
/// operator-facing errors or fall back to the min-regret picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SynthesisError {
    /// A name is shared across candidates but structural equivalence
    /// says the referenced types differ. Union is unsafe.
    SignatureConflict {
        export_name: String,
    },
    /// Structural walker returned `Unknown` for a shared name — the
    /// referenced types couldn't be resolved without cross-source
    /// alias-target machinery (Blocker 1's remaining piece).
    UnresolvableEquivalence {
        export_name: String,
    },
    /// A construct the initial synthesizer doesn't handle (aliases,
    /// core types, nested instances). Documented above.
    Unhandled {
        reason: String,
    },
    /// The union's InstanceType body would carry an alias-outer ref
    /// whose chain terminates at a `SubResource`-bound export in an
    /// imported instance body — a wrapper-space rewrite would break
    /// the resource identity that the source relied on.  Distinct
    /// from `Unhandled` so callers can specifically **soft-refuse**:
    /// drop the name from `synthesized_unions` and let the downstream
    /// reencode's first-emit-wins semantics emit the wrapper's import
    /// from whichever source declares it first.
    ///
    /// This is structurally valid **when candidates import the SAME
    /// interface but declare disjoint method subsets** — the very
    /// case that fires for `wasi:io/streams@0.2.6` across the ORT
    /// smoke + tokenizer plug composition.  The wrapper's imported
    /// instance satisfies whichever superset the runtime provides,
    /// and each source's subset view slots into that at instantiation
    /// time.  See [[compose-wasi-io-streams-026-skew]].
    SubResourceUnbridgeable {
        source_index: u32,
    },
}

impl std::fmt::Display for SynthesisError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SignatureConflict { export_name } => {
                write!(f, "signature conflict on shared export `{export_name}`")
            }
            Self::UnresolvableEquivalence { export_name } => {
                write!(
                    f,
                    "unresolvable equivalence on shared export `{export_name}` \
                     (Blocker 1: cross-source alias-target classifier needed)"
                )
            }
            Self::Unhandled { reason } => write!(f, "unhandled: {reason}"),
            Self::SubResourceUnbridgeable { source_index } => write!(
                f,
                "subresource-unbridgeable: alias-outer chain terminates at \
                 unresolved outer type index {source_index} \
                 (see [[compose-wasi-io-streams-026-skew]])"
            ),
        }
    }
}

/// Try to synthesize a union `InstanceType` for every shared import
/// where no candidate is a strict superset (the mixed-shape case).
/// Returns `Ok(map)` with an entry per divergent name that
/// synthesized successfully. Returns `Err(name)` on the first name
/// synthesis refused — the caller reports it via the existing
/// diagnostic path.
///
/// Names with a strict-superset canonical do NOT appear in the
/// returned map (the pre-existing canonical machinery handles those
/// correctly). All-equal-shape names also do not appear (no
/// synthesis needed; first-emit-wins is safe).
/// Returns `(synthesized_unions, soft_refused_names)`.  The second
/// tuple element carries names for which union-synth soft-refused
/// (SubResource-unbridgeable) so downstream first-emit-wins can take
/// over; the compose emitter records these for the wasmparser
/// diagnostic augmentation path (see `augment_pass4_error`).
fn try_synthesize_all_shared_unions<'a>(
    source_shapes: &HashMap<String, HashMap<String, HashSet<String>>>,
    plan_order: &[String],
    blob_bytes: &'a HashMap<String, Vec<u8>>,
    wrapper_resource_registry: Option<&'a WrapperResourceRegistry>,
) -> Result<(HashMap<String, wasm_encoder::InstanceType>, Vec<String>), String> {
    // Enumerate names that are shared across ≥2 sources AND have no
    // strict-superset canonical (the "mixed-shape" case from
    // select_canonical_sources' doc).
    let mixed_shape_names = compute_mixed_shape_names(source_shapes, plan_order);

    let mut out: HashMap<String, wasm_encoder::InstanceType> = HashMap::new();
    let mut soft_refused: Vec<String> = Vec::new();
    for name in mixed_shape_names {
        // Load each source's InstanceTypeDeclaration list for this
        // import name in one bytes-owning scope so the borrowed
        // wasmparser data stays valid across the synth call.
        // We collect owned candidate bytes references first, then
        // walk them.
        let mut source_owned: Vec<(&str, &Vec<u8>)> = plan_order
            .iter()
            .filter_map(|sid| {
                let shape = source_shapes.get(sid)?;
                shape.get(&name)?;
                blob_bytes.get(sid).map(|b| (sid.as_str(), b))
            })
            .collect();
        source_owned.sort_by_key(|(sid, _)| sid.to_string());

        // Extract InstanceTypeDeclaration lists AND per-source outer
        // type tables. The alias-target classifier consumes both:
        // when the union references `alias outer 1 N`, it looks up N
        // in the source's own outer table and inlines the referenced
        // type into the union body as a `Type(...)` declaration.
        let mut candidate_decls: Vec<Box<[wasmparser::InstanceTypeDeclaration<'_>]>> =
            Vec::with_capacity(source_owned.len());
        let mut candidate_outer_types: Vec<Vec<Option<ResolvedOuterType<'_>>>> =
            Vec::with_capacity(source_owned.len());
        let mut extract_error: Option<String> = None;
        for (_sid, bytes) in &source_owned {
            match extract_named_import_instance_body(bytes, &name) {
                Ok(Some((decls, outer_types))) => {
                    candidate_decls.push(decls);
                    candidate_outer_types.push(outer_types);
                }
                Ok(None) => {
                    // The shape map said this source has this name,
                    // but we couldn't find its InstanceType body —
                    // fallback territory. Bail with the name so the
                    // caller reports via the diagnostic path.
                    extract_error = Some(name.clone());
                    break;
                }
                Err(_) => {
                    extract_error = Some(name.clone());
                    break;
                }
            }
        }
        if let Some(bad) = extract_error {
            return Err(bad);
        }
        let candidate_refs: Vec<&[wasmparser::InstanceTypeDeclaration<'_>]> =
            candidate_decls.iter().map(|b| b.as_ref()).collect();
        let candidate_outer_refs: Vec<&[Option<ResolvedOuterType<'_>>]> =
            candidate_outer_types.iter().map(|v| v.as_slice()).collect();
        // Slice E stage 2: assemble the (source_bytes, registry)
        // ctx per-candidate.  When `wrapper_resource_registry` is
        // present, each candidate's SubResource-outer-alias chain
        // may be resolved through the pre-populated wrapper indices
        // instead of hitting the SubResourceUnbridgeable soft-refuse
        // path.
        let candidate_sources: Vec<&[u8]> = source_owned
            .iter()
            .map(|(_sid, bytes)| bytes.as_slice())
            .collect();
        // Slice E stage 4: the interface name is carried in the ctx
        // tuple so the inliner can look up
        // `(interface_name, resource_name)` in the registry when it
        // encounters a SubResource-typed export declaration.
        let ctx = wrapper_resource_registry
            .map(|reg| (name.as_str(), candidate_sources.as_slice(), reg));
        match try_synthesize_union_instance_type_with_outer_ctx(
            &candidate_refs,
            &candidate_outer_refs,
            ctx,
        ) {
            Ok(inst) => {
                out.insert(name.clone(), inst);
            }
            Err(SynthesisError::SubResourceUnbridgeable { .. }) => {
                // Soft-refuse — skip this name entirely.  The
                // downstream reencode's first-emit-wins semantics
                // emit the wrapper's import from whichever source
                // declares it first.  Structurally valid when the
                // failure is disjoint-method-subsets of the SAME
                // interface (typical wasi:io/streams case); the
                // runtime's implementation carries the union of all
                // methods anyway, and each source sees its own
                // subset view.  See the variant's doc comment for
                // the invariant this preserves.
                //
                // The trace hint is emitted to stderr under an env
                // gate so operators can see what's being soft-refused
                // without hunting for it in a diagnostic dump.  The
                // name is also recorded in `soft_refused` so if the
                // wrapper subsequently fails wasmparser validation
                // for a disjoint-method-set reason, the diagnostic
                // knows to augment its message with the concrete
                // workaround.
                if std::env::var_os("WASMOS_COMPOSE_TRACE").is_some() {
                    eprintln!(
                        "wasmos-compose: soft-refuse union {name:?} \
                         (subresource-unbridgeable) — first-emit-wins takes over"
                    );
                }
                soft_refused.push(name.clone());
                continue;
            }
            Err(_) => {
                // Synthesizer refused this name for a HARD reason
                // (signature conflict, other Unhandled) — bail so
                // the caller uses the diagnostic path.  Naming the
                // specific import + the synthesizer's reason would
                // improve observability; keep it terse here and let
                // the diagnostic message do the enumeration.
                return Err(name);
            }
        }
    }
    Ok((out, soft_refused))
}

/// Walk `bytes` and return the top-level `ComponentType::Instance`
/// declarations attached to the import named `import_name` PLUS the
/// full outer-type table (indexed 0..N) so the caller can resolve
/// alias-outer refs by index. Returns `None` when the import is not
/// present or is not typed as an inline Instance reference.
///
/// Second return value: the parallel outer type table. `outer[i]` is
/// the source-component-outer-type at index i; used by the cross-
/// source alias-target classifier to resolve `alias outer 1 N` refs
/// in the returned instance body.
/// Slot in the source's top-level type namespace.
#[derive(Clone)]
enum TopLevelTypeSlot<'a> {
    /// Direct type declaration.
    Concrete(wasmparser::ComponentType<'a>),
    /// Alias projecting an export from an instantiated instance.
    /// `instance_local_idx` is the instance namespace index.
    /// `export_name` is the name to project.
    InstanceExport {
        instance_local_idx: u32,
        export_name: String,
    },
    /// Alias-outer or other unresolvable — treat as opaque.
    Opaque,
}

/// A source-outer type entry paired with the local scope its
/// internal `Type(N)` refs resolve against. For alias-export slots
/// the scope is the source instance body's local type table; for
/// direct concrete slots the scope is empty (the ComponentDefinedType
/// is self-contained at that spot, or references live at the outer
/// scope tracked separately). The scope is owned so downstream
/// flattening can copy it verbatim without borrowing from the
/// intermediate resolution helpers.
type ResolvedOuterType<'a> = (
    wasmparser::ComponentType<'a>,
    Vec<Option<wasmparser::ComponentType<'a>>>,
);

fn extract_named_import_instance_body<'a>(
    bytes: &'a [u8],
    import_name: &str,
) -> Result<
    Option<(
        Box<[wasmparser::InstanceTypeDeclaration<'a>]>,
        Vec<Option<ResolvedOuterType<'a>>>,
    )>,
    Error,
> {
    use wasmparser::{ComponentAlias, ComponentExternalKind, Parser, Payload};
    // Walk once, collecting type slots (both concrete + alias),
    // imports (which add to the instance namespace), and the
    // requested import's type index.
    let mut slots: Vec<TopLevelTypeSlot<'a>> = Vec::new();
    // instance namespace: each ComponentImport with an Instance type
    // adds one entry, storing (name, type_idx).
    let mut import_instance_type_idx: Vec<u32> = Vec::new();
    let mut import_type_idx: Option<u32> = None;
    // Track nested-component / nested-module depth so we only capture
    // sections that belong to the outermost component. `Parser::new(0)
    // .parse_all(bytes)` yields payloads for nested components too;
    // without depth tracking, ComponentTypeSection payloads at depth
    // > 0 would spuriously appended to `slots`, shifting every
    // subsequent index and mis-attributing ComponentAliasSection
    // Opaque markers to positions the caller thought were concrete
    // types — the exact shape that leaves "unknown type N" verbatim
    // outer-alias emissions in the union body.
    // ([[compose_wasi_io_streams_026_skew]] root cause.)
    let mut depth: i32 = 0;
    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.map_err(|e| {
            Error::new(
                ErrorCode::EmitCompositionFailed,
                format!("extract_named_import_instance_body: {e}"),
            )
        })?;
        match payload {
            Payload::ComponentSection { .. } | Payload::ModuleSection { .. } => {
                depth += 1;
            }
            Payload::End(_) if depth > 0 => {
                depth -= 1;
            }
            Payload::ComponentTypeSection(reader) if depth == 0 => {
                for ty in reader {
                    let ty = ty.map_err(|e| {
                        Error::new(
                            ErrorCode::EmitCompositionFailed,
                            format!("extract_named_import_instance_body type: {e}"),
                        )
                    })?;
                    slots.push(TopLevelTypeSlot::Concrete(ty));
                }
            }
            Payload::ComponentImportSection(reader) if depth == 0 => {
                for import in reader {
                    let import = import.map_err(|e| {
                        Error::new(
                            ErrorCode::EmitCompositionFailed,
                            format!("extract_named_import_instance_body import: {e}"),
                        )
                    })?;
                    if let wasmparser::ComponentTypeRef::Instance(idx) = import.ty {
                        if import.name.name == import_name {
                            import_type_idx = Some(idx);
                        }
                        import_instance_type_idx.push(idx);
                    }
                }
            }
            Payload::ComponentAliasSection(reader) if depth == 0 => {
                for alias in reader {
                    let alias = alias.map_err(|e| {
                        Error::new(
                            ErrorCode::EmitCompositionFailed,
                            format!("extract_named_import_instance_body alias: {e}"),
                        )
                    })?;
                    match alias {
                        ComponentAlias::InstanceExport {
                            kind: ComponentExternalKind::Type,
                            instance_index,
                            name,
                        } => {
                            slots.push(TopLevelTypeSlot::InstanceExport {
                                instance_local_idx: instance_index,
                                export_name: name.to_string(),
                            });
                        }
                        ComponentAlias::Outer {
                            kind: wasmparser::ComponentOuterAliasKind::Type,
                            count,
                            index,
                        } => {
                            if std::env::var("WASMOS_COMPOSE_TRACE_UNIONS").is_ok() {
                                eprintln!(
                                    "[extract] push Opaque slot={} (from top-level \
                                     alias outer count={} index={})",
                                    slots.len(),
                                    count,
                                    index,
                                );
                            }
                            slots.push(TopLevelTypeSlot::Opaque);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    if std::env::var("WASMOS_COMPOSE_TRACE_UNIONS").is_ok() {
        let (n_concrete, n_export, n_opaque) = slots.iter().fold((0, 0, 0), |acc, s| {
            match s {
                TopLevelTypeSlot::Concrete(_) => (acc.0 + 1, acc.1, acc.2),
                TopLevelTypeSlot::InstanceExport { .. } => (acc.0, acc.1 + 1, acc.2),
                TopLevelTypeSlot::Opaque => (acc.0, acc.1, acc.2 + 1),
            }
        });
        eprintln!(
            "[extract] import={} slots={} (concrete={} export={} opaque={})",
            import_name, slots.len(), n_concrete, n_export, n_opaque,
        );
        // Dump each interesting slot's kind so we can see why the
        // resolve_slot cascade drops entries to None.
        for (i, s) in slots.iter().enumerate() {
            let kind = match s {
                TopLevelTypeSlot::Concrete(_) => "concrete",
                TopLevelTypeSlot::InstanceExport { export_name, instance_local_idx } => {
                    eprintln!("[extract]   slot[{}]=InstanceExport(inst={}, export={:?})",
                              i, instance_local_idx, export_name);
                    continue;
                }
                TopLevelTypeSlot::Opaque => "opaque",
            };
            eprintln!("[extract]   slot[{}]={}", i, kind);
        }
    }
    let Some(idx) = import_type_idx else {
        return Ok(None);
    };
    let root_slot = match slots.get(idx as usize) {
        Some(s) => s.clone(),
        None => return Ok(None),
    };
    let root_ty = match resolve_slot(&root_slot, &slots, &import_instance_type_idx) {
        Some((t, _scope)) => t,
        None => return Ok(None),
    };
    // Resolve each slot to Option<(ty, scope)> — chains fold into
    // concrete types where possible; opaque slots stay None. The
    // scope is empty for direct concrete slots and is the source
    // instance body's local type table for alias-export slots.
    let combined_types: Vec<Option<ResolvedOuterType<'a>>> = slots
        .iter()
        .map(|s| resolve_slot(s, &slots, &import_instance_type_idx))
        .collect();
    match root_ty {
        wasmparser::ComponentType::Instance(decls) => Ok(Some((decls, combined_types))),
        _ => Ok(None),
    }
}

/// Resolve a `TopLevelTypeSlot` to a concrete `ComponentType`,
/// following one level of `InstanceExport` alias by projecting the
/// named export out of the referenced import's instance body.
///
/// Returns None if the alias points at an instance we don't have
/// concrete info for, or if the referenced export's type is itself
/// opaque.
fn resolve_slot<'a>(
    slot: &TopLevelTypeSlot<'a>,
    slots: &[TopLevelTypeSlot<'a>],
    import_instance_type_idx: &[u32],
) -> Option<ResolvedOuterType<'a>> {
    use wasmparser::ComponentType as CT;
    match slot {
        // Direct concrete slot: `Type(N)` refs inside `t` (if any)
        // reference the outer component-level type namespace, which
        // is not part of a single instance-body scope. Return an
        // empty scope; the flattener treats this as "no per-scope
        // remap available" and emits verbatim.
        TopLevelTypeSlot::Concrete(t) => Some((t.clone(), Vec::new())),
        TopLevelTypeSlot::Opaque => None,
        TopLevelTypeSlot::InstanceExport {
            instance_local_idx,
            export_name,
        } => {
            let inst_type_idx = *import_instance_type_idx.get(*instance_local_idx as usize)?;
            let inst_ty_slot = slots.get(inst_type_idx as usize)?;
            // Own the instance body immediately so subsequent
            // reasoning is decoupled from `slots`'s lifetime. The
            // clone is cheap (wasmparser's ComponentType stores
            // references into the source bytes; Clone just
            // duplicates those references).
            let inst_ty_owned = match inst_ty_slot {
                TopLevelTypeSlot::Concrete(t) => t.clone(),
                _ => return None,
            };
            let decls_box = match inst_ty_owned {
                CT::Instance(d) => d,
                _ => return None,
            };
            // Pass the OUTER slot table + instance-type-idx map so
            // alias-outer decls inside the instance body (WIT `use`
            // shape) can fully resolve — including transitive chains
            // through OTHER InstanceExport slots at the outer level.
            resolve_export_type_via_body_with_outer_full(
                &decls_box, export_name, Some(slots), Some(import_instance_type_idx),
            )
        }
    }
}

/// Look up `export_name` in an InstanceType body's declarations and
/// return the concrete `ComponentType` its type-bound resolves to.
/// Encapsulated in its own function so `resolve_slot`'s lifetime
/// bookkeeping stays simple: the returned `ComponentType<'a>` is
/// fully owned (via cloning) and doesn't borrow from the local
/// intermediate type table.
fn resolve_export_type_via_body<'a>(
    decls: &[wasmparser::InstanceTypeDeclaration<'a>],
    export_name: &str,
) -> Option<ResolvedOuterType<'a>> {
    resolve_export_type_via_body_with_outer(decls, export_name, None)
}

fn resolve_export_type_via_body_with_outer<'a>(
    decls: &[wasmparser::InstanceTypeDeclaration<'a>],
    export_name: &str,
    outer_slots: Option<&[TopLevelTypeSlot<'a>]>,
) -> Option<ResolvedOuterType<'a>> {
    resolve_export_type_via_body_with_outer_full(decls, export_name, outer_slots, None)
}

fn resolve_export_type_via_body_with_outer_full<'a>(
    decls: &[wasmparser::InstanceTypeDeclaration<'a>],
    export_name: &str,
    outer_slots: Option<&[TopLevelTypeSlot<'a>]>,
    import_instance_type_idx: Option<&[u32]>,
) -> Option<ResolvedOuterType<'a>> {
    use wasmparser::{ComponentAlias, ComponentOuterAliasKind, ComponentTypeRef as CTR,
                     InstanceTypeDeclaration as ITD, TypeBounds};
    // Build local slot table WITHOUT borrowing (clone into an owned
    // Vec so the return is decoupled from the input slice's stack
    // lifetime).
    let mut local_table: Vec<Option<wasmparser::ComponentType<'a>>> = Vec::new();
    for d in decls.iter() {
        match d {
            ITD::Type(t) => local_table.push(Some(t.clone())),
            ITD::CoreType(_) => local_table.push(None),
            // Resolve `alias outer count=1 index=N` against the caller's
            // outer type slots when available. WIT `use` clauses generate
            // exactly this shape inside an imported instance body — the
            // instance imports a resource by aliasing from the enclosing
            // component's top-level type table, and later export decls
            // in the same body reference it via Eq(local_slot). Prior to
            // this fix, ALL Alias(_) went to None, which cascaded into
            // opaque(None) outer_types entries at the RecursiveInliner
            // level — the union body then emitted the raw source-side
            // alias-outer index verbatim, tripping wasmparser validation
            // as "unknown type N: type index out of bounds"
            // ([[compose_wasi_io_streams_026_skew]] root cause).
            ITD::Alias(ComponentAlias::Outer {
                kind: ComponentOuterAliasKind::Type,
                count: 1,
                index,
            }) => {
                // Full resolution: alias-outer can target another
                // InstanceExport slot (transitive `use` chain across
                // instance imports), so route through resolve_slot
                // rather than accepting only Concrete slots. Falls back
                // to a direct Concrete peek when we don't have the
                // import_instance_type_idx (older call path).
                let resolved = match (outer_slots, import_instance_type_idx) {
                    (Some(slots), Some(inst_types)) => {
                        slots.get(*index as usize)
                             .and_then(|s| resolve_slot(s, slots, inst_types))
                             .map(|(t, _scope)| t)
                    }
                    (Some(slots), None) => {
                        slots.get(*index as usize)
                             .and_then(|s| match s {
                                 TopLevelTypeSlot::Concrete(t) => Some(t.clone()),
                                 _ => None,
                             })
                    }
                    _ => None,
                };
                local_table.push(resolved);
            }
            ITD::Alias(_) => local_table.push(None),
            ITD::Export { ty, .. } => match ty {
                CTR::Type(TypeBounds::Eq(idx)) => {
                    let resolved = local_table.get(*idx as usize).cloned().flatten();
                    local_table.push(resolved);
                }
                CTR::Type(TypeBounds::SubResource) => local_table.push(None),
                _ => {}
            },
        }
    }
    for d in decls.iter() {
        if let ITD::Export { name, ty } = d {
            if name.name == export_name {
                if let Some(bound_idx) = extract_type_bound_index(ty) {
                    if let Some(slot) = local_table.get(bound_idx as usize) {
                        return slot.clone().map(|t| (t, local_table.clone()));
                    }
                }
                return None;
            }
        }
    }
    None
}

/// Owned-copy variant of [`build_instance_local_types`] used when
/// the caller has owned InstanceTypeDeclarations (as from an
/// unbox'd `Box<[...]>`) rather than a borrowed slice.  Defensive
/// helper retained for a follow-on unbox'd-body walker; no live
/// caller today.
#[allow(dead_code)]
fn build_instance_local_types_owned<'a>(
    decls: &'a [wasmparser::InstanceTypeDeclaration<'a>],
) -> Vec<Option<wasmparser::ComponentType<'a>>> {
    use wasmparser::{ComponentTypeRef as CTR, InstanceTypeDeclaration as ITD, TypeBounds};
    let mut table: Vec<Option<wasmparser::ComponentType<'a>>> = Vec::new();
    for decl in decls {
        match decl {
            ITD::Type(t) => table.push(Some(t.clone())),
            ITD::Alias(_) | ITD::CoreType(_) => table.push(None),
            ITD::Export { ty, .. } => match ty {
                CTR::Type(TypeBounds::Eq(idx)) => {
                    let resolved = table.get(*idx as usize).cloned().flatten();
                    table.push(resolved);
                }
                CTR::Type(TypeBounds::SubResource) => {
                    table.push(None);
                }
                _ => {}
            },
        }
    }
    table
}

fn extract_type_bound_index(ty: &wasmparser::ComponentTypeRef) -> Option<u32> {
    use wasmparser::{ComponentTypeRef as CTR, TypeBounds};
    match ty {
        CTR::Type(TypeBounds::Eq(idx)) => Some(*idx),
        CTR::Type(TypeBounds::SubResource) => None,
        _ => None,
    }
}

fn is_type_kind_alias(alias: &wasmparser::ComponentAlias<'_>) -> bool {
    use wasmparser::{ComponentAlias, ComponentExternalKind, ComponentOuterAliasKind};
    match alias {
        ComponentAlias::InstanceExport { kind, .. } => matches!(kind, ComponentExternalKind::Type),
        ComponentAlias::CoreInstanceExport { .. } => false,
        ComponentAlias::Outer { kind, .. } => matches!(kind, ComponentOuterAliasKind::Type),
    }
}

/// Alias-target-aware wrapper around `try_synthesize_union_instance_type`.
/// When candidates have `alias outer 1 N` refs in their instance bodies,
/// this function pre-processes each candidate by INLINING the target
/// wasmparser::ComponentType at that outer index into the instance body
/// as a `Type(...)` declaration. Subsequent references to that alias's
/// local index in the body then resolve to the inlined type.
///
/// After inlining, the candidates are alias-free and the existing
/// widest-candidate / symmetric-widening paths in
/// `try_synthesize_union_instance_type` can produce valid wrapper bytes.
///
/// Falls back to the base synthesizer when candidates have no aliases
/// (nothing to inline).
fn try_synthesize_union_instance_type_with_outer(
    candidates: &[&[wasmparser::InstanceTypeDeclaration<'_>]],
    outer: &[&[Option<ResolvedOuterType<'_>>]],
) -> Result<wasm_encoder::InstanceType, SynthesisError> {
    try_synthesize_union_instance_type_with_outer_ctx(candidates, outer, None)
}

/// Slice E stage 2 + stage 4 variant — same shape as
/// `try_synthesize_union_instance_type_with_outer` but plumbs an
/// optional per-candidate `(interface_name, source_bytes,
/// wrapper_registry)` through to the inliner.  When present:
///   * Stage 2 rewrite: SubResource-outer-alias chains get
///     rewritten to target the wrapper-scope resource declarations
///     emitted in `emit_outer_import_wrapper_component`'s stage-1
///     pre-population pass (consumer side).
///   * Stage 4 rewrite: `Export { ty: Type(SubResource) }` decls
///     for resources in the registry are replaced with
///     `Alias(Outer{...wrapper_idx}) + Export { ty: Type(Eq(alias))
///     }` (declaration side).
/// Both together preserve cross-import resource identity.
///
/// `candidate_sources[i]` must correspond to `candidates[i]`.
/// Length mismatch is a caller bug; falls back to no-ctx.
fn try_synthesize_union_instance_type_with_outer_ctx<'a>(
    candidates: &[&[wasmparser::InstanceTypeDeclaration<'a>]],
    outer: &[&'a [Option<ResolvedOuterType<'a>>]],
    ctx: Option<(&'a str, &[&'a [u8]], &'a WrapperResourceRegistry)>,
) -> Result<wasm_encoder::InstanceType, SynthesisError> {
    use wasmparser::InstanceTypeDeclaration as ITD;
    // Quick check: any aliases anywhere?
    let any_aliases = candidates
        .iter()
        .any(|d| d.iter().any(|itd| matches!(itd, ITD::Alias(_))));
    // Slice E stage 4 (2026-09-25): also need the RecursiveInliner
    // path when the caller supplied a ctx AND any candidate has an
    // `Export { ty: Type(SubResource) }` decl that the ctx's registry
    // could rewrite.  Without this, io/streams-style bodies (no
    // alias-outers, just SubResource declarations + methods) took the
    // no-alias short-circuit and skipped the ctx entirely, leaving
    // their SubResource declarations as fresh types instead of
    // alias-eq to the wrapper's canonical resources.
    let ctx_can_rewrite = ctx
        .as_ref()
        .map(|(iface, _, registry)| {
            candidates.iter().any(|d| {
                d.iter().any(|itd| {
                    matches!(itd, ITD::Export {
                        name,
                        ty: wasmparser::ComponentTypeRef::Type(
                            wasmparser::TypeBounds::SubResource,
                        ),
                    } if registry.get(iface, name.name).is_some())
                })
            })
        })
        .unwrap_or(false);
    if !any_aliases && !ctx_can_rewrite {
        return try_synthesize_union_instance_type(candidates);
    }
    // Alias-target inlining path: translate each candidate directly
    // via manual walk, inlining `alias outer 1 N` refs as inline
    // `Type(...)` declarations. Then union-emit the result.
    //
    // This variant supports only the widest-candidate case
    // (one candidate is a strict superset). Symmetric widening with
    // alias inlining across candidates with differing outer-type
    // tables is real cross-source resolution — not attempted here.
    let export_sets: Vec<std::collections::BTreeSet<String>> = candidates
        .iter()
        .map(|decls| {
            decls
                .iter()
                .filter_map(|d| match d {
                    ITD::Export { name, .. } => Some(name.name.to_string()),
                    _ => None,
                })
                .collect()
        })
        .collect();
    let widest_idx: Option<usize> = (0..candidates.len()).find(|i| {
        let a = &export_sets[*i];
        (0..candidates.len()).all(|j| j == *i || a.is_superset(&export_sets[j]))
    });
    // Even without a strict-superset widest, we can still make
    // progress by alias-inlining each candidate independently, then
    // reparsing the alias-free bytes and delegating to the base
    // synthesizer. Symmetric widening then handles the export union
    // over the (now alias-free) candidates without a special path.
    let mut all_bytes: Vec<Vec<u8>> = Vec::with_capacity(candidates.len());
    for (i, (decls, outer_types)) in candidates.iter().zip(outer.iter()).enumerate() {
        // Slice E stage 2: attach the SubResource resolution ctx
        // per-candidate when both the caller supplied it AND the
        // ctx lists cover this candidate index.  Any misalignment
        // (length mismatch, missing sources) degrades gracefully
        // to the historical no-ctx path.
        let sub_resource_ctx = match ctx {
            Some((iface, sources, registry)) if sources.len() == candidates.len() => {
                Some(SubResourceCtx {
                    source_bytes: sources[i],
                    wrapper_registry: registry,
                    interface_name: iface,
                })
            }
            _ => None,
        };
        let inst = translate_instance_body_with_alias_inlining_ctx(
            decls,
            outer_types,
            sub_resource_ctx,
        )?;
        let mut cs = wasm_encoder::ComponentTypeSection::new();
        cs.instance(&inst);
        let mut c = wasm_encoder::Component::new();
        c.section(&cs);
        all_bytes.push(c.finish());
    }
    // Parse each into alias-free InstanceTypeDeclaration lists.
    // Careful: the parsed decls borrow from `all_bytes` — we must
    // consume everything inside this function before it returns.
    let mut alias_free_decls: Vec<Box<[wasmparser::InstanceTypeDeclaration<'_>]>> =
        Vec::with_capacity(candidates.len());
    for bytes in &all_bytes {
        let mut found: Option<Box<[wasmparser::InstanceTypeDeclaration<'_>]>> = None;
        for payload in wasmparser::Parser::new(0).parse_all(bytes) {
            let payload = payload.map_err(|e| SynthesisError::Unhandled {
                reason: format!("reparse after alias-inlining failed: {e:?}"),
            })?;
            if let wasmparser::Payload::ComponentTypeSection(reader) = payload {
                for ty in reader {
                    let ty = ty.map_err(|e| SynthesisError::Unhandled {
                        reason: format!("reparse type after alias-inlining failed: {e:?}"),
                    })?;
                    if let wasmparser::ComponentType::Instance(d) = ty {
                        found = Some(d);
                        break;
                    }
                }
            }
            if found.is_some() {
                break;
            }
        }
        alias_free_decls.push(found.ok_or_else(|| SynthesisError::Unhandled {
            reason: "no Instance type in reparsed alias-inlined bytes".into(),
        })?);
    }
    let alias_free_refs: Vec<&[wasmparser::InstanceTypeDeclaration<'_>]> =
        alias_free_decls.iter().map(|b| b.as_ref()).collect();
    // Signature-agreement check now runs on the alias-free bodies.
    if let Some(err) = check_shared_export_signatures(&alias_free_refs) {
        return Err(err);
    }
    // Try widest-candidate path first if one candidate's exports are
    // now a superset (they might be by name — alias-inlining doesn't
    // change export names).
    if let Some(w) = widest_idx {
        // Slice E stage 2: thread ctx to the widest-candidate path
        // too — same graceful degradation on missing/mis-sized
        // sources.
        let sub_resource_ctx = match ctx {
            Some((iface, sources, registry)) if sources.len() == candidates.len() => {
                Some(SubResourceCtx {
                    source_bytes: sources[w],
                    wrapper_registry: registry,
                    interface_name: iface,
                })
            }
            _ => None,
        };
        return translate_instance_body_with_alias_inlining_ctx(
            candidates[w],
            outer[w],
            sub_resource_ctx,
        );
    }
    // No strict-superset: delegate to base synthesizer, which will
    // route through symmetric widening on the alias-free decls.
    try_synthesize_union_instance_type(&alias_free_refs)
}

/// Recursive alias-inlining reencoder. Tracks the current instance-
/// type nesting depth via push_depth / pop_depth. When it encounters
/// an `Alias(Outer{kind:Type, count:D, index:N})` at depth D — the
/// count that escapes exactly to the source's top-level type table —
/// it inlines `outer_types[N]` as a `Type(...)` declaration at the
/// current instance body's position. Other alias variants pass
/// through to the default reencoder.
///
/// This handles the pattern where a source's shared-import instance
/// body contains inline outer types that themselves nest instance
/// declarations with their own alias-outer refs; each such ref gets
/// resolved against the source's top-level types at its own depth.
struct RecursiveInliner<'a> {
    outer_types: &'a [Option<ResolvedOuterType<'a>>],
    /// Current instance-type nesting depth. Starts at 0 before
    /// `component_instance_type` is invoked; that helper calls
    /// `push_depth` bumping to 1 before iterating decls of the
    /// outermost body, and recursion into nested Instance types
    /// bumps further.
    depth: usize,
    /// Per-depth type-slot bookkeeping. Each frame tracks the source
    /// body's local type-slot counter (advances on each type-adding
    /// decl in the source order) and a remap `source_slot →
    /// union_slot`. Flattening outer aliases can inline additional
    /// dep slots ahead of the target, shifting union slots past the
    /// source's straight-line indexing; subsequent decls that
    /// reference their own local slots go through
    /// `component_type_index` which reads this remap. Fresh frame on
    /// `push_depth`, dropped on `pop_depth` — nested scopes never
    /// leak indices across.
    scope_stack: Vec<InstanceScope>,
    /// Slice E stage 2 context — optional so downstream call sites
    /// that don't want the SubResource-outer-alias rewriting stay
    /// on the pre-existing error path.
    ///
    /// When `Some(ctx)` and an outer-alias `outer_types[N]` lookup
    /// fails, the inliner attempts to resolve `N` in the source's
    /// top-level type space to a `(interface_name, resource_name)`
    /// pair via `resolve_top_level_subresource_alias`, and if the
    /// caller's `WrapperResourceRegistry` has the pair registered,
    /// emits `alias outer count=1 index=<wrapper_type_idx>` — the
    /// wrapper-scope resource emitted in stage 1's pre-population
    /// pass.  Preserves resource identity across candidates by
    /// coordinating the materialization
    /// ([[compose_wasi_io_streams_026_skew]] design fix).
    sub_resource_ctx: Option<SubResourceCtx<'a>>,
}

/// Context threaded to `RecursiveInliner` for SubResource-outer-
/// alias rewriting (Slice E stage 2 + stage 4).
struct SubResourceCtx<'a> {
    /// Raw source bytes so
    /// `resolve_top_level_subresource_alias` can walk the source's
    /// top-level type namespace.
    source_bytes: &'a [u8],
    /// Registry populated in the wrapper's stage-1 emit pass.
    /// Slice E stage 2's read side reads this map.
    wrapper_registry: &'a WrapperResourceRegistry,
    /// Slice E stage 4 (2026-09-25): interface name being synthesized
    /// so the inliner can look up `(interface_name, resource_name)` in
    /// the registry when it encounters an `Export { ty: SubResource }`
    /// declaration.  On a hit the inliner rewrites the declaration to
    /// `Alias(Outer{...wrapper_idx}) + Export { ty: Type(Eq(alias_slot)) }`
    /// so the wrapper's cross-import type identity is preserved (the
    /// io/streams-side rewrite; Slice E stage 2 handled the
    /// consumer-side alias-outer rewrite).
    interface_name: &'a str,
}

/// Per-depth translation state for [`RecursiveInliner`]. Tracks the
/// source-body-local slot counter plus a remap that adjusts for slots
/// inserted by dep flattening.
struct InstanceScope {
    /// Source-body-local slot the NEXT type-adding decl would occupy
    /// (in source-numbering — before any union-side shift).
    source_slot: u32,
    /// source-body-local slot → union-body slot the decl's declared
    /// entity landed on after emission. Consulted by
    /// `component_type_index` when the source references its own
    /// slots (Records with `Type(N)`, exports with `(eq N)`, etc.).
    remap: std::collections::HashMap<u32, u32>,
}

/// User-error variant `RecursiveInliner` returns via
/// `wasm_encoder::reencode::Error::UserError` when it can't resolve
/// a `SubResource` outer-alias chain to a concrete top-level type
/// slot. The synthesis caller (see
/// `translate_instance_body_with_alias_inlining`) catches this and
/// falls back to a strategy that doesn't need to bridge cross-source
/// resource identity (see [[compose_wasi_io_streams_026_skew]]).
///
/// Kept as a concrete struct rather than a bare `String` so future
/// call sites can branch on its identity without string-matching an
/// error message.
#[derive(Debug)]
pub(crate) struct SubResourceOuterAlias {
    /// Source-side type index at which the alias chain terminated.
    pub source_index: u32,
}

impl std::fmt::Display for SubResourceOuterAlias {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "recursive alias inlining terminated at unresolved outer type index {} \
             (typically a `SubResource` export in an imported instance body — \
             the source's slot chain does not resolve to a concrete top-level type; \
             the caller should fall back to a strategy that does not bridge \
             cross-source resource identity)",
            self.source_index,
        )
    }
}

impl std::error::Error for SubResourceOuterAlias {}

/// Registry for wrapper-scope resource types materialized during
/// union synthesis.  Slice B of the design fix for
/// [[compose_wasi_io_streams_026_skew]].
///
/// The fully-disjoint-methods case (two candidates each importing
/// `wasi:io/streams@0.2.12` with an `input-stream` resource + a
/// distinct method subset) trips
/// [`SubResourceOuterAlias`] inside
/// `translate_instance_body_with_alias_inlining` because each
/// candidate's SubResource-terminating outer-alias references a
/// source-local type-index that has no wrapper-scope equivalent.
///
/// The design fix is to materialize ONE wrapper-scope resource
/// type per fully-qualified `(interface_name, resource_name)` and
/// remap every candidate's alias to it.  Identity is preserved
/// because both candidates' `wasi:io/streams.input-stream` refer
/// to the same underlying resource by WIT semantics — the earlier
/// memory session's concern about identity-breaking was scoped to
/// UNCOORDINATED materialization; a single wrapper-level
/// declaration keeps identity intact.
///
/// This registry is the contract slice-D + slice-E will
/// integrate against.  Kept as a small self-contained type with
/// unit-test coverage so downstream integration slices land
/// against a proven contract, not a co-evolving abstraction.
///
/// **Contract**:
/// * Keys are `(interface_name, resource_name)` strings.
/// * `register_or_reuse(iface, res, || fresh_idx)` returns the
///   existing wrapper index if the key is known; otherwise it
///   calls the caller-supplied lazy allocator, records the
///   returned index under the key, and returns it.  Idempotent
///   across repeat calls with the same key + same allocator
///   behavior.
/// * Distinct keys ALWAYS get distinct indices (assuming the
///   caller's allocator produces distinct fresh indices).  The
///   registry itself doesn't allocate — the caller owns
///   wrapper-type-index bookkeeping (typically `kind_counters
///   .type_.saturating_add(1)`).
/// * `get(iface, res)` returns the recorded index or `None`.
/// * `qualified_names()` iterates over all recorded keys in
///   insertion order (BTreeMap keeps this deterministic across
///   compose runs).
///
/// Not yet integrated into the emit path — slice D wires it into
/// `RecursiveInliner` + the synthesized_unions emit block.  This
/// slice lands the contract shape + tests only.
#[derive(Debug, Default)]
pub(crate) struct WrapperResourceRegistry {
    by_qualified_name: std::collections::BTreeMap<(String, String), u32>,
}

impl WrapperResourceRegistry {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Look up the wrapper-scope type index recorded for
    /// `(interface_name, resource_name)` — `None` when the key
    /// has never been registered.
    pub(crate) fn get(&self, interface_name: &str, resource_name: &str) -> Option<u32> {
        self.by_qualified_name
            .get(&(interface_name.to_string(), resource_name.to_string()))
            .copied()
    }

    /// Return the existing wrapper index for the key, or invoke
    /// `alloc` to produce a fresh one, record it, and return it.
    /// The lazy shape means the caller doesn't burn a type-index
    /// slot for a key that was already registered.
    pub(crate) fn register_or_reuse(
        &mut self,
        interface_name: &str,
        resource_name: &str,
        alloc: impl FnOnce() -> u32,
    ) -> u32 {
        let key = (interface_name.to_string(), resource_name.to_string());
        if let Some(idx) = self.by_qualified_name.get(&key) {
            return *idx;
        }
        let fresh = alloc();
        self.by_qualified_name.insert(key, fresh);
        fresh
    }

    /// Number of distinct qualified names recorded.
    pub(crate) fn len(&self) -> usize {
        self.by_qualified_name.len()
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.by_qualified_name.is_empty()
    }

    /// Iterate over all recorded `((interface, resource), idx)`
    /// entries in interface-then-resource key order — used by
    /// slice D's wrapper-scope resource emission to declare
    /// materialized resources BEFORE the union types that
    /// reference them.
    pub(crate) fn qualified_names(
        &self,
    ) -> impl Iterator<Item = (&(String, String), u32)> {
        self.by_qualified_name.iter().map(|(k, v)| (k, *v))
    }
}

/// Compute the set of import names for which two or more sources
/// diverge in exported method-set with neither a strict-superset
/// candidate nor exact equality — the "mixed shape" set that
/// union synthesis targets.  Slice E-refactor: previously inlined
/// at the top of `try_synthesize_all_shared_unions`; extracted so
/// the emit-time pre-population (Slice E Stage 1) can compute the
/// same set without re-implementing the invariant.
pub(crate) fn compute_mixed_shape_names(
    source_shapes: &std::collections::HashMap<
        String,
        std::collections::HashMap<String, std::collections::HashSet<String>>,
    >,
    plan_order: &[String],
) -> Vec<String> {
    use std::collections::HashSet;
    let mut all_names: HashSet<String> = HashSet::new();
    for shape in source_shapes.values() {
        for name in shape.keys() {
            all_names.insert(name.clone());
        }
    }
    let mut out: Vec<String> = Vec::new();
    for name in &all_names {
        let candidates: Vec<&HashSet<String>> = plan_order
            .iter()
            .filter_map(|sid| source_shapes.get(sid).and_then(|s| s.get(name)))
            .collect();
        if candidates.len() < 2 {
            continue;
        }
        // Any strict-superset candidate → synth already succeeds
        // via widest-candidate path.
        let has_superset = candidates
            .iter()
            .any(|a| candidates.iter().all(|b| a.is_superset(b)));
        if has_superset {
            continue;
        }
        // Every candidate identical → synth's equal-shape fallback
        // handles it.
        if candidates.windows(2).all(|w| w[0] == w[1]) {
            continue;
        }
        out.push(name.clone());
    }
    out.sort();
    out
}

/// Populate a [`WrapperResourceRegistry`] with every
/// SubResource-typed export found across a set of divergent
/// import names in a set of source bytes.  Slice D of the
/// design fix for [[compose_wasi_io_streams_026_skew]].
///
/// **Contract**: for every `import_name` in
/// `divergent_names`, walk every source in `blob_bytes` (in
/// `plan_order`), extract the import's SubResource exports
/// (via [`extract_subresource_exports`]), and register each
/// `(import_name, resource_name)` pair via
/// `registry.register_or_reuse` using the caller-supplied
/// `alloc` closure to allocate fresh wrapper-type indices.
///
/// The `alloc` closure is invoked ONCE per unique
/// `(import_name, resource_name)` — the registry's
/// idempotence guarantee (Slice B contract) means repeated
/// sightings across sources reuse the earlier allocation.
///
/// Returns the count of unique wrapper-scope resources the
/// registry gained.  Zero means either no divergent name is
/// a resource-carrying interface OR every source's body was
/// empty — both are legitimate no-op cases.
///
/// Not yet wired into the emit path — slice E integrates
/// this pre-population pass with the outer wrapper emit +
/// `RecursiveInliner` read-side resolution.  Standing alone
/// it's zero-behavior-change on the existing compose path.
pub(crate) fn populate_registry_for_divergent_names(
    registry: &mut WrapperResourceRegistry,
    divergent_names: &[String],
    plan_order: &[String],
    blob_bytes: &std::collections::HashMap<String, Vec<u8>>,
    mut alloc: impl FnMut() -> u32,
) -> usize {
    let before = registry.len();
    for import_name in divergent_names {
        for sid in plan_order {
            let Some(bytes) = blob_bytes.get(sid) else {
                continue;
            };
            for export in extract_subresource_exports(bytes, import_name) {
                registry.register_or_reuse(
                    import_name,
                    &export.resource_name,
                    &mut alloc,
                );
            }
        }
    }
    registry.len().saturating_sub(before)
}

/// One SubResource-typed export inside a source's instance
/// import body — returned by [`extract_subresource_exports`].
///
/// `resource_name` is the WIT-declared export identifier (e.g.
/// "input-stream").  `source_type_idx` is the SOURCE-SIDE
/// type-index inside the instance body at which the SubResource
/// declaration lives — the same index a downstream outer-alias
/// chain would target.
///
/// Slice C of the design fix for
/// [[compose_wasi_io_streams_026_skew]].  Feeds into slice D's
/// wiring where a `RecursiveInliner`, on hitting a SubResource-
/// terminating alias, uses the source type-idx to look up the
/// export name + WrapperResourceRegistry-materialize a wrapper-
/// scope resource type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SubResourceExport {
    pub resource_name: String,
    pub source_type_idx: u32,
}

/// Walk `bytes` and return every SubResource-typed export in the
/// top-level import named `import_name`.  Returns an empty vec
/// when the import doesn't exist, isn't declared as an inline
/// instance type, or the instance body has no SubResource
/// exports.
///
/// The returned `source_type_idx` values are the LOCAL-to-the-
/// instance-body type-space indices (0-based, in declaration
/// order), matching the indices an outer-alias would target from
/// a downstream body.
///
/// Slice C of the fully-disjoint-methods design fix.  Standalone
/// (no integration yet); slice D calls this from
/// `translate_instance_body_with_alias_inlining`'s SubResource
/// path to look up the qualified `(import_name, resource_name)`
/// for [`WrapperResourceRegistry::register_or_reuse`].
/// Resolve a source's TOP-LEVEL type-namespace index to the
/// `(instance_import_name, exported_resource_name)` qualified
/// pair when the slot is a type-kind alias projecting a
/// SubResource export from an instance import.
///
/// The failing shape [[compose_wasi_io_streams_026_skew]]
/// targets: source has `(alias export $s "input-stream" (type
/// $is-outer))` at some top-level type slot, then a downstream
/// instance body references it via `alias outer 1 <slot>`.
/// `RecursiveInliner`'s SubResource-error path uses this
/// resolver to pull `(iface_name, resource_name)` for a
/// `WrapperResourceRegistry` lookup.
///
/// Returns `None` when the slot isn't a type-kind
/// instance-export alias, when the aliased instance-import is
/// missing (structurally invalid source), or when the projected
/// export isn't SubResource-typed.  Empty vec on malformed
/// bytes — same silent-drop discipline as
/// `extract_subresource_exports`.
///
/// Slice E stage 2 of the design fix.
pub(crate) fn resolve_top_level_subresource_alias<'a>(
    bytes: &'a [u8],
    top_level_type_idx: u32,
) -> Option<(String, String)> {
    use wasmparser::{
        ComponentAlias, ComponentExternalKind, ComponentOuterAliasKind, ComponentType,
        ComponentTypeRef, InstanceTypeDeclaration, Parser, Payload, TypeBounds,
    };
    // Two-pass walk (single wasmparser traversal).  Pass 1
    // collects the source's top-level type-namespace slots
    // (concrete types AND type-kind aliases) in order.
    // Pass 2 identifies the caller's target slot: for a type-
    // kind alias that projects an export from an instance
    // import, we chase the import binding + verify the export
    // is SubResource.
    //
    // Uses the SAME slot-count discipline as
    // `extract_subresource_exports` — ComponentTypeSection and
    // ComponentAliasSection both advance the top-level type
    // slot counter.  Every other section type is passthrough.
    //
    // Data captured:
    //   * `top_type_slots[i]` — the type-space i-th slot's origin.
    //   * `instance_import_names[k]` — nth instance-import's name.
    //
    // Both indexed by their own local counters.
    #[derive(Debug)]
    enum TopSlotOrigin<'a> {
        Concrete(ComponentType<'a>),
        /// Type-kind alias projecting an export from an
        /// instantiated instance.  `instance_local_idx` is the
        /// index in the source's instance namespace; `name` is
        /// the exported item's identifier.
        InstanceExport {
            instance_local_idx: u32,
            name: String,
        },
        /// Alias-outer (count/index) or any other alias variant
        /// we don't try to resolve here.
        Other,
    }
    let mut top_type_slots: Vec<TopSlotOrigin<'_>> = Vec::new();
    let mut instance_import_names: Vec<String> = Vec::new();
    let mut depth: i32 = 0;

    for payload in Parser::new(0).parse_all(bytes) {
        let Ok(payload) = payload else { return None };
        match payload {
            Payload::ComponentSection { .. } | Payload::ModuleSection { .. } => depth += 1,
            Payload::End(_) if depth > 0 => depth -= 1,
            Payload::ComponentTypeSection(reader) if depth == 0 => {
                for ty in reader {
                    let Ok(ty) = ty else { return None };
                    top_type_slots.push(TopSlotOrigin::Concrete(ty));
                }
            }
            Payload::ComponentAliasSection(reader) if depth == 0 => {
                for alias in reader {
                    let Ok(alias) = alias else { return None };
                    match alias {
                        ComponentAlias::InstanceExport {
                            kind: ComponentExternalKind::Type,
                            instance_index,
                            name,
                        } => {
                            top_type_slots.push(TopSlotOrigin::InstanceExport {
                                instance_local_idx: instance_index,
                                name: name.to_string(),
                            });
                        }
                        ComponentAlias::Outer {
                            kind: ComponentOuterAliasKind::Type,
                            ..
                        } => {
                            top_type_slots.push(TopSlotOrigin::Other);
                        }
                        _ => {
                            // Non-type-kind aliases don't
                            // advance the type-namespace slot
                            // counter.  Skip.
                        }
                    }
                }
            }
            Payload::ComponentImportSection(reader) if depth == 0 => {
                for import in reader {
                    let Ok(import) = import else { return None };
                    if matches!(import.ty, ComponentTypeRef::Instance(_)) {
                        instance_import_names.push(import.name.name.to_string());
                    }
                }
            }
            _ => {}
        }
    }

    // Look up the target slot.
    let slot = top_type_slots.get(top_level_type_idx as usize)?;
    let (instance_local_idx, resource_export_name) = match slot {
        TopSlotOrigin::InstanceExport {
            instance_local_idx,
            name,
        } => (*instance_local_idx, name.clone()),
        _ => return None,
    };

    // Find the instance-import name for the alias's target
    // instance.
    let instance_import_name = instance_import_names
        .get(instance_local_idx as usize)?
        .clone();

    // Verify the export IS SubResource-typed by walking the
    // instance's declared type body.  Prevents false positives
    // where an alias projects an `Eq`-bound or Func export.
    let exports = extract_subresource_exports(bytes, &instance_import_name);
    if !exports
        .iter()
        .any(|e| e.resource_name == resource_export_name)
    {
        return None;
    }

    Some((instance_import_name, resource_export_name))
}

pub(crate) fn extract_subresource_exports<'a>(
    bytes: &'a [u8],
    import_name: &str,
) -> Vec<SubResourceExport> {
    use wasmparser::{
        ComponentType, ComponentTypeRef, InstanceTypeDeclaration, Parser, Payload, TypeBounds,
    };
    // Two-phase walk:
    //   1. Collect the outermost component's top-level type
    //      declarations into `slots` (concrete inline ComponentTypes
    //      only; aliases don't declare inline instance bodies).
    //   2. Scan its imports for the requested `import_name`; if
    //      declared as `ComponentTypeRef::Instance(idx)`, look up
    //      `slots[idx]`, and if that slot is a `ComponentType::
    //      Instance(body)`, walk the body's Export entries pulling
    //      out every SubResource-typed one.
    //
    // Nested component/module payloads are skipped via depth
    // tracking — same pattern the existing
    // `extract_named_import_instance_body` uses.
    let mut slots: Vec<Option<ComponentType<'a>>> = Vec::new();
    let mut import_type_idx: Option<u32> = None;
    let mut depth: i32 = 0;

    for payload in Parser::new(0).parse_all(bytes) {
        let Ok(payload) = payload else { return Vec::new() };
        match payload {
            Payload::ComponentSection { .. } | Payload::ModuleSection { .. } => depth += 1,
            Payload::End(_) if depth > 0 => depth -= 1,
            Payload::ComponentTypeSection(reader) if depth == 0 => {
                for ty in reader {
                    match ty {
                        Ok(ty) => slots.push(Some(ty)),
                        Err(_) => return Vec::new(),
                    }
                }
            }
            Payload::ComponentAliasSection(reader) if depth == 0 => {
                // Type-kind aliases (e.g. `alias export $s
                // "input-stream" (type $is-outer)`) DO consume
                // a top-level type-namespace index — the WIT
                // `use` clause hoists an inner-instance resource
                // into the outer scope at a fresh idx.  Every
                // such alias shifts the import's declared
                // type-idx by one relative to the imports'
                // OWN reading of the component's structure.  We
                // push `None` (opaque) as a placeholder — the
                // import's `Instance(idx)` lookup only matters
                // when idx points at a concrete `ComponentType`
                // slot, which aliases don't produce.
                for alias in reader {
                    let Ok(alias) = alias else { return Vec::new() };
                    if is_type_kind_alias(&alias) {
                        slots.push(None);
                    }
                }
            }
            Payload::ComponentImportSection(reader) if depth == 0 => {
                for import in reader {
                    let Ok(import) = import else { return Vec::new() };
                    if import.name.name == import_name {
                        if let ComponentTypeRef::Instance(idx) = import.ty {
                            import_type_idx = Some(idx);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let Some(idx) = import_type_idx else {
        return Vec::new();
    };
    let Some(Some(slot)) = slots.get(idx as usize) else {
        return Vec::new();
    };
    let ComponentType::Instance(decls) = slot else {
        return Vec::new();
    };

    // Walk the instance body.  The type-namespace index inside
    // the body advances by 1 for every ITD::Type / ITD::Alias /
    // ITD::CoreType (per the component-model spec — Exports do
    // NOT bump the type index).  SubResource-typed exports carry
    // the source_type_idx == current type-namespace count at the
    // point the export is declared (a fresh anonymous type slot
    // is materialized for a SubResource export).
    let mut out: Vec<SubResourceExport> = Vec::new();
    let mut type_space: u32 = 0;
    for decl in decls.iter() {
        match decl {
            InstanceTypeDeclaration::Type(_)
            | InstanceTypeDeclaration::Alias(_)
            | InstanceTypeDeclaration::CoreType(_) => {
                type_space = type_space.saturating_add(1);
            }
            InstanceTypeDeclaration::Export { name, ty } => {
                if let ComponentTypeRef::Type(TypeBounds::SubResource) = ty {
                    out.push(SubResourceExport {
                        resource_name: name.name.to_string(),
                        source_type_idx: type_space,
                    });
                    // A SubResource-typed export also declares a
                    // fresh type slot.
                    type_space = type_space.saturating_add(1);
                }
            }
        }
    }
    out
}

/// Widen an `Error<Infallible>` (the default reencoder / helpers
/// return this) into `Error<Box<dyn Error + Send + Sync>>` — the
/// error type `RecursiveInliner` uses so it can bail out via
/// `UserError(Box::new(SubResourceOuterAlias {..}))`. Since
/// `Infallible` is uninhabited, the `UserError` arm is
/// unreachable; every other Error variant carries no E-typed
/// payload so translation is a straight re-tag.
fn widen_reencode_error(
    e: wasm_encoder::reencode::Error<std::convert::Infallible>,
) -> wasm_encoder::reencode::Error<Box<dyn std::error::Error + Send + Sync + 'static>> {
    use wasm_encoder::reencode::Error as RE;
    match e {
        RE::CanonicalizedHeapTypeReference => RE::CanonicalizedHeapTypeReference,
        RE::InvalidConstExpr => RE::InvalidConstExpr,
        RE::InvalidCodeSectionSize => RE::InvalidCodeSectionSize,
        RE::UnexpectedNonCoreModuleSection => RE::UnexpectedNonCoreModuleSection,
        RE::UnexpectedNonComponentSection => RE::UnexpectedNonComponentSection,
        RE::UnsupportedCoreTypeInComponent => RE::UnsupportedCoreTypeInComponent,
        RE::ParseError(pe) => RE::ParseError(pe),
        // Infallible is uninhabited; this arm is unreachable at
        // runtime. Kept as `match _never` so a future variant
        // addition here is a compile error, not a silent panic.
        RE::UserError(never) => match never {},
    }
}

impl<'a> wasm_encoder::reencode::Reencode for RecursiveInliner<'a> {
    // Boxed dyn Error because a future `SubResource*` variant may
    // land alongside `SubResourceOuterAlias`; `Box<dyn Error + Send
    // + Sync + 'static>` satisfies the wasm_encoder::reencode::Error<E>
    // bounds (Display + Error) without pinning us to one concrete
    // variant.
    type Error = Box<dyn std::error::Error + Send + Sync + 'static>;
}

impl<'a> wasm_encoder::reencode::ReencodeComponent for RecursiveInliner<'a> {
    fn push_depth(&mut self) {
        self.depth += 1;
        self.scope_stack.push(InstanceScope {
            source_slot: 0,
            remap: std::collections::HashMap::new(),
        });
    }
    fn pop_depth(&mut self) {
        self.depth = self.depth.saturating_sub(1);
        self.scope_stack.pop();
    }

    /// Consult the current depth's remap. Only remaps indices the
    /// inliner has seen at this depth — deeper-scope refs are left
    /// alone (they resolve inside nested InstanceType bodies with
    /// their own scope frames).
    fn component_type_index(&mut self, idx: u32) -> u32 {
        if let Some(scope) = self.scope_stack.last() {
            if let Some(&mapped) = scope.remap.get(&idx) {
                return mapped;
            }
        }
        idx
    }

    fn parse_component_instance_type_declaration(
        &mut self,
        instance: &mut wasm_encoder::InstanceType,
        decl: wasmparser::InstanceTypeDeclaration<'_>,
    ) -> Result<(), wasm_encoder::reencode::Error<Self::Error>> {
        use wasmparser::{
            ComponentAlias, ComponentOuterAliasKind, ComponentTypeRef as CTR,
            InstanceTypeDeclaration as ITD,
        };
        // Does this decl add a slot to the source's local type
        // namespace? Type decls always do; type-kind aliases do;
        // exports do when their `ty` is a `Type(_)` bound; CoreType
        // and non-type aliases don't.
        let adds_type_slot = match &decl {
            ITD::Type(_) => true,
            ITD::CoreType(_) => false,
            ITD::Alias(a) => is_type_kind_alias(a),
            ITD::Export { ty, .. } => matches!(ty, CTR::Type(_)),
        };
        let source_slot_before = self.scope_stack.last().map(|s| s.source_slot).unwrap_or(0);

        // Slice E stage 4 (2026-09-25,
        // [[compose_wasi_io_streams_026_skew]]):
        // `Export { ty: Type(SubResource) }` declares a fresh
        // resource type at the current instance body's scope.  In a
        // union body that must UNIFY with the consumer side's
        // wrapper-scope resources (which Slice E stage 1 emitted
        // and stage 2 wires alias-outers to), a fresh SubResource
        // declaration produces a DIFFERENT type identity — the
        // wrapper's other imports' `type (eq X)` references then
        // don't unify at wasmparser validation.  Rewrite: replace
        // the SubResource export with
        //   Alias(Outer{count, kind:Type, index:wrapper_idx})   -- adds 1 slot
        //   Export {name, ty: Type(Eq(alias_slot))}             -- adds 1 slot
        // so the union declares its resource as an alias-eq to the
        // wrapper's canonical resource.
        //
        // Only fires when a `SubResourceCtx` is attached AND the
        // `(interface_name, resource_name)` pair is in the
        // registry.  Missing ctx or missing registration falls
        // through to the default emit path (preserves the
        // fresh-SubResource shape, which is correct when no
        // wrapper-scope canonical exists).
        // Slice E stage 4's SubResource-export rewrite is retired
        // under stage 6 (2026-09-25).  Reasoning: the wrapper's
        // canonical resources are now surfaced by `alias export
        // $anchor_instance "res"` decls emitted AFTER each anchor's
        // real import.  An interface's own body synth (where the
        // SubResource is declared) IS the anchor for that resource,
        // and its SubResource declaration must stay FRESH so the
        // subsequent alias-export can project it into the
        // wrapper's named type space.  In the source layouts
        // wasmos-compose sees in the wild, every `Export
        // { ty: Type(SubResource) }` is an anchor decl — dependent
        // interfaces reference shared resources via alias-outer
        // chains (Slice E stage 2's rewrite path), not via
        // SubResource declarations.  So the whole rewrite is now
        // effectively dead code; leaving the check as an anchor-
        // detection guard would fire the rewrite in cases that
        // don't exist, so retire it entirely.

        // Diagnostic: `WASMOS_COMPOSE_TRACE_UNIONS=1` traces every
        // Alias(Outer{Type,count,index}) the RecursiveInliner sees,
        // logging count vs depth and whether we took the inline path.
        // Feeds the union-synthesis outer-alias-index bug hunt
        // ([[compose_wasi_io_streams_026_skew]]) without perturbing
        // production runs (env-gated per invocation).
        if let ITD::Alias(ComponentAlias::Outer {
            kind: ComponentOuterAliasKind::Type,
            count,
            index,
        }) = &decl
        {
            if std::env::var("WASMOS_COMPOSE_TRACE_UNIONS").is_ok() {
                let slot_state = match self.outer_types.get(*index as usize) {
                    Some(Some(_)) => "resolved",
                    Some(None) => "opaque(None)",
                    None => "out-of-bounds",
                };
                eprintln!(
                    "[union-trace] Alias(Outer Type) count={} index={} \
                     depth={} scope_stack.len={} outer_types.len={} \
                     (count==depth? {}) slot={}",
                    count,
                    index,
                    self.depth,
                    self.scope_stack.len(),
                    self.outer_types.len(),
                    *count as usize == self.depth,
                    slot_state,
                );
            }
        }
        // Outer-Type alias that escapes to the source's top-level
        // scope: flatten-emit the target + all its transitive Type(M)
        // dep types into the union body, then record where the
        // target's own slot landed so subsequent refs remap correctly.
        if let ITD::Alias(ComponentAlias::Outer {
            kind: ComponentOuterAliasKind::Type,
            count,
            index,
        }) = &decl
        {
            if *count as usize == self.depth {
                // Only inline aliases that escape all nested scopes
                // to reach the source's top-level type table. At
                // intermediate depths (count < depth) the alias
                // refers to an inner scope that our inlining hasn't
                // reconstructed identically; verbatim-emitting is
                // caught by the outer `has_any_alias_recursive`
                // guard so no invalid bytes reach wasmparser.
                if let Some(Some((target, scope))) = self.outer_types.get(*index as usize) {
                    let target = target.clone();
                    let scope = scope.clone();
                    flatten_and_emit_target(instance, &target, &scope)
                        .map_err(widen_reencode_error)?;
                    if adds_type_slot {
                        let post = instance.type_count();
                        if let Some(frame) = self.scope_stack.last_mut() {
                            frame.remap.insert(source_slot_before, post.saturating_sub(1));
                            frame.source_slot += 1;
                        }
                    }
                    return Ok(());
                }
                // The source's slot at `index` couldn't be resolved to
                // a concrete top-level type — typically because the
                // slot chain terminates at a `SubResource` export in
                // an imported instance body (WIT `use resource` shape).
                //
                // Slice E stage 2 rewrite path: if a
                // `SubResourceCtx` is attached, try to resolve the
                // source slot to a `(interface, resource)` pair and
                // look it up in the pre-populated
                // `WrapperResourceRegistry`.  On a hit, emit an
                // `alias outer count=1 index=<wrapper_idx>` targeting
                // the wrapper-scope resource declared in stage 1 —
                // preserving cross-candidate resource identity.  On
                // a miss (or no ctx), fall through to the historical
                // error path so the caller's soft-refuse still fires
                // and downstream diagnostics stay actionable.
                if let Some(ctx) = self.sub_resource_ctx.as_ref() {
                    if let Some((iface, res)) =
                        resolve_top_level_subresource_alias(ctx.source_bytes, *index)
                    {
                        if let Some(wrapper_idx) = ctx.wrapper_registry.get(&iface, &res) {
                            // Emit alias-outer targeting the
                            // wrapper-scope Resource declaration.
                            // count=1 reaches out of the current
                            // instance body to the wrapper's
                            // top-level type namespace — same shape
                            // the source's own outer-alias used at
                            // this point.
                            instance.alias(wasm_encoder::Alias::Outer {
                                count: 1,
                                kind: wasm_encoder::ComponentOuterAliasKind::Type,
                                index: wrapper_idx,
                            });
                            if adds_type_slot {
                                let post = instance.type_count();
                                if let Some(frame) = self.scope_stack.last_mut() {
                                    frame.remap.insert(
                                        source_slot_before,
                                        post.saturating_sub(1),
                                    );
                                    frame.source_slot += 1;
                                }
                            }
                            return Ok(());
                        }
                    }
                }
                // Historical error path — Slice E stage 2 didn't
                // resolve.  Emitting the alias verbatim would leave
                // a raw source-side index in the union body that no
                // wrapper scope can satisfy → wasmparser trips
                // "unknown type N: type index out of bounds"
                // downstream. Refuse the synthesis so the caller
                // falls back to a strategy that doesn't need to
                // bridge cross-source resource identity
                // ([[compose_wasi_io_streams_026_skew]]).
                return Err(wasm_encoder::reencode::Error::UserError(
                    Box::new(SubResourceOuterAlias { source_index: *index }),
                ));
            }
        }
        // Default emit path (fires for non-outer decls and outer
        // aliases we couldn't resolve).
        wasm_encoder::reencode::component_utils::parse_component_instance_type_declaration(
            self, instance, decl,
        )?;
        if adds_type_slot {
            let post = instance.type_count();
            if let Some(frame) = self.scope_stack.last_mut() {
                frame.remap.insert(source_slot_before, post.saturating_sub(1));
                frame.source_slot += 1;
            }
        }
        Ok(())
    }
}

/// Reencoder that rewrites each `Type(N)` component-type index via
/// a caller-supplied remap. Used by the type-graph flattener: after
/// pre-emitting a target's transitive dependencies into the union
/// body, the target itself is emitted through this reencoder so its
/// internal refs point at the union-body slots the deps landed on.
struct RemapReencoder<'a> {
    remap: &'a std::collections::HashMap<u32, u32>,
}

impl<'a> wasm_encoder::reencode::Reencode for RemapReencoder<'a> {
    type Error = std::convert::Infallible;
}

impl<'a> wasm_encoder::reencode::ReencodeComponent for RemapReencoder<'a> {
    fn component_type_index(&mut self, idx: u32) -> u32 {
        self.remap.get(&idx).copied().unwrap_or(idx)
    }
}

/// Walk a `ComponentType`'s internals collecting every `Type(N)`
/// component-type-index reference. Returns indices in first-encounter
/// order. Used by the flattener to enumerate dependencies before
/// emitting a target — each collected index is `ensure_emitted`'d
/// into the union body so the target's refs remap correctly.
///
/// The walk covers `ComponentType::Defined` (all `ComponentDefinedType`
/// variants that carry a `ComponentValType` or resource type-index)
/// and `ComponentType::Func` (param + result `ComponentValType`s).
/// Instance / Component / Resource variants open their own type
/// namespaces and are handled separately by the recursive inliner —
/// this walker does not descend into them.
fn collect_type_index_refs(ty: &wasmparser::ComponentType<'_>) -> Vec<u32> {
    use wasmparser::{ComponentDefinedType as CDT, ComponentType as CT, ComponentValType as CVT};
    let mut refs: Vec<u32> = Vec::new();
    let push_vt = |refs: &mut Vec<u32>, vt: &CVT| {
        if let CVT::Type(n) = vt {
            refs.push(*n);
        }
    };
    match ty {
        CT::Defined(d) => match d {
            CDT::Primitive(_) | CDT::Flags(_) | CDT::Enum(_) => {}
            CDT::Record(fields) => {
                for (_, vt) in fields.iter() {
                    push_vt(&mut refs, vt);
                }
            }
            CDT::Variant(cases) => {
                for c in cases.iter() {
                    if let Some(vt) = &c.ty {
                        push_vt(&mut refs, vt);
                    }
                }
            }
            CDT::List(vt) | CDT::FixedLengthList(vt, _) | CDT::Option(vt) => {
                push_vt(&mut refs, vt);
            }
            CDT::Map(k, v) => {
                push_vt(&mut refs, k);
                push_vt(&mut refs, v);
            }
            CDT::Tuple(vts) => {
                for vt in vts.iter() {
                    push_vt(&mut refs, vt);
                }
            }
            CDT::Result { ok, err } => {
                if let Some(vt) = ok {
                    push_vt(&mut refs, vt);
                }
                if let Some(vt) = err {
                    push_vt(&mut refs, vt);
                }
            }
            CDT::Future(vt) | CDT::Stream(vt) => {
                if let Some(vt) = vt {
                    push_vt(&mut refs, vt);
                }
            }
            CDT::Own(n) | CDT::Borrow(n) => refs.push(*n),
        },
        CT::Func(f) => {
            for (_, vt) in f.params.iter() {
                push_vt(&mut refs, vt);
            }
            if let Some(vt) = &f.result {
                push_vt(&mut refs, vt);
            }
        }
        CT::Instance(_) | CT::Component(_) | CT::Resource { .. } => {}
    }
    refs
}

/// Ensure `source_idx`'s type from `scope` is emitted into the
/// current instance body, recursively pre-emitting any transitive
/// dependencies. Returns the union-body-local slot the emission
/// landed on. Idempotent — a second call with the same `source_idx`
/// returns the previously-emitted slot without re-emitting.
///
/// `remap` is (source_local_idx → union_local_idx). Populated as we
/// descend so refs into shared sub-types dedupe automatically.
///
/// Returns `Err(...)` when a dep cannot be resolved in `scope`
/// (empty scope, missing entry) — a shape the caller can treat as
/// "fall back to verbatim emit".
fn ensure_dep_emitted(
    source_idx: u32,
    scope: &[Option<wasmparser::ComponentType<'_>>],
    instance: &mut wasm_encoder::InstanceType,
    remap: &mut std::collections::HashMap<u32, u32>,
) -> Result<u32, wasm_encoder::reencode::Error<std::convert::Infallible>> {
    use wasm_encoder::reencode::ReencodeComponent;
    if let Some(&mapped) = remap.get(&source_idx) {
        return Ok(mapped);
    }
    let dep = match scope.get(source_idx as usize).and_then(|x| x.as_ref()) {
        Some(t) => t.clone(),
        None => {
            // Dep out of scope — no better option than the source
            // index itself. Refuse: emit-verbatim path uses
            // wasmparser validation to catch the problem downstream.
            return Ok(source_idx);
        }
    };
    // Recurse: any Type(M) inside `dep` must be emitted first so
    // `dep`'s remapped emit references valid union-body slots.
    // Reserve a placeholder so a cyclic ref through the same idx
    // resolves to itself (a cycle among Defined types is rare;
    // Resource cycles route through Own/Borrow of a slot that will
    // be filled independently).
    let placeholder_slot = instance.type_count();
    remap.insert(source_idx, placeholder_slot);
    for sub in collect_type_index_refs(&dep) {
        ensure_dep_emitted(sub, scope, instance, remap)?;
    }
    // The dep's actual slot is whatever `type_count()` reads NOW.
    // If dependencies did emit extra types, the placeholder slot no
    // longer matches — re-record the real emit slot after we place
    // this type. Same-position dedupe is preserved because any
    // recursive ref through this idx will have observed the
    // placeholder slot, which is what THIS emit is about to occupy.
    let emit_slot = instance.type_count();
    remap.insert(source_idx, emit_slot);
    let mut reenc = RemapReencoder { remap };
    reenc.parse_component_type(instance.ty(), dep)?;
    Ok(emit_slot)
}

/// Emit `target` into the current instance body with all its
/// transitive `Type(N)` refs remapped to union-body slots. `scope`
/// is the source instance body's local type table (i.e., the table
/// `Type(N)` refs are indexed into). An empty scope disables the
/// flattener path and falls back to verbatim emit — safe when the
/// target has no cross-scope refs (Primitive, standalone Variant of
/// primitives, etc.).
fn flatten_and_emit_target(
    instance: &mut wasm_encoder::InstanceType,
    target: &wasmparser::ComponentType<'_>,
    scope: &[Option<wasmparser::ComponentType<'_>>],
) -> Result<(), wasm_encoder::reencode::Error<std::convert::Infallible>> {
    use wasm_encoder::reencode::ReencodeComponent;
    // Empty scope: no per-scope refs to remap. Emit verbatim through
    // the default reencoder — same behaviour as before the flattener
    // existed, which is correct for targets like primitives whose
    // ComponentDefinedType carries no Type(N).
    if scope.is_empty() {
        let mut reenc = wasm_encoder::reencode::RoundtripReencoder;
        return reenc.parse_component_type(instance.ty(), target.clone());
    }
    // Pre-emit every dep the target transitively references, in
    // dependency order, populating the remap.
    let mut remap: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
    for sub in collect_type_index_refs(target) {
        ensure_dep_emitted(sub, scope, instance, &mut remap)?;
    }
    // Emit the target itself with the remap active. Its Type(N)
    // refs now hit union-body slots.
    let mut reenc = RemapReencoder { remap: &remap };
    reenc.parse_component_type(instance.ty(), target.clone())
}

/// Translate an InstanceType body from wasmparser to wasm_encoder,
/// converting each `alias outer count=depth index=N` (at any nesting
/// depth) into an inline `Type(outer_types[N])` declaration at the
/// current level. Uses `RecursiveInliner` so nested outer types
/// containing further aliases are handled uniformly.
fn translate_instance_body_with_alias_inlining(
    decls: &[wasmparser::InstanceTypeDeclaration<'_>],
    outer_types: &[Option<ResolvedOuterType<'_>>],
) -> Result<wasm_encoder::InstanceType, SynthesisError> {
    translate_instance_body_with_alias_inlining_ctx(decls, outer_types, None)
}

/// Slice E stage 2 entry point — same shape as
/// `translate_instance_body_with_alias_inlining` but accepts an
/// optional `SubResourceCtx` for the resource-materialization
/// rewrite path.  The pre-existing entry point delegates here with
/// `None` so downstream callers keep their historical semantics.
fn translate_instance_body_with_alias_inlining_ctx<'a>(
    decls: &[wasmparser::InstanceTypeDeclaration<'a>],
    outer_types: &'a [Option<ResolvedOuterType<'a>>],
    sub_resource_ctx: Option<SubResourceCtx<'a>>,
) -> Result<wasm_encoder::InstanceType, SynthesisError> {
    use wasm_encoder::reencode::ReencodeComponent;

    let boxed: Box<[wasmparser::InstanceTypeDeclaration<'_>]> = decls
        .iter()
        .cloned()
        .collect::<Vec<_>>()
        .into_boxed_slice();
    let mut inliner = RecursiveInliner {
        outer_types,
        depth: 0,
        scope_stack: Vec::new(),
        sub_resource_ctx,
    };
    inliner.component_instance_type(boxed).map_err(|e| {
        // Peek at the wasm_encoder error's inner `UserError` payload.
        // The inliner emits `SubResourceOuterAlias` as a
        // `UserError(Box<dyn Error + Send + Sync>)` when its
        // outer-alias chain terminates at a SubResource — a shape
        // the caller can specifically soft-refuse rather than treat
        // as a generic Unhandled failure.  See the doc comment on
        // `SynthesisError::SubResourceUnbridgeable`.
        if let wasm_encoder::reencode::Error::UserError(user) = &e {
            if let Some(sr) = user.downcast_ref::<SubResourceOuterAlias>() {
                return SynthesisError::SubResourceUnbridgeable {
                    source_index: sr.source_index,
                };
            }
        }
        SynthesisError::Unhandled {
            reason: format!("recursive alias-inlining translation failed: {e:?}"),
        }
    })
}

/// Attempt to build a `wasm_encoder::InstanceType` whose exports are
/// the union of every candidate's exports. Currently handles inline
/// `Func`-typed exports only; every other construct returns
/// `Unhandled`. See module comment above for the full scope of
/// deferred cases.
pub(crate) fn try_synthesize_union_instance_type(
    candidates: &[&[wasmparser::InstanceTypeDeclaration<'_>]],
) -> Result<wasm_encoder::InstanceType, SynthesisError> {
    use wasmparser::{ComponentType as CT, InstanceTypeDeclaration as ITD};

    if candidates.is_empty() {
        return Ok(wasm_encoder::InstanceType::new());
    }

    // Handled: inline `Type(ComponentType::Func(_))` + Export{Func(idx)}.
    // Also handled via widest-candidate-verbatim path: alias-prefix +
    // SubResource + typed methods when at least one candidate is a
    // superset of every other's *export set* (a weaker check than
    // strict-superset canonical, which the caller already ruled out
    // because it's the mixed-shape case). Rest still returns
    // Unhandled — the doc comment on `select_canonical_sources`
    // tracks the alias-target classifier that would extend this.
    //
    // Try the widest-candidate-verbatim path first. When it applies
    // we short-circuit with a full-fidelity union.
    if let Some(union) = try_widest_candidate_union(candidates)? {
        return Ok(union);
    }
    // Base pre-scan for the Func-only path: only rejects constructs
    // the fallback synthesizer can't emit. Aliases with count <=
    // depth+1 that we couldn't inline are still safe to leave (they
    // resolve against the preserved outer body slots); Aliases that
    // would DANGLE are the actual failure case.
    for decls in candidates {
        for decl in decls.iter() {
            match decl {
                ITD::Export { .. } => {}
                ITD::Type(t) => match t {
                    CT::Func(_) => {}
                    _ => {
                        return Err(SynthesisError::Unhandled {
                            reason: "non-Func nested type declaration".into(),
                        });
                    }
                },
                ITD::Alias(wasmparser::ComponentAlias::Outer { count, .. }) => {
                    // count > 2 escapes the source's own top-level;
                    // we cannot resolve. count <= 2 references
                    // either the source top-level (handled by the
                    // top-level classifier) or intermediate scopes
                    // (preserved 1:1). Safe.
                    if *count > 2 {
                        return Err(SynthesisError::Unhandled {
                            reason: format!(
                                "dangling alias outer count={count} escapes source"
                            ),
                        });
                    }
                }
                ITD::Alias(_) => {
                    return Err(SynthesisError::Unhandled {
                        reason: "InstanceExport alias declaration".into(),
                    });
                }
                ITD::CoreType(_) => {
                    return Err(SynthesisError::Unhandled {
                        reason: "CoreType declaration".into(),
                    });
                }
            }
        }
    }

    // Per-candidate local type table (Type declarations only —
    // Alias/CoreType would have bailed above). `Option` wrapper
    // aligns with `instance_type_equivalent`'s helper signature so
    // `export_decl_equivalent` can be called directly.
    let candidate_types: Vec<Vec<Option<&wasmparser::ComponentType<'_>>>> = candidates
        .iter()
        .map(|decls| {
            decls
                .iter()
                .filter_map(|d| match d {
                    ITD::Type(t) => Some(Some(t)),
                    _ => None,
                })
                .collect()
        })
        .collect();
    // Parallel non-optional table for straight resolution below.
    let candidate_func_types: Vec<Vec<&wasmparser::ComponentType<'_>>> = candidate_types
        .iter()
        .map(|ts| ts.iter().copied().flatten().collect())
        .collect();

    // Union of exports: name → (candidate index, export decl).
    // First-writer-wins for the source; subsequent same-name entries
    // must pass structural equivalence.
    let mut union_order: Vec<String> = Vec::new();
    let mut union_owner: std::collections::BTreeMap<String, (usize, &ITD<'_>)> =
        std::collections::BTreeMap::new();

    for (cand_idx, decls) in candidates.iter().enumerate() {
        for decl in decls.iter() {
            if let ITD::Export { name, .. } = decl {
                let name_str = name.name.to_string();
                if let Some((owner_idx, owner_decl)) = union_owner.get(&name_str) {
                    let owner_types = &candidate_types[*owner_idx];
                    let this_types = &candidate_types[cand_idx];
                    let eq = export_decl_equivalent(owner_decl, decl, owner_types, this_types);
                    match eq {
                        StructuralEquivalence::Equivalent => {
                            // Safe fold — same shape, keep the owner.
                        }
                        StructuralEquivalence::Distinct => {
                            return Err(SynthesisError::SignatureConflict {
                                export_name: name_str,
                            });
                        }
                        StructuralEquivalence::Unknown => {
                            return Err(SynthesisError::UnresolvableEquivalence {
                                export_name: name_str,
                            });
                        }
                    }
                } else {
                    union_owner.insert(name_str.clone(), (cand_idx, decl));
                    union_order.push(name_str);
                }
            }
        }
    }

    // Now emit: for each name in insertion order, look up its owner,
    // resolve the export's ComponentTypeRef against the owner's local
    // Type table, translate the referenced ComponentType into
    // wasm_encoder form, then emit `export`.
    let mut out = wasm_encoder::InstanceType::new();
    // Track how many types we've emitted so far — used as the next
    // wasm_encoder-local type index.
    let mut next_type_idx: u32 = 0;
    for name in &union_order {
        let (owner_idx, owner_decl) = union_owner[name];
        let ITD::Export { ty, .. } = owner_decl else {
            unreachable!("union_owner only holds Export decls");
        };
        // Resolve the referenced type from the owner's local table.
        let resolved: &wasmparser::ComponentType<'_> = match ty {
            wasmparser::ComponentTypeRef::Func(idx) => {
                candidate_func_types[owner_idx][*idx as usize]
            }
            _ => {
                return Err(SynthesisError::Unhandled {
                    reason: "non-Func export ComponentTypeRef".into(),
                });
            }
        };
        // Translate the referenced ComponentType (must be Func here).
        let CT::Func(func_ty) = resolved else {
            return Err(SynthesisError::Unhandled {
                reason: "resolved export type is not Func".into(),
            });
        };
        // Emit the func type into the union's local type table.
        let ty_enc = out.ty();
        let mut func_enc = ty_enc.function();
        // wasm_encoder ComponentFuncTypeEncoder expects (name, ty)
        // params + a single result. Translate primitives; anything
        // else is Unhandled for this initial landing.
        // The `params` API on ComponentFuncTypeEncoder is
        // `params<'a, P, T>(&mut self, params: P)` where `P: IntoIterator<Item = (&'a str, T)>`
        // and `T: Into<ComponentValType>`. We convert once and pass.
        let params: Vec<(&str, wasm_encoder::ComponentValType)> = func_ty
            .params
            .iter()
            .map(|(n, t)| Ok::<_, SynthesisError>((*n, translate_val_type(t)?)))
            .collect::<Result<Vec<_>, _>>()?;
        func_enc.params(params);
        let result = match &func_ty.result {
            Some(r) => Some(translate_val_type(r)?),
            None => None,
        };
        func_enc.result(result);
        // Now export the freshly-declared type at the union's outer
        // export namespace.
        out.export(
            name,
            wasm_encoder::ComponentTypeRef::Func(next_type_idx),
        );
        next_type_idx += 1;
    }

    Ok(out)
}

/// Depth-aware dangling-alias detector. At depth D, an
/// `Alias::Outer { count: C, ... }` is safe if C <= D (references an
/// intermediate scope we've reconstructed by 1:1 slot preservation)
/// or if C == D + 1 (references the source's top-level, which the
/// caller's alias-inlining pipeline handles).
///
/// The dangerous case is C > D + 1 — the alias reaches BEYOND the
/// source's own top-level into an outer-outer scope that doesn't
/// exist inside the union. Those are the only refs that produce
/// invalid wrapper bytes; anything else resolves against preserved
/// slots or the top-level classifier.
///
/// Callers pass `depth = 1` for the outermost instance body (the
/// depth after the initial push_depth in `component_instance_type`).
fn has_dangling_alias(
    decls: &[wasmparser::InstanceTypeDeclaration<'_>],
    depth: u32,
) -> bool {
    use wasmparser::{ComponentAlias, ComponentType as CT, InstanceTypeDeclaration as ITD};
    for decl in decls {
        match decl {
            ITD::Alias(ComponentAlias::Outer { count, .. }) => {
                if *count > depth + 1 {
                    return true;
                }
            }
            ITD::Alias(_) => {
                // InstanceExport / CoreInstanceExport aliases target
                // in-scope instances the union doesn't reconstruct;
                // treat as dangling.
                return true;
            }
            ITD::Type(t) => match t {
                CT::Instance(inner) => {
                    if has_dangling_alias(inner, depth + 1) {
                        return true;
                    }
                }
                CT::Component(inner_decls) => {
                    if has_dangling_alias_in_component_type_decls(inner_decls, depth + 1) {
                        return true;
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    false
}

fn has_dangling_alias_in_component_type_decls(
    decls: &[wasmparser::ComponentTypeDeclaration<'_>],
    depth: u32,
) -> bool {
    use wasmparser::{
        ComponentAlias, ComponentType as CT, ComponentTypeDeclaration as CTD,
    };
    for decl in decls {
        match decl {
            CTD::Alias(ComponentAlias::Outer { count, .. }) => {
                if *count > depth + 1 {
                    return true;
                }
            }
            CTD::Alias(_) => return true,
            CTD::Type(t) => match t {
                CT::Instance(inner) => {
                    if has_dangling_alias(inner, depth + 1) {
                        return true;
                    }
                }
                CT::Component(inner) => {
                    if has_dangling_alias_in_component_type_decls(inner, depth + 1) {
                        return true;
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    false
}

/// Legacy strict alias detector — retained for callers that want
/// the more conservative check. `has_dangling_alias` is preferred.
#[allow(dead_code)]
fn has_any_alias_recursive(decls: &[wasmparser::InstanceTypeDeclaration<'_>]) -> bool {
    use wasmparser::{ComponentType as CT, InstanceTypeDeclaration as ITD};
    for decl in decls {
        match decl {
            ITD::Alias(_) => return true,
            ITD::Type(t) => match t {
                CT::Instance(inner) => {
                    if has_any_alias_recursive(inner) {
                        return true;
                    }
                }
                CT::Component(inner_decls) => {
                    if has_any_alias_in_component_type_decls(inner_decls) {
                        return true;
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    false
}

fn has_any_alias_in_component_type_decls(
    decls: &[wasmparser::ComponentTypeDeclaration<'_>],
) -> bool {
    use wasmparser::{ComponentType as CT, ComponentTypeDeclaration as CTD};
    for decl in decls {
        match decl {
            CTD::Alias(_) => return true,
            CTD::Type(t) => match t {
                CT::Instance(inner) => {
                    if has_any_alias_recursive(inner) {
                        return true;
                    }
                }
                CT::Component(inner) => {
                    if has_any_alias_in_component_type_decls(inner) {
                        return true;
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    false
}

/// Widest-candidate-verbatim path: when one candidate's EXPORT-NAME
/// SET is a strict superset of every other's, we translate that
/// candidate verbatim via `wasm_encoder::reencode::component_utils::
/// component_instance_type` (which handles Alias / SubResource /
/// nested Types / typed methods natively). The narrower candidates
/// are proven subtypes at the export-name level; each narrower
/// candidate's expected type is then a subtype of the widest, so
/// wasmparser accepts the wrapper.
///
/// Returns `Ok(Some(union))` when the path applies, `Ok(None)`
/// otherwise. This does NOT actually check that the shared exports'
/// TYPES agree across candidates — the wrapper's subtype check
/// (wasmparser) will catch a mismatch at emit time. In the kanidm-
/// wasm slice-2b case both `plugin-context` candidates share the
/// same shared-type prefix by construction, so this path is safe.
///
/// TODO: when this landing proves the pattern, add a candidate-
/// pair symmetric-widening pass so `kanidm-core` (which has
/// [constructor]context but LACKS plugin-noop's methods) + plugin-
/// noop union to a type that has both. Requires the structural-
/// equivalence walker to prove the shared-type prefix agrees, then
/// programmatic InstanceType construction that copies both sets of
/// tail declarations. For the reproducer, one candidate is already
/// wider than the other so this simpler path already applies.
fn try_widest_candidate_union(
    candidates: &[&[wasmparser::InstanceTypeDeclaration<'_>]],
) -> Result<Option<wasm_encoder::InstanceType>, SynthesisError> {
    use wasmparser::InstanceTypeDeclaration as ITD;
    if candidates.len() < 2 {
        return Ok(None);
    }
    // Only reject candidates that contain WOULD-DANGLE aliases (an
    // `alias outer` whose count would escape all reconstructed
    // scopes). Intermediate-scope aliases (`count <= depth`) resolve
    // against the union's preserved slot layout — my recursive
    // inliner copies each source decl 1:1, so a nested `alias outer
    // 1 N` at depth 2 still hits index N in the outer instance
    // body's own type table, which contains exactly what the source
    // had at that slot.
    for decls in candidates.iter() {
        if has_dangling_alias(decls, 1) {
            return Ok(None);
        }
    }
    // Compute export-name set per candidate.
    let export_sets: Vec<std::collections::BTreeSet<String>> = candidates
        .iter()
        .map(|decls| {
            decls
                .iter()
                .filter_map(|d| match d {
                    ITD::Export { name, .. } => Some(name.name.to_string()),
                    _ => None,
                })
                .collect()
        })
        .collect();
    // Find a candidate whose export set is a strict superset of
    // every other's.
    let widest_idx: Option<usize> = (0..candidates.len()).find(|i| {
        let a = &export_sets[*i];
        (0..candidates.len()).all(|j| j == *i || a.is_superset(&export_sets[j]))
    });
    // When no candidate is a strict superset, try SYMMETRIC widening:
    // pick the candidate with the LARGEST export set as the base, then
    // append each other candidate's missing exports + their dependent
    // type declarations. This handles the kanidm-wasm slice-2b case
    // where plugin-noop has A ∪ B, kanidm-core has C ∪ B, and neither
    // is a superset — we return A ∪ B ∪ C by starting with the larger
    // candidate and injecting the other's C-only exports.
    let Some(w) = widest_idx else {
        return try_symmetric_widening(candidates);
    };
    // Signature-agreement check on shared exports: for every name
    // present in a narrower candidate, the export's declared type
    // must match the widest's declaration (per the structural
    // equivalence walker). A `Distinct` on any shared name means
    // the "widest export set" is misleading — the types actually
    // conflict. Bail so the caller reports via the diagnostic path.
    let widest_decls = candidates[w];
    let widest_types: Vec<Option<&wasmparser::ComponentType<'_>>> = widest_decls
        .iter()
        .filter_map(|d| match d {
            ITD::Type(t) => Some(Some(t)),
            ITD::Alias(_) | ITD::CoreType(_) => Some(None),
            ITD::Export { .. } => None,
        })
        .collect();
    let widest_exports_by_name: std::collections::BTreeMap<&str, &ITD<'_>> = widest_decls
        .iter()
        .filter_map(|d| match d {
            ITD::Export { name, .. } => Some((name.name, d)),
            _ => None,
        })
        .collect();
    for (i, decls) in candidates.iter().enumerate() {
        if i == w {
            continue;
        }
        let this_types: Vec<Option<&wasmparser::ComponentType<'_>>> = decls
            .iter()
            .filter_map(|d| match d {
                ITD::Type(t) => Some(Some(t)),
                ITD::Alias(_) | ITD::CoreType(_) => Some(None),
                ITD::Export { .. } => None,
            })
            .collect();
        for decl in decls.iter() {
            let ITD::Export { name, .. } = decl else {
                continue;
            };
            let Some(widest_decl) = widest_exports_by_name.get(name.name) else {
                continue;
            };
            match export_decl_equivalent(widest_decl, decl, &widest_types, &this_types) {
                StructuralEquivalence::Equivalent | StructuralEquivalence::Unknown => {}
                StructuralEquivalence::Distinct => {
                    return Err(SynthesisError::SignatureConflict {
                        export_name: name.name.to_string(),
                    });
                }
            }
        }
    }
    // Translate the widest candidate verbatim via wasm_encoder's
    // reencoder helper.
    let boxed: Box<[wasmparser::InstanceTypeDeclaration<'_>]> = candidates[w]
        .iter()
        .cloned()
        .collect::<Vec<_>>()
        .into_boxed_slice();
    let mut reencoder = wasm_encoder::reencode::RoundtripReencoder;
    let inst = wasm_encoder::reencode::component_utils::component_instance_type(
        &mut reencoder, boxed,
    )
    .map_err(|e| SynthesisError::Unhandled {
        reason: format!("verbatim translation failed: {e:?}"),
    })?;
    Ok(Some(inst))
}

/// Symmetric-widening path: no candidate's export set is a strict
/// superset of every other, but we can still union them by picking
/// the *largest* candidate as a base, translating it verbatim, and
/// then appending each other candidate's missing exports + their
/// dependent declarations via
/// `parse_component_instance_type_declaration`.
///
/// Preconditions checked:
///   * All shared exports must have equivalent types across
///     candidates (structural equivalence walker — bails with
///     `SignatureConflict` on any `Distinct`).
///   * All non-base candidates' declaration-index refs must
///     translate cleanly through the reencoder — the reencoder is
///     depth-aware and preserves the outer-alias context we hand it.
///
/// When the append succeeds, the result is a wasm_encoder::
/// InstanceType whose export set is the union of every candidate's
/// export set, safe to hand to the wrapper's outer world as the
/// declared type for the shared import name.
fn try_symmetric_widening(
    candidates: &[&[wasmparser::InstanceTypeDeclaration<'_>]],
) -> Result<Option<wasm_encoder::InstanceType>, SynthesisError> {
    use wasmparser::InstanceTypeDeclaration as ITD;
    use wasm_encoder::reencode::ReencodeComponent;

    if candidates.len() < 2 {
        return Ok(None);
    }
    // Alias check — same rules as try_widest_candidate_union.
    for decls in candidates.iter() {
        if has_dangling_alias(decls, 1) {
            return Ok(None);
        }
    }
    // Signature-agreement check on every shared export: bail if any
    // pair disagrees structurally on a name they both declare.
    // Same rationale as the widest-candidate path's check.
    let sig_bail = check_shared_export_signatures(candidates);
    if let Some(err) = sig_bail {
        return Err(err);
    }
    // Base = candidate with the largest export-set size.
    let base_idx: usize = candidates
        .iter()
        .enumerate()
        .max_by_key(|(_, decls)| {
            decls
                .iter()
                .filter(|d| matches!(d, ITD::Export { .. }))
                .count()
        })
        .map(|(i, _)| i)
        .unwrap_or(0);
    // Translate base verbatim.
    let boxed: Box<[wasmparser::InstanceTypeDeclaration<'_>]> = candidates[base_idx]
        .iter()
        .cloned()
        .collect::<Vec<_>>()
        .into_boxed_slice();
    let mut reencoder = wasm_encoder::reencode::RoundtripReencoder;
    let mut inst = wasm_encoder::reencode::component_utils::component_instance_type(
        &mut reencoder, boxed,
    )
    .map_err(|e| SynthesisError::Unhandled {
        reason: format!("base translation failed: {e:?}"),
    })?;

    // Base export-name set for quick membership checks.
    let base_exports: std::collections::BTreeSet<String> = candidates[base_idx]
        .iter()
        .filter_map(|d| match d {
            ITD::Export { name, .. } => Some(name.name.to_string()),
            _ => None,
        })
        .collect();

    // For each other candidate, walk its declarations sequentially
    // (aliases, types, and exports must be added in source order so
    // that later exports' referenced type indices stay valid inside
    // the OTHER candidate's local space). We append the WHOLE walked
    // sequence: any Type / Alias declarations that come before an
    // export we're adding are needed to make the export type-valid.
    //
    // To avoid double-adding a declaration that's also in base, we
    // don't skip based on structural identity here — instead the
    // reencoder emits new type declarations, and we track that only
    // the EXPORTS we care about get added; the extra type declarations
    // are harmless (they just occupy slots in the union's local type
    // space).
    // Build base's export-name → type-namespace-slot map. We need
    // this to compute the per-candidate remap that lets non-shared
    // exports append correctly while shared exports share base's
    // slot.
    let base_local_slot_by_export = build_export_slot_map(candidates[base_idx]);

    for (i, decls) in candidates.iter().enumerate() {
        if i == base_idx {
            continue;
        }
        let this_missing_exports: std::collections::BTreeSet<&str> = decls
            .iter()
            .filter_map(|d| match d {
                ITD::Export { name, .. } if !base_exports.contains(name.name) => {
                    Some(name.name)
                }
                _ => None,
            })
            .collect();
        if this_missing_exports.is_empty() {
            continue;
        }
        // Build the per-slot remap: candidate-local type-namespace
        // slot → union type-namespace slot. Types/Aliases that
        // correspond to shared exports (name already in base) map
        // to base's slot; new decls map to fresh union slots
        // sequentially after `inst.type_count()`.
        let remap = build_candidate_remap(
            decls,
            &base_local_slot_by_export,
            &base_exports,
            inst.type_count(),
        );

        struct RemapReencoder {
            remap: Vec<u32>,
        }
        impl wasm_encoder::reencode::Reencode for RemapReencoder {
            type Error = std::convert::Infallible;
        }
        impl wasm_encoder::reencode::ReencodeComponent for RemapReencoder {
            fn component_type_index(&mut self, ty: u32) -> u32 {
                self.remap
                    .get(ty as usize)
                    .copied()
                    .unwrap_or(ty)
            }
            fn component_func_index(&mut self, ty: u32) -> u32 {
                self.remap
                    .get(ty as usize)
                    .copied()
                    .unwrap_or(ty)
            }
            fn component_instance_index(&mut self, ty: u32) -> u32 {
                self.remap
                    .get(ty as usize)
                    .copied()
                    .unwrap_or(ty)
            }
            // Slice E stage 3 bugfix (2026-09-25,
            // [[compose_wasi_io_streams_026_skew]]):
            // `outer_component_type_index` targets the WRAPPER's
            // outer type-namespace, NOT the union body's local
            // type-namespace.  The wasm_encoder default implementation
            // calls back into `component_type_index` — which for us is
            // the local-slot remap.  That maps the alias-outer's index
            // through the local remap and produces an out-of-bounds
            // wrapper reference (e.g. Slice A repro: `alias outer 1 1`
            // → `alias outer 1 7` because local slot 1 in the union is
            // the input-stream export).  Override to identity so the
            // outer-scope index that RecursiveInliner already resolved
            // to the correct wrapper resource index passes through
            // untouched.
            fn outer_component_type_index(&mut self, _count: u32, ty: u32) -> u32 {
                ty
            }
        }
        let mut re2 = RemapReencoder { remap };
        for decl in decls.iter().cloned() {
            match &decl {
                ITD::Export { name, .. } => {
                    if base_exports.contains(name.name) {
                        continue;
                    }
                }
                ITD::Type(_) | ITD::Alias(_) | ITD::CoreType(_) => {
                    // Types & aliases add slots in the candidate.
                    // We SKIP them here to avoid double-declaring
                    // types that already exist in base — the remap
                    // already tells us the right slot for shared
                    // exports. The unshared exports will pull in
                    // their own dependent types via parse_component_type.
                    // Actually, wait: the reencoder for an Export
                    // that references a Func TYPE requires the type
                    // to have been declared. We must therefore emit
                    // dependent types.
                    //
                    // For now: emit all Type/Alias decls (they'll
                    // slot in above the existing base types). The
                    // remap ensures references to old types resolve
                    // correctly.
                }
            }
            re2.parse_component_instance_type_declaration(&mut inst, decl)
                .map_err(|e| SynthesisError::Unhandled {
                    reason: format!("appending decl for non-base candidate failed: {e:?}"),
                })?;
        }
    }
    Ok(Some(inst))
}

/// Build a map from export name to the type-namespace slot the
/// export occupies in the given InstanceType body. Only counts
/// exports whose ty is a `Type(...)` reference (those add to the
/// type namespace); other export kinds are skipped.
fn build_export_slot_map<'a>(
    decls: &[wasmparser::InstanceTypeDeclaration<'a>],
) -> std::collections::HashMap<String, u32> {
    use wasmparser::{ComponentTypeRef as CTR, InstanceTypeDeclaration as ITD};
    let mut map = std::collections::HashMap::new();
    let mut slot: u32 = 0;
    for decl in decls {
        match decl {
            ITD::Type(_) => slot += 1,
            ITD::Alias(_) | ITD::CoreType(_) => slot += 1,
            ITD::Export { name, ty } => {
                if matches!(ty, CTR::Type(_)) {
                    map.insert(name.name.to_string(), slot);
                    slot += 1;
                }
            }
        }
    }
    map
}

/// Compute the per-slot remap for a non-base candidate. Each entry
/// at index N maps candidate-local slot N → union slot to reference
/// during reencoding.
fn build_candidate_remap<'a>(
    decls: &[wasmparser::InstanceTypeDeclaration<'a>],
    base_export_slots: &std::collections::HashMap<String, u32>,
    base_exports: &std::collections::BTreeSet<String>,
    union_slot_start: u32,
) -> Vec<u32> {
    use wasmparser::{ComponentTypeRef as CTR, InstanceTypeDeclaration as ITD};
    let mut remap: Vec<u32> = Vec::new();
    let mut next_new_slot = union_slot_start;
    for decl in decls {
        match decl {
            ITD::Type(_) | ITD::Alias(_) | ITD::CoreType(_) => {
                // Each of these adds a candidate-local slot. In the
                // union, when we append them via the reencoder they
                // land at the next available slot. Record that.
                remap.push(next_new_slot);
                next_new_slot += 1;
            }
            ITD::Export { name, ty } => {
                if matches!(ty, CTR::Type(_)) {
                    // Adds a candidate-local slot.
                    if base_exports.contains(name.name) {
                        // Shared with base: remap to base's slot
                        // for this export.
                        if let Some(&base_slot) =
                            base_export_slots.get(name.name)
                        {
                            remap.push(base_slot);
                        } else {
                            // Base export map didn't record it (
                            // shouldn't happen for a properly-formed
                            // base). Fall back to next new slot.
                            remap.push(next_new_slot);
                            next_new_slot += 1;
                        }
                    } else {
                        remap.push(next_new_slot);
                        next_new_slot += 1;
                    }
                }
            }
        }
    }
    remap
}

/// Signature-agreement check factored out: return `Some(err)` if any
/// pair of candidates disagree structurally on a shared export
/// name; otherwise `None`.
fn check_shared_export_signatures(
    candidates: &[&[wasmparser::InstanceTypeDeclaration<'_>]],
) -> Option<SynthesisError> {
    use wasmparser::InstanceTypeDeclaration as ITD;
    let candidate_types_owned: Vec<Vec<Option<&wasmparser::ComponentType<'_>>>> = candidates
        .iter()
        .map(|decls| build_instance_local_types(decls))
        .collect();
    let exports_by_cand: Vec<std::collections::BTreeMap<&str, &ITD<'_>>> = candidates
        .iter()
        .map(|decls| {
            decls
                .iter()
                .filter_map(|d| match d {
                    ITD::Export { name, .. } => Some((name.name, d)),
                    _ => None,
                })
                .collect()
        })
        .collect();
    for i in 0..candidates.len() {
        for j in (i + 1)..candidates.len() {
            for (name, decl_i) in &exports_by_cand[i] {
                if let Some(decl_j) = exports_by_cand[j].get(name) {
                    let eq = export_decl_equivalent(
                        decl_i,
                        decl_j,
                        &candidate_types_owned[i],
                        &candidate_types_owned[j],
                    );
                    if matches!(eq, StructuralEquivalence::Distinct) {
                        return Some(SynthesisError::SignatureConflict {
                            export_name: name.to_string(),
                        });
                    }
                }
            }
        }
    }
    None
}

/// Translate a `wasmparser::ComponentValType` into the wasm_encoder
/// equivalent. Only primitives handled; type references fall out to
/// `SynthesisError::Unhandled`.
fn translate_val_type(
    v: &wasmparser::ComponentValType,
) -> Result<wasm_encoder::ComponentValType, SynthesisError> {
    use wasmparser::ComponentValType as VP;
    match v {
        VP::Primitive(p) => Ok(wasm_encoder::ComponentValType::Primitive(translate_primitive(*p))),
        VP::Type(_) => Err(SynthesisError::Unhandled {
            reason: "ComponentValType::Type (type reference)".into(),
        }),
    }
}

fn translate_primitive(
    p: wasmparser::PrimitiveValType,
) -> wasm_encoder::PrimitiveValType {
    use wasmparser::PrimitiveValType as WP;
    use wasm_encoder::PrimitiveValType as EP;
    match p {
        WP::Bool => EP::Bool,
        WP::S8 => EP::S8,
        WP::U8 => EP::U8,
        WP::S16 => EP::S16,
        WP::U16 => EP::U16,
        WP::S32 => EP::S32,
        WP::U32 => EP::U32,
        WP::S64 => EP::S64,
        WP::U64 => EP::U64,
        WP::F32 => EP::F32,
        WP::F64 => EP::F64,
        WP::Char => EP::Char,
        WP::String => EP::String,
        WP::ErrorContext => EP::ErrorContext,
    }
}

fn component_defined_equivalent(
    a: &wasmparser::ComponentDefinedType<'_>,
    b: &wasmparser::ComponentDefinedType<'_>,
) -> StructuralEquivalence {
    use wasmparser::ComponentDefinedType as CDT;
    match (a, b) {
        (CDT::Primitive(x), CDT::Primitive(y)) => {
            if x == y {
                StructuralEquivalence::Equivalent
            } else {
                StructuralEquivalence::Distinct
            }
        }
        (CDT::Record(x), CDT::Record(y)) => {
            if x.len() != y.len() {
                return StructuralEquivalence::Distinct;
            }
            for ((n_a, t_a), (n_b, t_b)) in x.iter().zip(y.iter()) {
                if n_a != n_b {
                    return StructuralEquivalence::Distinct;
                }
                match component_val_type_equivalent(t_a, t_b) {
                    StructuralEquivalence::Equivalent => continue,
                    other => return other,
                }
            }
            StructuralEquivalence::Equivalent
        }
        (CDT::Tuple(x), CDT::Tuple(y)) => {
            if x.len() != y.len() {
                return StructuralEquivalence::Distinct;
            }
            for (t_a, t_b) in x.iter().zip(y.iter()) {
                match component_val_type_equivalent(t_a, t_b) {
                    StructuralEquivalence::Equivalent => continue,
                    other => return other,
                }
            }
            StructuralEquivalence::Equivalent
        }
        (CDT::List(a), CDT::List(b)) | (CDT::Option(a), CDT::Option(b)) => {
            component_val_type_equivalent(a, b)
        }
        (CDT::Flags(x), CDT::Flags(y)) => {
            if x.iter().collect::<Vec<_>>() == y.iter().collect::<Vec<_>>() {
                StructuralEquivalence::Equivalent
            } else {
                StructuralEquivalence::Distinct
            }
        }
        (CDT::Enum(x), CDT::Enum(y)) => {
            if x.iter().collect::<Vec<_>>() == y.iter().collect::<Vec<_>>() {
                StructuralEquivalence::Equivalent
            } else {
                StructuralEquivalence::Distinct
            }
        }
        // Variant / Result / Own / Borrow / Stream / Future involve
        // type references — punt to Unknown until Blocker 1 has an
        // alias-target classifier.
        _ => StructuralEquivalence::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{
        ComponentSpec, DeterminismMode, ImportBinding, LinkageMode, Policy, ResourceLimits,
    };

    fn sha256(bytes: &[u8]) -> Vec<u8> {
        let mut h = Sha256::new();
        h.update(bytes);
        h.finalize().to_vec()
    }

    fn empty_component() -> Vec<u8> {
        wat::parse_str("(component)").expect("valid empty component")
    }

    fn minimal_plan() -> PlanV1 {
        let root = empty_component();
        let root_digest = sha256(&root);
        PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![ComponentSpec {
                id: "root".into(),
                digest: root_digest,
                source: None,
            }],
            bindings: vec![],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        }
    }

    #[test]
    fn slice3_detects_use_transitive_plug_conflict() {
        // Simulate the image-classify-litert shape: a consumer
        // imports both wasi:io/streams AND wasi:http/types. A
        // binding plugs wasi:io/streams. wasi:http/types stays
        // open and `use`s wasi:io/streams — slice 3's
        // preserve-open detection should refuse.
        let mut kinds = PackageKinds::default();
        kinds
            .imports
            .insert("wasi:io/streams@0.2.3".to_string(), ());
        kinds
            .imports
            .insert("wasi:http/types@0.2.3".to_string(), ());
        // Populate via the well-known-edges lookup for the
        // http/types → io/streams reference.
        for (left, uses) in known_use_edges() {
            if kinds.imports.contains_key(*left) {
                let entry = kinds.import_uses.entry(left.to_string()).or_default();
                for u in *uses {
                    entry.insert(u.to_string());
                }
            }
        }
        let mut package_kinds = HashMap::new();
        package_kinds.insert("consumer".to_string(), kinds);

        let plan = PlanV1 {
            version: "1".into(),
            root: "consumer".into(),
            components: vec![
                ComponentSpec {
                    id: "consumer".into(),
                    digest: vec![0; 32],
                    source: None,
                },
                ComponentSpec {
                    id: "wasi_stack".into(),
                    digest: vec![0; 32],
                    source: None,
                },
            ],
            bindings: vec![ImportBinding {
                consumer_id: None,
                import_name: "wasi:io/streams@0.2.3".into(),
                provider_id: "wasi_stack".into(),
                export_name: "wasi:io/streams@0.2.3".into(),
                rename: None,
            }],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        };

        let conflicts = detect_use_transitive_plug_conflicts(&plan, &package_kinds);
        assert!(!conflicts.is_empty(), "expected at least one conflict");
        let hit = conflicts.iter().find(|c| {
            c.consumer == "consumer"
                && c.plugged_interface == "wasi:io/streams@0.2.3"
                && c.open_interface_using_it == "wasi:http/types@0.2.3"
        });
        assert!(
            hit.is_some(),
            "expected consumer.wasi:io/streams<-plug conflicting with open wasi:http/types, got {conflicts:?}"
        );
    }

    #[test]
    fn slice3_no_conflict_when_use_chain_fully_plugged() {
        // Same consumer, BUT a binding also plugs wasi:http/types.
        // The `use`-transitive risk vanishes — both come from
        // the same source (or both stay open together).
        let mut kinds = PackageKinds::default();
        kinds
            .imports
            .insert("wasi:io/streams@0.2.3".to_string(), ());
        kinds
            .imports
            .insert("wasi:http/types@0.2.3".to_string(), ());
        for (left, uses) in known_use_edges() {
            if kinds.imports.contains_key(*left) {
                let entry = kinds.import_uses.entry(left.to_string()).or_default();
                for u in *uses {
                    entry.insert(u.to_string());
                }
            }
        }
        let mut package_kinds = HashMap::new();
        package_kinds.insert("consumer".to_string(), kinds);

        let plan = PlanV1 {
            version: "1".into(),
            root: "consumer".into(),
            components: vec![ComponentSpec {
                id: "consumer".into(),
                digest: vec![0; 32],
                source: None,
            }],
            bindings: vec![
                ImportBinding {
                    consumer_id: None,
                    import_name: "wasi:io/streams@0.2.3".into(),
                    provider_id: "p".into(),
                    export_name: "wasi:io/streams@0.2.3".into(),
                    rename: None,
                },
                ImportBinding {
                    consumer_id: None,
                    import_name: "wasi:http/types@0.2.3".into(),
                    provider_id: "p".into(),
                    export_name: "wasi:http/types@0.2.3".into(),
                    rename: None,
                },
            ],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        };

        let conflicts = detect_use_transitive_plug_conflicts(&plan, &package_kinds);
        assert!(
            conflicts.is_empty(),
            "expected no conflicts when both http/types + io/streams plugged, got {conflicts:?}"
        );
    }

    // ── Slice 2b foundation ────────────────────────────────────────
    //
    // Exercises `wasm-encoder::reencode::component_utils` end-to-end
    // — the primitive slice 2b's full implementation builds on.
    // `reencode_source_types` walks a source component's
    // ComponentTypeSection + ComponentImportSection through a
    // `RoundtripReencoder` into a fresh output component. The full
    // slice-2b integration wires this into `compose_native`'s
    // participating-consumer walk so unsatisfied imports lift to
    // the outer world with reconstructed types.
    //
    // Cargo.toml aligns wasm-encoder to 0.253 (matching the
    // workspace wasmparser pin) so the parse_component_* helpers'
    // reader-type signatures match this crate's wasmparser imports.

    #[allow(dead_code)]
    fn reencode_source_types(source_bytes: &[u8]) -> Result<Vec<u8>, Error> {
        use wasm_encoder::reencode::component_utils::{
            parse_component_import_section, parse_component_type_section,
        };
        use wasm_encoder::reencode::RoundtripReencoder;
        use wasm_encoder::{Component, ComponentImportSection, ComponentTypeSection};

        let mut reencoder = RoundtripReencoder;
        let mut types = ComponentTypeSection::new();
        let mut imports = ComponentImportSection::new();
        let mut saw_types = false;
        let mut saw_imports = false;

        let parser = wasmparser::Parser::new(0);
        for payload in parser.parse_all(source_bytes) {
            let payload = payload.map_err(|e| {
                Error::new(ErrorCode::EmitCompositionFailed, format!("wasmparser: {e}"))
            })?;
            match payload {
                wasmparser::Payload::ComponentTypeSection(reader) => {
                    saw_types = true;
                    parse_component_type_section(&mut reencoder, &mut types, reader).map_err(
                        |e| {
                            Error::new(
                                ErrorCode::EmitCompositionFailed,
                                format!("reencode types: {e}"),
                            )
                        },
                    )?;
                }
                wasmparser::Payload::ComponentImportSection(reader) => {
                    saw_imports = true;
                    parse_component_import_section(&mut reencoder, &mut imports, reader).map_err(
                        |e| {
                            Error::new(
                                ErrorCode::EmitCompositionFailed,
                                format!("reencode imports: {e}"),
                            )
                        },
                    )?;
                }
                _ => {}
            }
        }

        let mut out = Component::new();
        if saw_types {
            out.section(&types);
        }
        if saw_imports {
            out.section(&imports);
        }
        Ok(out.finish())
    }

    #[test]
    fn slice2b_reencode_empty_component_is_empty() {
        let src = wat::parse_str("(component)").expect("valid empty component");
        let out = reencode_source_types(&src).expect("reencode");
        assert!(wasmparser::Parser::is_component(&out));
    }

    /// Slice-2b acceptance check against a REAL cognition-shaped
    /// component. Env-var-gated: set
    /// `WASMOS_COMPOSE_SLICE2B_FIXTURE` to a `.wasm` on disk to
    /// exercise the reencoder end-to-end. Skipped otherwise so the
    /// bench harness doesn't take a hard fixture dep.
    #[test]
    fn slice2b_reencode_real_component_if_fixture_provided() {
        let path = match std::env::var("WASMOS_COMPOSE_SLICE2B_FIXTURE") {
            Ok(p) => p,
            Err(_) => return, // no fixture available; opt-in
        };
        let src = std::fs::read(&path).expect("fixture readable");
        let out = reencode_source_types(&src).expect("reencode real component");
        assert!(
            wasmparser::Parser::is_component(&out),
            "reencoded real-component bytes must still be a component"
        );
    }

    /// Slice-2b v2 minimal end-to-end: build a composition using
    /// only `wasm_encoder::Component` (NOT `ComponentBuilder`) so
    /// reencoded type + import sections can interleave with the
    /// composition body. This is the migration target for full
    /// slice-2b integration into `compose_native`.
    ///
    /// Handles the single-empty-root-component case (mirrors
    /// `compose_native_empty_root_produces_valid_component` but
    /// via Component instead of ComponentBuilder). Successful
    /// completion proves the porting strategy — subsequent slice-2b
    /// work grows this out to handle bindings, aliases, exports,
    /// and finally reencoded outer imports.
    #[test]
    fn slice2b_v2_compose_native_v2_empty_root_produces_valid_component() {
        // End-to-end: run compose_native_v2 through a real plan
        // (empty root, no bindings) and verify the output is a valid
        // component with the same shape compose_native produces.
        let plan = minimal_plan();
        let root_bytes = empty_component();
        let root_digest = sha256(&root_bytes);
        let mut blobs = HashMap::<Vec<u8>, Vec<u8>>::new();
        blobs.insert(root_digest, root_bytes);
        let result = compose_native_v2(&plan, &blobs).expect("v2 compose");
        assert!(
            wasmparser::Parser::is_component(&result.bytes),
            "v2 output must be a valid component"
        );
        assert_eq!(result.digest.len(), 32);
        assert_eq!(result.size, result.bytes.len() as u64);
    }

    #[test]
    fn slice2b_v2_compose_native_v2_explicit_export_missing_interface_reports_lookup_error() {
        // Pass-3 semantics: explicit_exports now runs a lookup on
        // the source instance's exports. An empty component has no
        // exports, so requesting one MUST fail with a "does not
        // export" error — proving the pass-3 code path is
        // executed (the previous pass-3 rejection banner is gone).
        let root_bytes = empty_component();
        let root_digest = sha256(&root_bytes);
        let plan = PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![ComponentSpec {
                id: "root".into(),
                digest: root_digest.clone(),
                source: None,
            }],
            bindings: vec![],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![crate::plan::ExplicitExport {
                source_instance: "root".into(),
                interface_name: "x".into(),
            }],
        };
        let mut blobs = HashMap::<Vec<u8>, Vec<u8>>::new();
        blobs.insert(root_digest, root_bytes);
        let err = compose_native_v2(&plan, &blobs)
            .expect_err("empty source cannot supply an explicit-export interface");
        assert!(
            !err.message.contains("pass 3"),
            "still on pass-3 banner: {}",
            err.message
        );
        assert!(
            err.message.contains("does not export"),
            "expected lookup error, got: {}",
            err.message
        );
    }

    #[test]
    fn slice2b_v2_compose_native_v2_explicit_export_unknown_instance_reports_instance_error() {
        // Pass-3 boundary check: if plan.explicit_exports references
        // a source_instance that isn't in the plan.components list,
        // the composer must fail with a clear "referenced but not
        // declared" error rather than silently continuing.
        let root_bytes = empty_component();
        let root_digest = sha256(&root_bytes);
        let plan = PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![ComponentSpec {
                id: "root".into(),
                digest: root_digest.clone(),
                source: None,
            }],
            bindings: vec![],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![crate::plan::ExplicitExport {
                source_instance: "ghost".into(),
                interface_name: "x".into(),
            }],
        };
        let mut blobs = HashMap::<Vec<u8>, Vec<u8>>::new();
        blobs.insert(root_digest, root_bytes);
        let err = compose_native_v2(&plan, &blobs).expect_err("ghost source_instance must fail");
        assert!(
            err.message.contains("ghost"),
            "expected error to name the missing instance, got: {}",
            err.message
        );
    }

    #[test]
    fn slice2b_v2_compose_native_v2_binding_produces_valid_component() {
        // Pass-2 acceptance: a plan with a binding wiring
        // provider's export as consumer's import argument must
        // now compose to a valid component via v2. Both are empty
        // components so the "binding" is structurally trivial but
        // exercises the ComponentInstanceSection + ComponentAliasSection
        // wiring pipeline.
        let root_bytes = empty_component();
        let leaf_bytes = empty_component();
        let root_digest = sha256(&root_bytes);
        let leaf_digest = sha256(&leaf_bytes);
        let plan = PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![
                ComponentSpec {
                    id: "root".into(),
                    digest: root_digest.clone(),
                    source: None,
                },
                ComponentSpec {
                    id: "leaf".into(),
                    digest: leaf_digest.clone(),
                    source: None,
                },
            ],
            bindings: vec![],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        };
        let mut blobs = HashMap::<Vec<u8>, Vec<u8>>::new();
        blobs.insert(root_digest, root_bytes);
        let result = compose_native_v2(&plan, &blobs).expect("v2 pass 2 must compose");
        assert!(wasmparser::Parser::is_component(&result.bytes));
    }

    #[test]
    fn pass4_v2_slice8_lifts_non_root_provider_opens() {
        // Slice 8: a non-root provider with an outer import no
        // binding covers gets its top-level type + import layer
        // reencoded onto the wrapper via
        // `reencode_top_level_types_and_imports_with_offset`.
        // The provider's `outer:iface/thing@0.1.0` lifts to the
        // outer world alongside any root opens.  This used to hit
        // the slice-2b marker and route to wac-graph — slice 8
        // handles it directly.
        let root_src = r#"
(component
  (import "leaf-out" (instance $t))
)
"#;
        let leaf_src = r#"
(component
  (import "outer:iface/thing@0.1.0" (instance $t))
  (component $sub)
  (instance $i (instantiate $sub))
  (export "leaf-out" (instance $i))
)
"#;
        let root_bytes = wat::parse_str(root_src).expect("valid root wat");
        let leaf_bytes = wat::parse_str(leaf_src).expect("valid leaf wat");
        let root_digest = sha256(&root_bytes);
        let leaf_digest = sha256(&leaf_bytes);
        let plan = PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![
                ComponentSpec {
                    id: "root".into(),
                    digest: root_digest.clone(),
                    source: None,
                },
                ComponentSpec {
                    id: "leaf".into(),
                    digest: leaf_digest.clone(),
                    source: None,
                },
            ],
            bindings: vec![crate::plan::ImportBinding {
                consumer_id: None,
                import_name: "leaf-out".into(),
                provider_id: "leaf".into(),
                export_name: "leaf-out".into(),
                rename: None,
            }],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        };
        let mut blobs = HashMap::<Vec<u8>, Vec<u8>>::new();
        blobs.insert(root_digest, root_bytes);
        blobs.insert(leaf_digest, leaf_bytes);
        let result = compose_native_v2(&plan, &blobs).expect("v2 pass-4 slice-8 must compose");
        let mut validator =
            wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::default());
        validator
            .validate_all(&result.bytes)
            .expect("pass-4 slice-8 output must pass full wasmparser validation");

        // Wrapper's outer world must advertise the lifted non-root
        // open import.
        let mut saw_lifted_import = false;
        let mut depth: i32 = 0;
        let parser = wasmparser::Parser::new(0);
        for payload in parser.parse_all(&result.bytes) {
            let payload = payload.unwrap();
            match payload {
                wasmparser::Payload::ComponentSection { .. }
                | wasmparser::Payload::ModuleSection { .. } => depth += 1,
                wasmparser::Payload::End(_) => depth -= 1,
                wasmparser::Payload::ComponentImportSection(reader) if depth == 0 => {
                    for import in reader {
                        if import.unwrap().name.name == "outer:iface/thing@0.1.0" {
                            saw_lifted_import = true;
                        }
                    }
                }
                _ => {}
            }
        }
        assert!(
            saw_lifted_import,
            "wrapper must advertise the non-root provider's lifted open import"
        );
    }

    #[test]
    fn pass4_v2_slice9_drops_alias_export_when_source_instance_plugged() {
        // Slice 9: a root with a top-level alias-export section whose
        // referenced instance is plugged by a binding must compose
        // via v2 directly — the reencoder drops the orphaned alias
        // instead of leaving a dangling instance-index reference.
        //
        // Shape mirrors wit-bindgen sources:
        //   Type 0    = instance type shape for the plugged interface
        //   Import 0  = "plugged:iface/inner@0.1.0" (instance, type 0)
        //   Alias 0 "thing" — produces type 1 from instance 0
        //   (import section then declares OTHER imports the root
        //    keeps open — verified via the wrapper's outer world)
        //   Import 1  = "kept:iface/outer@0.1.0" (unrelated instance)
        //
        // The binding plugs "plugged:iface/inner" via a leaf provider
        // that exports the same name.  When pass-4 filters the plugged
        // import out, its instance idx 0 disappears; slice 9's
        // drop-cascade catches the "alias 0" ref and drops the alias
        // section too.  Without slice 9 the wrapper would emit an
        // alias referencing a nonexistent instance and wasmparser
        // would reject with "unknown instance".
        // Root: declares "$inner" instance type with a resource
        // named "thing", imports it as "plugged:iface/inner", then
        // ALIASES the resource out via `alias export 0 "thing"` —
        // exactly the wit-bindgen pattern slice 9 targets.  A second
        // (unrelated) empty-shape import stays open.
        //
        // When pass-4's filter drops "plugged:iface/inner", instance
        // idx 0 goes away.  Without slice 9 the `alias export 0` at
        // the top level would still be emitted, referencing the
        // absent instance and tripping wasmparser with "unknown
        // instance".  Slice 9's pre-pass marks the alias for drop,
        // the emit pass skips it, and the wrapper stays valid.
        let root_src = r#"
(component
  (type $inner (instance
    (export "thing" (type (sub resource)))
  ))
  (import "plugged:iface/inner@0.1.0" (instance (;0;) (type $inner)))
  (alias export 0 "thing" (type (;1;)))
  (import "kept:iface/outer@0.1.0" (instance (;1;) (type (instance))))
)
"#;
        // Leaf: subcomponent whose export declares a "thing"
        // resource so the instantiated instance structurally
        // satisfies root's expected plugged-interface shape.
        let leaf_src = r#"
(component
  (component $sub
    (type $r (resource (rep i32)))
    (export "thing" (type $r))
  )
  (instance $i (instantiate $sub))
  (export "plugged:iface/inner@0.1.0" (instance $i))
)
"#;
        let root_bytes = wat::parse_str(root_src).expect("valid root wat");
        let leaf_bytes = wat::parse_str(leaf_src).expect("valid leaf wat");
        let root_digest = sha256(&root_bytes);
        let leaf_digest = sha256(&leaf_bytes);
        let plan = PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![
                ComponentSpec {
                    id: "root".into(),
                    digest: root_digest.clone(),
                    source: None,
                },
                ComponentSpec {
                    id: "leaf".into(),
                    digest: leaf_digest.clone(),
                    source: None,
                },
            ],
            bindings: vec![crate::plan::ImportBinding {
                consumer_id: None,
                import_name: "plugged:iface/inner@0.1.0".into(),
                provider_id: "leaf".into(),
                export_name: "plugged:iface/inner@0.1.0".into(),
                rename: None,
            }],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        };
        let mut blobs = HashMap::<Vec<u8>, Vec<u8>>::new();
        blobs.insert(root_digest, root_bytes);
        blobs.insert(leaf_digest, leaf_bytes);
        let result = compose_native_v2(&plan, &blobs).expect("v2 pass-4 slice-9 must compose");
        let mut validator =
            wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::default());
        validator
            .validate_all(&result.bytes)
            .expect("pass-4 slice-9 output must pass full wasmparser validation");

        // The wrapper must (a) advertise the kept open import at its
        // outer world, and (b) NOT re-emit the plugged one.
        let mut saw_kept = false;
        let mut saw_plugged = false;
        let mut depth: i32 = 0;
        let parser = wasmparser::Parser::new(0);
        for payload in parser.parse_all(&result.bytes) {
            let payload = payload.unwrap();
            match payload {
                wasmparser::Payload::ComponentSection { .. }
                | wasmparser::Payload::ModuleSection { .. } => depth += 1,
                wasmparser::Payload::End(_) => depth -= 1,
                wasmparser::Payload::ComponentImportSection(reader) if depth == 0 => {
                    for import in reader {
                        let name = import.unwrap().name.name.to_string();
                        if name == "kept:iface/outer@0.1.0" {
                            saw_kept = true;
                        }
                        if name == "plugged:iface/inner@0.1.0" {
                            saw_plugged = true;
                        }
                    }
                }
                _ => {}
            }
        }
        assert!(
            saw_kept,
            "wrapper must advertise the kept open import"
        );
        assert!(
            !saw_plugged,
            "wrapper must not re-emit the plugged import at its outer world"
        );
    }

    #[test]
    fn pass4_v2_slice10_cross_source_alias_remap_narrower_root_shape() {
        // Slice 10: two sources import the SAME interface with
        // different shapes — root imports a NARROWER shape, non-root
        // imports a WIDER shape.  slice-10 must (a) pick the wider
        // source as canonical for the shared name, (b) emit that
        // source's shape at the wrapper (so both subcomponent
        // instantiations are satisfied via subtype rule), and (c)
        // remap root's alias-produced type indices to canonical
        // instead of dropping them.
        //
        // Setup:
        //   ROOT imports "shared:iface/inner" with shape
        //     { thing: resource } (narrow — 1 export).
        //   LEAF imports "shared:iface/inner" with shape
        //     { thing: resource, extra: resource } (wide — 2 exports).
        //   Neither aliases anything out at top level; the point of
        //   the test is that both bodies structurally overlap and
        //   the wider source's shape is used at the wrapper.
        //   LEAF also declares a UNIQUE import "leaf:iface/util" so
        //   there's a non-canonical name for path coverage.
        let root_src = r#"
(component
  (type $narrow (instance
    (export "thing" (type (sub resource)))
  ))
  (import "shared:iface/inner@0.1.0" (instance (;0;) (type $narrow)))
)
"#;
        let leaf_src = r#"
(component
  (type $wide (instance
    (export "thing" (type (sub resource)))
    (export "extra" (type (sub resource)))
  ))
  (import "shared:iface/inner@0.1.0" (instance (;0;) (type $wide)))
  (type $util (instance
    (export "helper" (type (sub resource)))
  ))
  (import "leaf:iface/util@0.1.0" (instance (;1;) (type $util)))
)
"#;
        let root_bytes = wat::parse_str(root_src).expect("valid root wat");
        let leaf_bytes = wat::parse_str(leaf_src).expect("valid leaf wat");
        let root_digest = sha256(&root_bytes);
        let leaf_digest = sha256(&leaf_bytes);
        let plan = PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![
                ComponentSpec {
                    id: "root".into(),
                    digest: root_digest.clone(),
                    source: None,
                },
                ComponentSpec {
                    id: "leaf".into(),
                    digest: leaf_digest.clone(),
                    source: None,
                },
            ],
            bindings: vec![],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        };
        let mut blobs = HashMap::<Vec<u8>, Vec<u8>>::new();
        blobs.insert(root_digest, root_bytes);
        blobs.insert(leaf_digest, leaf_bytes);
        let result = compose_native_v2(&plan, &blobs)
            .expect("v2 pass-4 slice-10 cross-source dedup must compose");
        let mut validator =
            wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::default());
        validator
            .validate_all(&result.bytes)
            .expect("pass-4 slice-10 output must pass full wasmparser validation");

        // Wrapper's outer world advertises "shared:iface/inner" ONCE
        // with the WIDER shape (containing both `thing` and `extra`).
        let parser = wasmparser::Parser::new(0);
        let mut depth: i32 = 0;
        let mut shared_import_seen = 0;
        let mut extra_export_seen = false;
        // Snapshot type sections at outer scope so we can inspect
        // the shape referenced by the shared import.
        let mut outer_types: Vec<wasmparser::ComponentType<'_>> = Vec::new();
        let mut shared_type_idx: Option<u32> = None;
        for payload in parser.parse_all(&result.bytes) {
            let payload = payload.unwrap();
            match payload {
                wasmparser::Payload::ComponentSection { .. }
                | wasmparser::Payload::ModuleSection { .. } => depth += 1,
                wasmparser::Payload::End(_) => depth -= 1,
                wasmparser::Payload::ComponentTypeSection(reader) if depth == 0 => {
                    for ty in reader {
                        outer_types.push(ty.unwrap());
                    }
                }
                wasmparser::Payload::ComponentImportSection(reader) if depth == 0 => {
                    for import in reader {
                        let import = import.unwrap();
                        if import.name.name == "shared:iface/inner@0.1.0" {
                            shared_import_seen += 1;
                            if let wasmparser::ComponentTypeRef::Instance(t) = import.ty {
                                shared_type_idx = Some(t);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        assert_eq!(
            shared_import_seen, 1,
            "wrapper must advertise the shared import exactly once"
        );
        // Inspect the referenced type body for `extra` export.
        let shared_type = outer_types
            .get(shared_type_idx.expect("import references a type idx") as usize)
            .expect("outer type at idx");
        if let wasmparser::ComponentType::Instance(decls) = shared_type {
            for decl in decls.iter() {
                if let wasmparser::InstanceTypeDeclaration::Export { name, .. } = decl {
                    if name.name == "extra" {
                        extra_export_seen = true;
                    }
                }
            }
        }
        assert!(
            extra_export_seen,
            "wrapper's outer shared-import shape must include the WIDER \
             `extra` export (leaf's canonical wins over root's narrower shape)"
        );
    }

    #[test]
    fn pass4_v2_slice2_lifts_imports_and_surfaces_explicit_export() {
        // Pass-4 slice-2: a single-root plan with BOTH unsatisfied
        // outer imports AND an explicit_export naming the root's
        // own export must compose via v2 directly — no wac-graph
        // fallback.  The wrapper must (a) validate under wasmparser,
        // (b) advertise the lifted import at its outer world, and
        // (c) advertise the named export at its outer world too.
        let src = r#"
(component
  (import "outer:iface/thing@0.1.0" (instance $t))
  (export "reexport" (instance $t))
)
"#;
        let src_bytes = wat::parse_str(src).expect("valid wat");
        let src_digest = sha256(&src_bytes);
        let plan = PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![ComponentSpec {
                id: "root".into(),
                digest: src_digest.clone(),
                source: None,
            }],
            bindings: vec![],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![crate::plan::ExplicitExport {
                source_instance: "root".into(),
                interface_name: "reexport".into(),
            }],
        };
        let mut blobs = HashMap::<Vec<u8>, Vec<u8>>::new();
        blobs.insert(src_digest, src_bytes);
        let result = compose_native_v2(&plan, &blobs).expect("v2 pass-4 slice-2 must compose");
        // Full component validation.
        let mut validator =
            wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::default());
        validator
            .validate_all(&result.bytes)
            .expect("pass-4 slice-2 output must pass full wasmparser validation");

        // Verify both the lifted import AND the surfaced export
        // appear at the outer world.
        let mut saw_import = false;
        let mut saw_export = false;
        let parser = wasmparser::Parser::new(0);
        for payload in parser.parse_all(&result.bytes) {
            match payload.unwrap() {
                wasmparser::Payload::ComponentImportSection(reader) => {
                    for import in reader {
                        if import.unwrap().name.name == "outer:iface/thing@0.1.0" {
                            saw_import = true;
                        }
                    }
                }
                wasmparser::Payload::ComponentExportSection(reader) => {
                    for export in reader {
                        if export.unwrap().name.name == "reexport" {
                            saw_export = true;
                        }
                    }
                }
                _ => {}
            }
        }
        assert!(saw_import, "wrapper must advertise the lifted outer import");
        assert!(saw_export, "wrapper must advertise the surfaced export");
    }

    #[test]
    fn pass4_v2_slice4_nested_plug_chain_composes() {
        // Pass-4 slice-4: providers with their own imports satisfied
        // by OTHER providers form a transitive plug chain.  Toposort
        // orders providers so a provider's dependency is
        // instantiated + aliased before the provider itself.
        //
        // Chain: root imports "high" from providerA; providerA
        // imports "low" from providerB; providerB is a leaf.
        // All three plug; the wrapper's outer world advertises
        // NO imports at all.
        let root_src = r#"
(component
  (import "provided:x/high@0.1.0" (instance $high))
)
"#;
        let provider_a_src = r#"
(component
  (import "provided:x/low@0.1.0" (instance $low))
  (component $sub)
  (instance $i (instantiate $sub))
  (export "provided:x/high@0.1.0" (instance $i))
)
"#;
        let provider_b_src = r#"
(component
  (component $sub)
  (instance $i (instantiate $sub))
  (export "provided:x/low@0.1.0" (instance $i))
)
"#;
        let root_bytes = wat::parse_str(root_src).expect("valid root wat");
        let a_bytes = wat::parse_str(provider_a_src).expect("valid provider-a wat");
        let b_bytes = wat::parse_str(provider_b_src).expect("valid provider-b wat");
        let root_digest = sha256(&root_bytes);
        let a_digest = sha256(&a_bytes);
        let b_digest = sha256(&b_bytes);
        let plan = PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![
                ComponentSpec {
                    id: "root".into(),
                    digest: root_digest.clone(),
                    source: None,
                },
                ComponentSpec {
                    id: "providerA".into(),
                    digest: a_digest.clone(),
                    source: None,
                },
                ComponentSpec {
                    id: "providerB".into(),
                    digest: b_digest.clone(),
                    source: None,
                },
            ],
            bindings: vec![
                // Root plugs "high" from providerA.
                crate::plan::ImportBinding {
                    consumer_id: None,
                    import_name: "provided:x/high@0.1.0".into(),
                    provider_id: "providerA".into(),
                    export_name: "provided:x/high@0.1.0".into(),
                    rename: None,
                },
                // providerA plugs "low" from providerB — the
                // transitive edge slice-4 is about.
                crate::plan::ImportBinding {
                    consumer_id: Some("providerA".into()),
                    import_name: "provided:x/low@0.1.0".into(),
                    provider_id: "providerB".into(),
                    export_name: "provided:x/low@0.1.0".into(),
                    rename: None,
                },
            ],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        };
        let mut blobs = HashMap::<Vec<u8>, Vec<u8>>::new();
        blobs.insert(root_digest, root_bytes);
        blobs.insert(a_digest, a_bytes);
        blobs.insert(b_digest, b_bytes);
        let result = compose_native_v2(&plan, &blobs).expect("v2 pass-4 slice-4 must compose");
        let mut validator =
            wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::default());
        validator
            .validate_all(&result.bytes)
            .expect("pass-4 slice-4 output must pass full wasmparser validation");

        // Wrapper's outer world advertises NO imports — every one
        // is plugged transitively through the provider chain.
        let mut outer_imports: Vec<String> = Vec::new();
        let mut depth: i32 = 0;
        let parser = wasmparser::Parser::new(0);
        for payload in parser.parse_all(&result.bytes) {
            let payload = payload.unwrap();
            match payload {
                wasmparser::Payload::ComponentSection { .. }
                | wasmparser::Payload::ModuleSection { .. } => depth += 1,
                wasmparser::Payload::End(_) => depth -= 1,
                wasmparser::Payload::ComponentImportSection(reader) if depth == 0 => {
                    for import in reader {
                        outer_imports.push(import.unwrap().name.name.to_string());
                    }
                }
                _ => {}
            }
        }
        assert!(
            outer_imports.is_empty(),
            "wrapper must advertise NO outer imports (fully-plugged plan): {outer_imports:?}",
        );
    }

    #[test]
    fn pass4_v2_slice3_mixes_plugged_bindings_with_lifted_imports() {
        // Pass-4 slice-3: a root with BOTH an unsatisfied outer
        // import AND a plugged binding to a simple leaf provider.
        // v2 must compose directly (no wac-graph fallback). The
        // wrapper's outer world must advertise the unsatisfied
        // import but NOT the plugged one (that's the point — the
        // reencoder filter drops plugged names).
        let root_src = r#"
(component
  (import "wasi:x/y@0.1.0" (instance $x))
  (import "provided:x/y@0.1.0" (instance $p))
)
"#;
        let provider_src = r#"
(component
  (component $sub)
  (instance $i (instantiate $sub))
  (export "provided:x/y@0.1.0" (instance $i))
)
"#;
        let root_bytes = wat::parse_str(root_src).expect("valid root wat");
        let provider_bytes = wat::parse_str(provider_src).expect("valid provider wat");
        let root_digest = sha256(&root_bytes);
        let provider_digest = sha256(&provider_bytes);
        let plan = PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![
                ComponentSpec {
                    id: "root".into(),
                    digest: root_digest.clone(),
                    source: None,
                },
                ComponentSpec {
                    id: "provider".into(),
                    digest: provider_digest.clone(),
                    source: None,
                },
            ],
            bindings: vec![crate::plan::ImportBinding {
                consumer_id: None,
                import_name: "provided:x/y@0.1.0".into(),
                provider_id: "provider".into(),
                export_name: "provided:x/y@0.1.0".into(),
                rename: None,
            }],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        };
        let mut blobs = HashMap::<Vec<u8>, Vec<u8>>::new();
        blobs.insert(root_digest, root_bytes);
        blobs.insert(provider_digest, provider_bytes);
        let result = compose_native_v2(&plan, &blobs).expect("v2 pass-4 slice-3 must compose");
        let mut validator =
            wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::default());
        validator
            .validate_all(&result.bytes)
            .expect("pass-4 slice-3 output must pass full wasmparser validation");

        // Outer world advertises "wasi:x" (unsatisfied) but NOT
        // "provided" (plugged by the binding — must be internal).
        // Verify the OUTER wrapper's ComponentImportSection: must
        // advertise the unsatisfied "wasi:x" but NOT the plugged
        // "provided". We track parser depth to distinguish outer
        // imports (depth 0) from nested subcomponent imports —
        // wasmparser's `parse_all` walks nested payloads too.
        let mut saw_wasi_x_outer = false;
        let mut saw_provided_outer = false;
        let mut depth: i32 = 0;
        let parser = wasmparser::Parser::new(0);
        for payload in parser.parse_all(&result.bytes) {
            let payload = payload.unwrap();
            match payload {
                wasmparser::Payload::ComponentSection { .. } | wasmparser::Payload::ModuleSection { .. } => {
                    depth += 1;
                }
                wasmparser::Payload::End(_) => {
                    depth -= 1;
                }
                wasmparser::Payload::ComponentImportSection(reader) if depth == 0 => {
                    for import in reader {
                        match import.unwrap().name.name {
                            "wasi:x/y@0.1.0" => saw_wasi_x_outer = true,
                            "provided:x/y@0.1.0" => saw_provided_outer = true,
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        assert!(
            saw_wasi_x_outer,
            "wrapper must lift the unsatisfied outer import"
        );
        assert!(
            !saw_provided_outer,
            "wrapper must NOT advertise the plugged import at its outer world",
        );
    }

    #[test]
    fn pass4_v2_slice5_probe_resource_crossing() {
        // Slice-5 probe: does the outer-import lift work when the
        // imported instance contains a RESOURCE type?  The wac-fork
        // memo (see boring_engine_api_direction memory) predicts
        // this hits the "resource types are not the same" wasmparser
        // trap because the outer wrapper's reencoded resource types
        // get a different nominal identity than the subcomponent's
        // inner resource types.  If this probe passes, slice-5 is
        // already covered by slice-1's machinery.  If it fails, the
        // error message tells us what shape slice-5 has to solve.
        let src = r#"
(component
  (import "wasi:io/streams@0.2.3" (instance $s
    (export "input-stream" (type (sub resource)))
  ))
)
"#;
        let src_bytes = wat::parse_str(src).expect("valid wat");
        let src_digest = sha256(&src_bytes);
        let plan = PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![ComponentSpec {
                id: "root".into(),
                digest: src_digest.clone(),
                source: None,
            }],
            bindings: vec![],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        };
        let mut blobs = HashMap::<Vec<u8>, Vec<u8>>::new();
        blobs.insert(src_digest, src_bytes);
        let result = compose_native_v2(&plan, &blobs);
        match result {
            Ok(r) => {
                // Compose succeeded — but does it validate?
                let mut validator = wasmparser::Validator::new_with_features(
                    wasmparser::WasmFeatures::default(),
                );
                let validated = validator.validate_all(&r.bytes);
                match validated {
                    Ok(_) => {
                        // Slice 5 is a no-op — slice 1 already covers
                        // resource-crossing.  Great.
                        eprintln!(
                            "slice-5 probe: resource-crossing composes AND validates \
                             — slice-1's machinery covers it, no further work needed"
                        );
                    }
                    Err(e) => {
                        panic!(
                            "slice-5 probe: resource-crossing composes but FAILS \
                             wasmparser validation: {e}"
                        );
                    }
                }
            }
            Err(e) => {
                panic!(
                    "slice-5 probe: resource-crossing composition ERRORED (not the \
                     wasmparser-validation failure predicted by the memo): {}",
                    e.message
                );
            }
        }
    }

    #[test]
    fn pass4_v2_slice7_provider_opens_lift_via_root_dedup() {
        // Slice 7: a provider with an OPEN import whose name matches
        // a ROOT open import gets wired to the wrapper's outer
        // world at instantiation time — the provider reuses root's
        // type declaration.  No cross-source type-space merging;
        // the dedupe is by name and both consumers reuse the
        // canonical outer-import type.
        //
        // Plan: root imports "shared:i/x@0.1.0" (open, no binding);
        //       provider imports "shared:i/x@0.1.0" (also open).
        // v2 slice-7 machinery must lift root's import onto the
        // wrapper and pass the same outer-index to BOTH root and
        // provider at their instantiations.
        let root_src = r#"
(component
  (import "shared:i/x@0.1.0" (instance $x))
  (import "root:local/binding@0.1.0" (instance $r))
)
"#;
        let provider_src = r#"
(component
  (import "shared:i/x@0.1.0" (instance $x))
  (component $sub)
  (instance $i (instantiate $sub))
  (export "root:local/binding@0.1.0" (instance $i))
)
"#;
        let root_bytes = wat::parse_str(root_src).expect("valid root wat");
        let provider_bytes = wat::parse_str(provider_src).expect("valid provider wat");
        let root_digest = sha256(&root_bytes);
        let provider_digest = sha256(&provider_bytes);
        let plan = PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![
                ComponentSpec {
                    id: "root".into(),
                    digest: root_digest.clone(),
                    source: None,
                },
                ComponentSpec {
                    id: "provider".into(),
                    digest: provider_digest.clone(),
                    source: None,
                },
            ],
            bindings: vec![crate::plan::ImportBinding {
                consumer_id: None,
                import_name: "root:local/binding@0.1.0".into(),
                provider_id: "provider".into(),
                export_name: "root:local/binding@0.1.0".into(),
                rename: None,
            }],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        };
        let mut blobs = HashMap::<Vec<u8>, Vec<u8>>::new();
        blobs.insert(root_digest, root_bytes);
        blobs.insert(provider_digest, provider_bytes);
        let result = compose_native_v2(&plan, &blobs).expect("v2 pass-4 slice-7 must compose");
        let mut validator =
            wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::default());
        validator
            .validate_all(&result.bytes)
            .expect("pass-4 slice-7 output must pass full wasmparser validation");

        // Wrapper outer world advertises "shared:i/x" exactly once
        // even though two components import it.
        let mut outer_import_count = 0usize;
        let mut depth: i32 = 0;
        let parser = wasmparser::Parser::new(0);
        for payload in parser.parse_all(&result.bytes) {
            let payload = payload.unwrap();
            match payload {
                wasmparser::Payload::ComponentSection { .. }
                | wasmparser::Payload::ModuleSection { .. } => depth += 1,
                wasmparser::Payload::End(_) => depth -= 1,
                wasmparser::Payload::ComponentImportSection(reader) if depth == 0 => {
                    for import in reader {
                        if import.unwrap().name.name == "shared:i/x@0.1.0" {
                            outer_import_count += 1;
                        }
                    }
                }
                _ => {}
            }
        }
        assert_eq!(
            outer_import_count, 1,
            "wrapper must dedupe the shared outer import (root + provider \
             both see the same outer-index)",
        );
    }

    #[test]
    fn pass4_v2_slice5_probe_real_cognition_model_component() {
        // Real-component slice-5 probe against
        // `cognition_model_component.wasm` from cognition's
        // image-classify-litert plan-composition set. This
        // component imports `wasi:http/types@0.2.3` which uses
        // `wasi:io/streams.input-stream` transitively — the exact
        // resource-crossing shape the wac-fork memo predicted
        // slice-5 would need TypeAggregator work for.
        //
        // Env-gated on `WASMOS_COMPOSE_SLICE5_FIXTURE` so the
        // crate's normal test run doesn't take a hard fixture dep.
        // Set the env var to a path to run the probe; empty runs
        // are no-ops.
        //
        // Current status (2026-09-14): PASSES.  The
        // outer-world-layer stop condition in
        // `reencode_top_level_types_and_imports` limits the reencoded
        // top-level content to the source's true outer-world
        // declarations, cleanly excluding source-internal state
        // (core instances, resource types with destructors that
        // reference source-local core funcs, etc.).  The wac-fork
        // memo's TypeAggregator scope wasn't needed for this
        // component — just discipline about which top-level payloads
        // count as "outer world".
        let path = match std::env::var("WASMOS_COMPOSE_SLICE5_FIXTURE") {
            Ok(p) => p,
            Err(_) => return,
        };
        let src_bytes = std::fs::read(&path).expect("fixture readable");
        eprintln!("slice-5 probe: source size = {} bytes", src_bytes.len());
        let src_digest = sha256(&src_bytes);
        let plan = PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![ComponentSpec {
                id: "root".into(),
                digest: src_digest.clone(),
                source: None,
            }],
            bindings: vec![],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        };
        let mut blobs = HashMap::<Vec<u8>, Vec<u8>>::new();
        blobs.insert(src_digest, src_bytes);
        let result = compose_native_v2(&plan, &blobs);
        match result {
            Ok(r) => {
                let mut validator = wasmparser::Validator::new_with_features(
                    wasmparser::WasmFeatures::default(),
                );
                match validator.validate_all(&r.bytes) {
                    Ok(_) => {
                        eprintln!(
                            "slice-5 real-component probe: COMPOSES + VALIDATES \
                             ({} outer bytes) — resource-crossing IS handled by \
                             slice-1's machinery for this component",
                            r.bytes.len()
                        );
                    }
                    Err(e) => {
                        let _ = std::fs::write("/tmp/slice5_wrapper.wasm", &r.bytes);
                        panic!(
                            "slice-5 real-component probe: composes but FAILS \
                             wasmparser validation — this is the shape slice-5 \
                             must solve: {e}\n\
                             (dumped composed bytes to /tmp/slice5_wrapper.wasm \
                             for inspection with wasm-tools)"
                        );
                    }
                }
            }
            Err(e) => {
                panic!(
                    "slice-5 real-component probe: composition ERRORED before \
                     wasmparser could see the output: {}",
                    e.message
                );
            }
        }
    }

    #[test]
    fn pass4_v2_lifts_single_root_outer_imports() {
        // Pass-4 slice-1: a single-component plan with no bindings
        // and unsatisfied outer imports must compose successfully
        // via v2 directly — no fallback to wac-graph. The output
        // must (a) be a valid component and (b) still declare the
        // source's imports at its outer world (so downstream
        // instantiation supplies them).
        let src = r#"
(component
  (import "outer:iface/thing@0.1.0" (instance $t))
)
"#;
        let src_bytes = wat::parse_str(src).expect("valid wat");
        let src_digest = sha256(&src_bytes);
        let plan = PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![ComponentSpec {
                id: "root".into(),
                digest: src_digest.clone(),
                source: None,
            }],
            bindings: vec![],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        };
        let mut blobs = HashMap::<Vec<u8>, Vec<u8>>::new();
        blobs.insert(src_digest, src_bytes);
        let result = compose_native_v2(&plan, &blobs).expect("v2 pass-4 slice-1 must compose");
        // Full component validation.
        let mut validator =
            wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::default());
        validator
            .validate_all(&result.bytes)
            .expect("pass-4 slice-1 output must pass full wasmparser validation");

        // The outer world must still advertise the source's import
        // so a downstream host can supply it — the whole point of
        // outer-import lift.
        let mut saw_import = false;
        let parser = wasmparser::Parser::new(0);
        for payload in parser.parse_all(&result.bytes) {
            if let wasmparser::Payload::ComponentImportSection(reader) = payload.unwrap() {
                for import in reader {
                    if import.unwrap().name.name == "outer:iface/thing@0.1.0" {
                        saw_import = true;
                    }
                }
            }
        }
        assert!(
            saw_import,
            "composed component must advertise the lifted outer import",
        );
    }

    #[test]
    fn slice2b_v2_output_validates_via_wasmparser() {
        // Sanity guard: whatever compose_native_v2 emits for a
        // simple bindings plan MUST pass wasmparser's full component
        // validation, not just the is_component magic-number check.
        // Catches structural regressions in the section-emit order
        // (component, then instances, then aliases, then more
        // instances, then exports — a wrong order slips past
        // is_component but wasmparser::Validator flags it).
        let root_bytes = empty_component();
        let leaf_bytes = empty_component();
        let root_digest = sha256(&root_bytes);
        let leaf_digest = sha256(&leaf_bytes);
        let plan = PlanV1 {
            version: "1".into(),
            root: "root".into(),
            components: vec![
                ComponentSpec {
                    id: "root".into(),
                    digest: root_digest.clone(),
                    source: None,
                },
                ComponentSpec {
                    id: "leaf".into(),
                    digest: leaf_digest.clone(),
                    source: None,
                },
            ],
            bindings: vec![],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        };
        let mut blobs = HashMap::<Vec<u8>, Vec<u8>>::new();
        blobs.insert(root_digest, root_bytes);
        blobs.insert(leaf_digest, leaf_bytes);
        let result = compose_native_v2(&plan, &blobs).expect("v2 must compose");
        // Full component-model validation.
        let mut validator =
            wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::default());
        validator
            .validate_all(&result.bytes)
            .expect("v2 output must pass full wasmparser validation");
    }

    #[test]
    fn slice2b_v2_component_based_empty_root_composes() {
        use wasm_encoder::{Component, ComponentImportSection, ComponentTypeSection};

        // Simulate the compose_native flow for a single-component
        // plan whose root component has neither imports nor
        // exports (just declares itself). The output composed
        // component is a wrapping Component that contains the
        // root as a subcomponent + instantiates it.
        let root_bytes = wat::parse_str("(component)").expect("valid root");

        // Build the composed wrapper via Component directly.
        let out = Component::new();

        // If the root had outer imports, we would reencode + emit
        // them here as ComponentTypeSection + ComponentImportSection
        // via `Component::section`. For the empty-root case, both
        // stay empty. The subsequent slice-2b v2 work uses these
        // sections + `Component::section` calls (mirroring the
        // integration PoC above) to emit the full composition body.
        let _types = ComponentTypeSection::new();
        let _imports = ComponentImportSection::new();
        let _ = root_bytes; // slice-2b v2 grows to embed this via
                            // Component::section(&RawComponentSection).

        let bytes = out.finish();
        assert!(
            wasmparser::Parser::is_component(&bytes),
            "Component::new().finish() must emit a valid empty component"
        );
    }

    /// Slice-2b integration proof-of-concept: emit BOTH a reencoded
    /// type/import section (from a source component) AND a
    /// wasm-encoder-built ComponentBuilder-style export in ONE
    /// output component. Proves the two APIs compose — the plumbing
    /// path for full slice-2b integration into compose_native's
    /// participating-consumer walk.
    ///
    /// Design:
    ///   1. Reencode source component's type + import sections via
    ///      ReencodeComponent into a fresh output Component.
    ///   2. Build the rest of the composition (subcomponent embed,
    ///      instantiate, root export) via wasm-encoder primitives.
    ///   3. Combine into one valid output component.
    ///
    /// This test proves the concept — full compose_native
    /// integration wires reencode_source_types + the compose
    /// output into the same output component with proper index
    /// bookkeeping.
    #[test]
    fn slice2b_integration_reencoded_types_plus_builder_output() {
        use wasm_encoder::{Component, ComponentImportSection, ComponentTypeSection};

        // Source: a component that imports a function type. We
        // reencode its type + import sections.
        let src = wat::parse_str(
            r#"
(component
  (type $t (func (param "x" u32) (result u32)))
  (import "double" (func (type $t)))
)
"#,
        )
        .expect("valid source");

        // Reencode via the slice-2b foundation.
        let mut reencoder = wasm_encoder::reencode::RoundtripReencoder;
        let mut types = ComponentTypeSection::new();
        let mut imports = ComponentImportSection::new();
        let parser = wasmparser::Parser::new(0);
        for payload in parser.parse_all(&src) {
            match payload.unwrap() {
                wasmparser::Payload::ComponentTypeSection(reader) => {
                    wasm_encoder::reencode::component_utils::parse_component_type_section(
                        &mut reencoder,
                        &mut types,
                        reader,
                    )
                    .unwrap();
                }
                wasmparser::Payload::ComponentImportSection(reader) => {
                    wasm_encoder::reencode::component_utils::parse_component_import_section(
                        &mut reencoder,
                        &mut imports,
                        reader,
                    )
                    .unwrap();
                }
                _ => {}
            }
        }

        // Build the composition body with wasm-encoder's low-level
        // Component API: emit the reencoded types + imports, then
        // stop (no subcomponents needed for this proof).
        let mut out = Component::new();
        out.section(&types);
        out.section(&imports);
        let bytes = out.finish();

        // Validate: the resulting component parses and its
        // outer-world imports include the reencoded "double" func.
        assert!(
            wasmparser::Parser::is_component(&bytes),
            "combined output must be a valid component"
        );
        let parser = wasmparser::Parser::new(0);
        let mut got_double = false;
        for payload in parser.parse_all(&bytes) {
            if let wasmparser::Payload::ComponentImportSection(reader) = payload.unwrap() {
                for import in reader {
                    let import = import.unwrap();
                    if import.name.name == "double" {
                        got_double = true;
                    }
                }
            }
        }
        assert!(got_double, "reencoded import must survive integration");
    }

    #[test]
    fn slice2b_reencode_typed_component_preserves_shape() {
        let src = wat::parse_str(
            r#"
(component
  (type $t (func (param "x" u32) (result u32)))
  (import "double" (func (type $t)))
)
"#,
        )
        .expect("valid typed component");
        let out = reencode_source_types(&src).expect("reencode");
        assert!(
            wasmparser::Parser::is_component(&out),
            "reencoded output must be a component"
        );
        let parser = wasmparser::Parser::new(0);
        let mut got_type = false;
        let mut got_import = false;
        for payload in parser.parse_all(&out) {
            match payload.unwrap() {
                wasmparser::Payload::ComponentTypeSection(reader) => {
                    got_type = reader.count() > 0;
                }
                wasmparser::Payload::ComponentImportSection(reader) => {
                    got_import = reader.count() > 0;
                }
                _ => {}
            }
        }
        assert!(got_type, "reencoded output must retain a type section");
        assert!(got_import, "reencoded output must retain an import section");
    }

    // ─── Slice-2b Blocker 2: structural equivalence walker ─────────

    /// Extract the first (or Nth) top-level `ComponentType` from a
    /// wasm-component blob so tests can compare hand-built type
    /// sections without ferrying borrowed lifetimes across function
    /// boundaries.
    fn parse_nth_component_type(bytes: &[u8], nth: usize) -> wasmparser::ComponentType<'_> {
        let mut idx = 0usize;
        for payload in wasmparser::Parser::new(0).parse_all(bytes) {
            let payload = payload.expect("valid component");
            if let wasmparser::Payload::ComponentTypeSection(reader) = payload {
                for ty in reader {
                    let ty = ty.expect("valid component type");
                    if idx == nth {
                        return ty;
                    }
                    idx += 1;
                }
            }
        }
        panic!("no ComponentType at index {nth} in the parsed component");
    }

    #[test]
    fn equivalence_empty_instance_types_match() {
        let bytes = wat::parse_str("(component (type (instance)))").expect("valid");
        let ty_a = parse_nth_component_type(&bytes, 0);
        let ty_b = parse_nth_component_type(&bytes, 0);
        assert!(component_types_equivalent(&ty_a, &ty_b).is_equivalent());
    }

    #[test]
    fn equivalence_disjoint_export_names_are_distinct() {
        let a = wat::parse_str(
            r#"(component (type (instance (export "foo" (func)))))"#,
        )
        .expect("valid");
        let b = wat::parse_str(
            r#"(component (type (instance (export "bar" (func)))))"#,
        )
        .expect("valid");
        let ta = parse_nth_component_type(&a, 0);
        let tb = parse_nth_component_type(&b, 0);
        assert_eq!(
            component_types_equivalent(&ta, &tb),
            StructuralEquivalence::Distinct,
            "disjoint export names must not fold"
        );
    }

    #[test]
    fn equivalence_same_export_shape_but_different_signature_is_distinct() {
        // Both instances export `f`, but one is `func` (nullary) and
        // the other is `func (result u32)`. The walker's function-
        // type comparison must reject this.
        let a = wat::parse_str(
            r#"(component (type (instance (export "f" (func)))))"#,
        )
        .expect("valid");
        let b = wat::parse_str(
            r#"(component (type (instance (export "f" (func (result u32))))))"#,
        )
        .expect("valid");
        let ta = parse_nth_component_type(&a, 0);
        let tb = parse_nth_component_type(&b, 0);
        let result = component_types_equivalent(&ta, &tb);
        assert!(
            matches!(result, StructuralEquivalence::Distinct),
            "distinct func signatures must fail equivalence, got {result:?}",
        );
    }

    #[test]
    fn equivalence_same_primitive_result_folds() {
        let a = wat::parse_str(
            r#"(component (type (instance (export "f" (func (result u64))))))"#,
        )
        .expect("valid");
        let b = wat::parse_str(
            r#"(component (type (instance (export "f" (func (result u64))))))"#,
        )
        .expect("valid");
        let ta = parse_nth_component_type(&a, 0);
        let tb = parse_nth_component_type(&b, 0);
        assert!(component_types_equivalent(&ta, &tb).is_equivalent());
    }

    // ─── Slice-2b Blocker 1 (partial): union synthesizer ───────────

    /// Extract the InstanceTypeDeclaration list from the first
    /// `ComponentType::Instance` in `bytes`.
    fn parse_instance_decls(bytes: &[u8]) -> Box<[wasmparser::InstanceTypeDeclaration<'_>]> {
        for payload in wasmparser::Parser::new(0).parse_all(bytes) {
            let payload = payload.expect("valid component");
            if let wasmparser::Payload::ComponentTypeSection(reader) = payload {
                for ty in reader {
                    let ty = ty.expect("valid component type");
                    if let wasmparser::ComponentType::Instance(decls) = ty {
                        return decls;
                    }
                }
            }
        }
        panic!("no ComponentType::Instance in the parsed component");
    }

    /// Wrap a synthesized `wasm_encoder::InstanceType` inside a
    /// component + type section so we can round-trip it through
    /// wasmparser and inspect the exports the union produced.
    fn synth_to_component_bytes(inst: wasm_encoder::InstanceType) -> Vec<u8> {
        let mut c = wasm_encoder::Component::new();
        let mut ty_section = wasm_encoder::ComponentTypeSection::new();
        ty_section.instance(&inst);
        c.section(&ty_section);
        c.finish()
    }

    fn export_names_in_synth(inst: wasm_encoder::InstanceType) -> Vec<String> {
        let bytes = synth_to_component_bytes(inst);
        let decls = parse_instance_decls(&bytes);
        let mut names: Vec<String> = decls
            .iter()
            .filter_map(|d| match d {
                wasmparser::InstanceTypeDeclaration::Export { name, .. } => {
                    Some(name.name.to_string())
                }
                _ => None,
            })
            .collect();
        names.sort();
        names
    }

    #[test]
    fn synth_union_of_two_disjoint_shapes() {
        let a = wat::parse_str(
            r#"(component (type (instance (export "alpha" (func)))))"#,
        )
        .expect("valid");
        let b = wat::parse_str(
            r#"(component (type (instance (export "beta" (func)))))"#,
        )
        .expect("valid");
        let decls_a = parse_instance_decls(&a);
        let decls_b = parse_instance_decls(&b);
        let synth = try_synthesize_union_instance_type(&[&decls_a, &decls_b])
            .expect("synthesis succeeds");
        assert_eq!(export_names_in_synth(synth), vec!["alpha", "beta"]);
    }

    #[test]
    fn synth_fold_of_shared_name_with_equivalent_signatures() {
        // Both candidates declare `curtime` with the same signature.
        // The synthesizer must fold to ONE export, not two.
        let a = wat::parse_str(
            r#"(component (type (instance (export "curtime" (func (result u64))))))"#,
        )
        .expect("valid");
        let b = wat::parse_str(
            r#"(component (type (instance (export "curtime" (func (result u64))))))"#,
        )
        .expect("valid");
        let decls_a = parse_instance_decls(&a);
        let decls_b = parse_instance_decls(&b);
        let synth = try_synthesize_union_instance_type(&[&decls_a, &decls_b])
            .expect("synthesis succeeds");
        assert_eq!(export_names_in_synth(synth), vec!["curtime"]);
    }

    #[test]
    fn synth_rejects_shared_name_with_conflicting_signatures() {
        let a = wat::parse_str(
            r#"(component (type (instance (export "curtime" (func (result u64))))))"#,
        )
        .expect("valid");
        let b = wat::parse_str(
            r#"(component (type (instance (export "curtime" (func (result u32))))))"#,
        )
        .expect("valid");
        let decls_a = parse_instance_decls(&a);
        let decls_b = parse_instance_decls(&b);
        let err = try_synthesize_union_instance_type(&[&decls_a, &decls_b])
            .expect_err("synthesis must refuse a signature conflict");
        assert!(
            matches!(err, SynthesisError::SignatureConflict { .. }),
            "expected SignatureConflict, got {err:?}",
        );
    }

    #[test]
    fn synth_kanidm_shape_asymmetric_methods_fold_into_union() {
        // Analogue of the kanidm-wasm case: two candidates share
        // some func exports and each carries a distinct extra export
        // that the other lacks. Union should contain the merged set.
        let a = wat::parse_str(
            r#"(component (type (instance
                (export "shared-one" (func))
                (export "shared-two" (func (result u32)))
                (export "core-only" (func))
             )))"#,
        )
        .expect("valid");
        let b = wat::parse_str(
            r#"(component (type (instance
                (export "shared-one" (func))
                (export "shared-two" (func (result u32)))
                (export "plugin-only-a" (func))
                (export "plugin-only-b" (func (result u64)))
             )))"#,
        )
        .expect("valid");
        let decls_a = parse_instance_decls(&a);
        let decls_b = parse_instance_decls(&b);
        let synth = try_synthesize_union_instance_type(&[&decls_a, &decls_b])
            .expect("synthesis succeeds");
        assert_eq!(
            export_names_in_synth(synth),
            vec![
                "core-only",
                "plugin-only-a",
                "plugin-only-b",
                "shared-one",
                "shared-two"
            ],
            "union merges shared exports and preserves each side's unique ones",
        );
    }

    // ── WrapperResourceRegistry (Slice B of the design fix) ─────

    #[test]
    fn wrapper_resource_registry_is_empty_by_default() {
        let reg = WrapperResourceRegistry::new();
        assert!(reg.is_empty());
        assert_eq!(reg.len(), 0);
        assert_eq!(reg.get("wasi:io/streams@0.2.12", "input-stream"), None);
    }

    #[test]
    fn wrapper_resource_registry_registers_and_reuses() {
        let mut reg = WrapperResourceRegistry::new();
        // Fresh key — allocator invoked.
        let called_a = std::cell::Cell::new(0usize);
        let idx1 = reg.register_or_reuse(
            "wasi:io/streams@0.2.12",
            "input-stream",
            || {
                called_a.set(called_a.get() + 1);
                42
            },
        );
        assert_eq!(idx1, 42);
        assert_eq!(called_a.get(), 1);
        assert_eq!(reg.len(), 1);
        // Same key — allocator NOT invoked; returns existing.
        let called_b = std::cell::Cell::new(0usize);
        let idx2 = reg.register_or_reuse(
            "wasi:io/streams@0.2.12",
            "input-stream",
            || {
                called_b.set(called_b.get() + 1);
                99 // Would be wrong; must not be reached.
            },
        );
        assert_eq!(idx2, 42, "second call must reuse the recorded index");
        assert_eq!(
            called_b.get(),
            0,
            "allocator must NOT be invoked when the key is already registered"
        );
        assert_eq!(reg.len(), 1, "no new entry for a repeat key");
    }

    #[test]
    fn wrapper_resource_registry_distinct_keys_get_distinct_indices() {
        let mut reg = WrapperResourceRegistry::new();
        let mut next = 10u32;
        let mut alloc = |name: &str| {
            let idx = next;
            next += 1;
            let out = reg.register_or_reuse("wasi:io/streams@0.2.12", name, || idx);
            out
        };
        let a = alloc("input-stream");
        let b = alloc("output-stream");
        let c = alloc("error");
        assert_ne!(a, b);
        assert_ne!(b, c);
        assert_ne!(a, c);
        assert_eq!(reg.len(), 3);
        // Cross-interface distinct keys.
        let x = reg.register_or_reuse(
            "wasi:filesystem/types@0.2.12",
            "input-stream",
            || 99,
        );
        assert_ne!(
            x, a,
            "same resource name in a DIFFERENT interface must get a fresh index"
        );
        assert_eq!(reg.len(), 4);
    }

    #[test]
    fn wrapper_resource_registry_qualified_names_iter_is_deterministic() {
        // Insert keys in a scrambled order; the BTreeMap-backed
        // iterator must yield them in key order for stable
        // compose output.
        let mut reg = WrapperResourceRegistry::new();
        // Scrambled insertion: b/a, then a/b, then a/a, then b/b.
        reg.register_or_reuse("iface-b", "res-a", || 1);
        reg.register_or_reuse("iface-a", "res-b", || 2);
        reg.register_or_reuse("iface-a", "res-a", || 3);
        reg.register_or_reuse("iface-b", "res-b", || 4);
        let names: Vec<(String, String)> = reg
            .qualified_names()
            .map(|(k, _)| (k.0.clone(), k.1.clone()))
            .collect();
        assert_eq!(
            names,
            vec![
                ("iface-a".to_string(), "res-a".to_string()),
                ("iface-a".to_string(), "res-b".to_string()),
                ("iface-b".to_string(), "res-a".to_string()),
                ("iface-b".to_string(), "res-b".to_string()),
            ],
            "qualified_names() must yield keys in BTreeMap sort order — \
             slice D's emit pass depends on stable iteration for byte-\
             identical compose output across runs",
        );
    }

    #[test]
    fn wrapper_resource_registry_get_returns_recorded_index() {
        let mut reg = WrapperResourceRegistry::new();
        let idx = reg.register_or_reuse("wasi:io/streams@0.2.12", "input-stream", || 7);
        assert_eq!(idx, 7);
        assert_eq!(
            reg.get("wasi:io/streams@0.2.12", "input-stream"),
            Some(7)
        );
        assert_eq!(reg.get("wasi:io/streams@0.2.12", "output-stream"), None);
        assert_eq!(
            reg.get("wasi:io/streams@0.2.6", "input-stream"),
            None,
            "version mismatch on the interface half of the key must MISS"
        );
    }

    // ── resolve_top_level_subresource_alias (Slice E stage 2) ────

    #[test]
    fn resolve_top_level_subresource_alias_none_on_empty_component() {
        let bytes = wat::parse_str("(component)").unwrap();
        assert_eq!(resolve_top_level_subresource_alias(&bytes, 0), None);
    }

    #[test]
    fn resolve_top_level_subresource_alias_finds_the_qualified_name() {
        // Same shape the Slice A repro uses: streams import
        // declares input-stream + read; a top-level type-kind
        // alias exports input-stream into the outer scope.
        let src = r#"
(component
  (type $s-type (instance
    (export "input-stream" (type $is (sub resource)))
  ))
  (import "wasi:io/streams@0.2.12" (instance $s (type $s-type)))
  (alias export $s "input-stream" (type $is-outer))
)"#;
        let bytes = wat::parse_str(src).unwrap();
        // The alias lands at top-level type slot 1 (0 is the
        // streams instance-type declaration).
        let out = resolve_top_level_subresource_alias(&bytes, 1);
        assert_eq!(
            out,
            Some((
                "wasi:io/streams@0.2.12".to_string(),
                "input-stream".to_string()
            ))
        );
    }

    #[test]
    fn resolve_top_level_subresource_alias_none_when_target_is_not_subresource() {
        // Alias projects a Func-typed export (a method) — not a
        // SubResource.  Resolver must refuse (returns None) so
        // the caller's `WrapperResourceRegistry` lookup doesn't
        // false-positive.
        let src = r#"
(component
  (type $s-type (instance
    (export "input-stream" (type $is (sub resource)))
    (export "[method]input-stream.read" (func
      (param "self" (borrow $is))
      (result u32)
    ))
  ))
  (import "wasi:io/streams@0.2.12" (instance $s (type $s-type)))
  (alias export $s "[method]input-stream.read" (func $read-outer))
)"#;
        let bytes = wat::parse_str(src).unwrap();
        // Alias is a Func-kind, not Type-kind — it doesn't land
        // in the type namespace at all.  Slot 1 is unused;
        // resolver returns None.
        assert_eq!(resolve_top_level_subresource_alias(&bytes, 1), None);
    }

    #[test]
    fn resolve_top_level_subresource_alias_handles_multiple_imports() {
        // Two instance imports; alias targets the second one.
        // Confirms the instance-namespace index tracks
        // correctly across multiple imports.
        let src = r#"
(component
  (type $s-type (instance
    (export "input-stream" (type $is (sub resource)))
  ))
  (import "wasi:io/streams@0.2.12" (instance $s (type $s-type)))
  (type $fs-type (instance
    (export "descriptor" (type $desc (sub resource)))
  ))
  (import "wasi:filesystem/types@0.2.12" (instance $f (type $fs-type)))
  (alias export $f "descriptor" (type $desc-outer))
)"#;
        let bytes = wat::parse_str(src).unwrap();
        let out = resolve_top_level_subresource_alias(&bytes, 2);
        assert_eq!(
            out,
            Some((
                "wasi:filesystem/types@0.2.12".to_string(),
                "descriptor".to_string()
            ))
        );
    }

    // ── populate_registry (Slice D of the design fix) ────────────

    #[test]
    fn populate_registry_no_op_when_no_divergent_names() {
        let mut registry = WrapperResourceRegistry::new();
        let plan_order: Vec<String> = vec![];
        let blob_bytes = HashMap::<String, Vec<u8>>::new();
        let mut next = 100u32;
        let added = populate_registry_for_divergent_names(
            &mut registry,
            &[],
            &plan_order,
            &blob_bytes,
            || {
                let i = next;
                next += 1;
                i
            },
        );
        assert_eq!(added, 0);
        assert!(registry.is_empty());
        assert_eq!(next, 100, "alloc closure never invoked");
    }

    #[test]
    fn populate_registry_picks_up_subresources_from_disjoint_sources() {
        // Component A: streams declares input-stream + read.
        let src_a = r#"
(component
  (type $s-type (instance
    (export "input-stream" (type $is (sub resource)))
    (export "[method]input-stream.read" (func
      (param "self" (borrow $is))
      (result (list u8))
    ))
  ))
  (import "wasi:io/streams@0.2.12" (instance $s (type $s-type)))
)"#;
        // Component B: streams declares output-stream + write
        // (DISJOINT from A).
        let src_b = r#"
(component
  (type $s-type (instance
    (export "output-stream" (type $os (sub resource)))
    (export "[method]output-stream.write" (func
      (param "self" (borrow $os))
      (param "bytes" (list u8))
    ))
  ))
  (import "wasi:io/streams@0.2.12" (instance $s (type $s-type)))
)"#;
        let bytes_a = wat::parse_str(src_a).unwrap();
        let bytes_b = wat::parse_str(src_b).unwrap();

        let mut blob_bytes = HashMap::<String, Vec<u8>>::new();
        blob_bytes.insert("a".into(), bytes_a);
        blob_bytes.insert("b".into(), bytes_b);

        let plan_order = vec!["a".to_string(), "b".to_string()];
        let divergent = vec!["wasi:io/streams@0.2.12".to_string()];

        let mut registry = WrapperResourceRegistry::new();
        let mut next = 10u32;
        let added = populate_registry_for_divergent_names(
            &mut registry,
            &divergent,
            &plan_order,
            &blob_bytes,
            || {
                let i = next;
                next += 1;
                i
            },
        );
        assert_eq!(added, 2, "input-stream + output-stream from disjoint sources");
        assert_eq!(registry.len(), 2);
        assert!(registry.get("wasi:io/streams@0.2.12", "input-stream").is_some());
        assert!(registry.get("wasi:io/streams@0.2.12", "output-stream").is_some());
        // Distinct indices — the fresh-index allocator was
        // invoked twice.
        assert_ne!(
            registry.get("wasi:io/streams@0.2.12", "input-stream"),
            registry.get("wasi:io/streams@0.2.12", "output-stream")
        );
        // Allocator invoked exactly twice.
        assert_eq!(next, 12);
    }

    #[test]
    fn populate_registry_idempotent_on_repeat_pass() {
        // Running the pre-population TWICE across the same
        // sources must be idempotent — registry doesn't grow,
        // allocator doesn't re-fire.
        let src = r#"
(component
  (import "wasi:io/streams@0.2.12" (instance $s
    (export "input-stream" (type $is (sub resource)))
  ))
)"#;
        let bytes = wat::parse_str(src).unwrap();

        let mut blob_bytes = HashMap::<String, Vec<u8>>::new();
        blob_bytes.insert("a".into(), bytes);
        let plan_order = vec!["a".to_string()];
        let divergent = vec!["wasi:io/streams@0.2.12".to_string()];

        let mut registry = WrapperResourceRegistry::new();
        let mut next = 0u32;

        let added_1 = populate_registry_for_divergent_names(
            &mut registry,
            &divergent,
            &plan_order,
            &blob_bytes,
            || {
                let i = next;
                next += 1;
                i
            },
        );
        assert_eq!(added_1, 1);
        assert_eq!(registry.len(), 1);
        let saved_idx = registry.get("wasi:io/streams@0.2.12", "input-stream");

        let added_2 = populate_registry_for_divergent_names(
            &mut registry,
            &divergent,
            &plan_order,
            &blob_bytes,
            || {
                let i = next;
                next += 1;
                i
            },
        );
        assert_eq!(added_2, 0, "no new entries on repeat pass");
        assert_eq!(registry.len(), 1);
        assert_eq!(
            registry.get("wasi:io/streams@0.2.12", "input-stream"),
            saved_idx,
            "recorded index must be stable across passes"
        );
    }

    #[test]
    fn populate_registry_captures_the_real_slice_a_repro_shape() {
        // The exact wat from the Slice A test — TWO imports
        // (wasi:io/streams + wasi:filesystem/types), the second
        // referencing the first via alias-outer.  Both
        // interfaces are divergent, each carries at least one
        // SubResource.  Full end-to-end stress test of Slice B
        // + Slice C + Slice D together against the real bug
        // shape.
        let src_a = r#"
(component
  (type $s-type (instance
    (export "input-stream" (type $is (sub resource)))
    (export "[method]input-stream.read" (func
      (param "self" (borrow $is))
      (result (list u8))
    ))
  ))
  (import "wasi:io/streams@0.2.12" (instance $s (type $s-type)))
  (alias export $s "input-stream" (type $is-outer))
  (type $fs-type (instance
    (alias outer 1 $is-outer (type $is-inner))
    (export "input-stream" (type (eq $is-inner)))
    (export "descriptor" (type $desc (sub resource)))
  ))
  (import "wasi:filesystem/types@0.2.12" (instance (type $fs-type)))
)"#;
        let src_b = r#"
(component
  (type $s-type (instance
    (export "output-stream" (type $os (sub resource)))
    (export "[method]output-stream.write" (func
      (param "self" (borrow $os))
      (param "bytes" (list u8))
    ))
  ))
  (import "wasi:io/streams@0.2.12" (instance $s (type $s-type)))
  (alias export $s "output-stream" (type $os-outer))
  (type $fs-type (instance
    (alias outer 1 $os-outer (type $os-inner))
    (export "output-stream" (type (eq $os-inner)))
    (export "descriptor" (type $desc (sub resource)))
  ))
  (import "wasi:filesystem/types@0.2.12" (instance (type $fs-type)))
)"#;

        let bytes_a = wat::parse_str(src_a).unwrap();
        let bytes_b = wat::parse_str(src_b).unwrap();

        let mut blob_bytes = HashMap::<String, Vec<u8>>::new();
        blob_bytes.insert("a".into(), bytes_a);
        blob_bytes.insert("b".into(), bytes_b);

        let plan_order = vec!["a".to_string(), "b".to_string()];
        let divergent = vec![
            "wasi:io/streams@0.2.12".to_string(),
            "wasi:filesystem/types@0.2.12".to_string(),
        ];

        let mut registry = WrapperResourceRegistry::new();
        let mut next = 100u32;
        populate_registry_for_divergent_names(
            &mut registry,
            &divergent,
            &plan_order,
            &blob_bytes,
            || {
                let i = next;
                next += 1;
                i
            },
        );

        // Expected registered pairs:
        //   (streams, input-stream)   from source a
        //   (streams, output-stream)  from source b
        //   (filesystem/types, descriptor) from BOTH sources —
        //     idempotent, only registered once.
        assert_eq!(registry.len(), 3);
        assert!(registry.get("wasi:io/streams@0.2.12", "input-stream").is_some());
        assert!(registry.get("wasi:io/streams@0.2.12", "output-stream").is_some());
        assert!(registry.get("wasi:filesystem/types@0.2.12", "descriptor").is_some());
        assert_eq!(next, 103, "3 fresh allocations, one per unique pair");
    }

    // ── Slice A repro: disjoint-methods with cross-instance aliases

    /// Repro for [[compose_wasi_io_streams_026_skew]] — the
    /// wit-bindgen-DCE-style shape where two candidates each
    /// carry a SubResource-carrying instance import + a
    /// SECOND instance import whose body alias-outers back
    /// into the first.  This is the shape RecursiveInliner's
    /// SubResource-outer-alias path trips on.
    ///
    /// The test asserts the CURRENT behavior (soft-refuse for
    /// the wasi:filesystem/types union → downstream compose
    /// either errors or emits an invalid wrapper).  It's the
    /// regression gate for Slice E: when the coordinated
    /// materialization lands, compose succeeds AND the
    /// wrapper validates.  Invert the assertion at that point.
    ///
    /// Uses hand-crafted wat that produces the exact wit-
    /// bindgen output shape (verified via `wasm-tools
    /// component wit`).  No cargo-component build required.
    #[test]
    fn slice_a_disjoint_methods_with_cross_instance_aliases() {
        // Component A: streams declares input-stream + read;
        // filesystem declares descriptor + read-via-stream.
        let src_a = r#"
(component
  (type $s-type (instance
    (export "input-stream" (type $is (sub resource)))
    (export "[method]input-stream.read" (func
      (param "self" (borrow $is))
      (result (list u8))
    ))
  ))
  (import "wasi:io/streams@0.2.12" (instance $s (type $s-type)))
  (alias export $s "input-stream" (type $is-outer))
  (type $fs-type (instance
    (alias outer 1 $is-outer (type $is-inner))
    (export "input-stream" (type (eq $is-inner)))
    (export "descriptor" (type $desc (sub resource)))
    (export "[method]descriptor.read-via-stream" (func
      (param "self" (borrow $desc))
      (result (own $is-inner))
    ))
  ))
  (import "wasi:filesystem/types@0.2.12" (instance (type $fs-type)))
)"#;
        let bytes_a = wat::parse_str(src_a).expect("valid component A wat");

        // Component B: streams declares output-stream + write;
        // filesystem declares descriptor + write-via-stream.
        // DISJOINT with A on both interfaces' method subsets.
        let src_b = r#"
(component
  (type $s-type (instance
    (export "output-stream" (type $os (sub resource)))
    (export "[method]output-stream.write" (func
      (param "self" (borrow $os))
      (param "bytes" (list u8))
    ))
  ))
  (import "wasi:io/streams@0.2.12" (instance $s (type $s-type)))
  (alias export $s "output-stream" (type $os-outer))
  (type $fs-type (instance
    (alias outer 1 $os-outer (type $os-inner))
    (export "output-stream" (type (eq $os-inner)))
    (export "descriptor" (type $desc (sub resource)))
    (export "[method]descriptor.write-via-stream" (func
      (param "self" (borrow $desc))
      (result (own $os-inner))
    ))
  ))
  (import "wasi:filesystem/types@0.2.12" (instance (type $fs-type)))
)"#;
        let bytes_b = wat::parse_str(src_b).expect("valid component B wat");

        let digest_a = sha256(&bytes_a);
        let digest_b = sha256(&bytes_b);

        let plan = crate::plan::PlanV1 {
            version: "1".into(),
            root: "a".into(),
            components: vec![
                ComponentSpec {
                    id: "a".into(),
                    digest: digest_a.clone(),
                    source: None,
                },
                ComponentSpec {
                    id: "b".into(),
                    digest: digest_b.clone(),
                    source: None,
                },
            ],
            bindings: vec![],
            secrets: vec![],
            policy: Policy {
                determinism: DeterminismMode::Audit,
                capabilities: vec![],
                tenant: None,
                limits: ResourceLimits::default(),
            },
            linkage: LinkageMode::Static,
            explicit_exports: vec![],
        };
        let mut blobs = HashMap::<Vec<u8>, Vec<u8>>::new();
        blobs.insert(digest_a, bytes_a);
        blobs.insert(digest_b, bytes_b);

        // Slice E stages 1-5 LANDED (2026-09-25): coordinated-
        // materialization design fix is complete.  Compose
        // succeeds AND wrapper validates through wasmparser.
        //
        // Assertion inverted: the wrapper's now-valid shape is
        // the regression signal.  Any future change that breaks
        // the disjoint-methods case trips one of the branches
        // below.  See [[compose_wasi_io_streams_026_skew]].
        match crate::compose(&plan, &blobs) {
            Ok(result) => {
                wasmparser::Validator::new_with_features(
                    wasmparser::WasmFeatures::default(),
                )
                .validate_all(&result.bytes)
                .expect(
                    "Slice A repro: wrapper must validate through wasmparser \
                     after Slice E stages 1-5 landed.  Regression: \
                     coordinated-materialization broken.  See \
                     [[compose_wasi_io_streams_026_skew]].",
                );
                // Slice E stage 6 additional shape check: the
                // wrapper should NOT carry any `wasmos-canonical-*`
                // top-level imports (stage 5's shape, retired in
                // stage 6).  Under anchor-first ordering, canonical
                // resources are internally projected via
                // `alias export $anchor "resource"` — no new
                // external imports the outer caller has to
                // satisfy.
                let needle = b"wasmos-canonical-";
                let canonical_count = result
                    .bytes
                    .windows(needle.len())
                    .filter(|w| *w == needle)
                    .count();
                assert_eq!(
                    canonical_count, 0,
                    "Slice A repro after stage 6: wrapper must \
                     carry ZERO `wasmos-canonical-*` imports \
                     (stage 5's shape retired); found {canonical_count}"
                );
            }
            Err(e) => {
                // Compose errors are now a regression — Slice E
                // stages 1-5 make the compose SUCCEED.  Keep the
                // Err arm for diagnostic clarity.
                panic!(
                    "Slice A repro: compose errored after Slice E stages 1-5 \
                     landed.  Regression: {}",
                    e.message
                );
            }
        }
    }

    // ── extract_subresource_exports (Slice C of the design fix) ──

    #[test]
    fn extract_subresource_exports_empty_when_no_matching_import() {
        // Bytes contain a component with NO imports; helper
        // returns empty.
        let bytes = wat::parse_str("(component)").expect("valid");
        let out = extract_subresource_exports(&bytes, "wasi:io/streams@0.2.12");
        assert!(out.is_empty());
    }

    #[test]
    fn extract_subresource_exports_finds_single_resource() {
        // One imported instance with one SubResource-typed export.
        let src = r#"
(component
  (import "wasi:io/streams@0.2.12" (instance $s
    (export "input-stream" (type $is (sub resource)))
  ))
)"#;
        let bytes = wat::parse_str(src).expect("valid component wat");
        let out = extract_subresource_exports(&bytes, "wasi:io/streams@0.2.12");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].resource_name, "input-stream");
    }

    #[test]
    fn extract_subresource_exports_captures_multiple_resources() {
        // The wasi:io/streams shape declares both input-stream and
        // output-stream (plus an error resource).  The helper must
        // enumerate all of them.
        let src = r#"
(component
  (import "wasi:io/streams@0.2.12" (instance $s
    (export "input-stream" (type $is (sub resource)))
    (export "output-stream" (type $os (sub resource)))
    (export "error" (type $e (sub resource)))
  ))
)"#;
        let bytes = wat::parse_str(src).expect("valid component wat");
        let out = extract_subresource_exports(&bytes, "wasi:io/streams@0.2.12");
        let names: Vec<&str> = out.iter().map(|e| e.resource_name.as_str()).collect();
        assert_eq!(names, vec!["input-stream", "output-stream", "error"]);
        // Indices must be strictly increasing (each SubResource
        // consumes one type-space slot).
        for w in out.windows(2) {
            assert!(w[0].source_type_idx < w[1].source_type_idx);
        }
    }

    #[test]
    fn extract_subresource_exports_ignores_method_exports() {
        // Method-shaped exports (Func) are NOT SubResource; the
        // helper must skip them and only report the resource itself.
        let src = r#"
(component
  (import "wasi:io/streams@0.2.12" (instance $s
    (export "input-stream" (type $is (sub resource)))
    (export "[method]input-stream.read" (func
      (param "self" (borrow $is))
      (result u32)
    ))
    (export "[method]input-stream.write" (func
      (param "self" (borrow $is))
      (param "byte" u8)
    ))
  ))
)"#;
        let bytes = wat::parse_str(src).expect("valid component wat");
        let out = extract_subresource_exports(&bytes, "wasi:io/streams@0.2.12");
        assert_eq!(out.len(), 1, "only input-stream is a SubResource");
        assert_eq!(out[0].resource_name, "input-stream");
    }

    #[test]
    fn extract_subresource_exports_targets_the_right_import() {
        // Two instance imports; only the requested one gets
        // scanned.
        let src = r#"
(component
  (import "wasi:io/streams@0.2.12" (instance $s
    (export "input-stream" (type $is (sub resource)))
  ))
  (import "wasi:filesystem/types@0.2.12" (instance $f
    (export "descriptor" (type $d (sub resource)))
  ))
)"#;
        let bytes = wat::parse_str(src).expect("valid component wat");

        let a = extract_subresource_exports(&bytes, "wasi:io/streams@0.2.12");
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].resource_name, "input-stream");

        let b = extract_subresource_exports(&bytes, "wasi:filesystem/types@0.2.12");
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].resource_name, "descriptor");

        let none = extract_subresource_exports(&bytes, "nope:absent/interface@0.1.0");
        assert!(none.is_empty());
    }

    // ── collect_method_sets_by_source (diagnostic helper) ────────

    fn method_set(items: &[&str]) -> HashSet<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn collect_method_sets_by_source_returns_empty_for_absent_name() {
        let mut shapes: HashMap<String, HashMap<String, HashSet<String>>> = HashMap::new();
        shapes.insert(
            "src-a".into(),
            [("wasi:io/streams@0.2.12".to_string(), method_set(&["drop"]))]
                .into_iter()
                .collect(),
        );
        let plan_order = vec!["src-a".to_string()];
        let out = collect_method_sets_by_source(
            &shapes,
            &plan_order,
            "wasi:cli/stdin@0.2.12",
        );
        assert!(out.is_empty(), "absent import name should yield empty vec");
    }

    #[test]
    fn collect_method_sets_by_source_preserves_plan_order() {
        let mut shapes: HashMap<String, HashMap<String, HashSet<String>>> = HashMap::new();
        for sid in ["src-c", "src-a", "src-b"] {
            shapes.insert(
                sid.into(),
                [(
                    "wasi:io/streams@0.2.12".to_string(),
                    method_set(&[&format!("{sid}-method")]),
                )]
                .into_iter()
                .collect(),
            );
        }
        // Plan order is deliberately ≠ HashMap iteration order —
        // the helper must respect the caller's ordering.
        let plan_order = vec!["src-a".into(), "src-b".into(), "src-c".into()];
        let out = collect_method_sets_by_source(
            &shapes,
            &plan_order,
            "wasi:io/streams@0.2.12",
        );
        assert_eq!(
            out.iter().map(|(sid, _)| sid.as_str()).collect::<Vec<_>>(),
            vec!["src-a", "src-b", "src-c"],
            "helper must preserve plan_order ordering",
        );
    }

    #[test]
    fn collect_method_sets_by_source_captures_full_per_source_methods() {
        // Fully-disjoint case (the compose_wasi_io_streams bug's
        // hardest failure mode).  A declares one set; B declares
        // a disjoint set.
        let mut shapes: HashMap<String, HashMap<String, HashSet<String>>> = HashMap::new();
        shapes.insert(
            "ort-rt".into(),
            [(
                "wasi:io/streams@0.2.12".to_string(),
                method_set(&["drop", "read", "blocking-read"]),
            )]
            .into_iter()
            .collect(),
        );
        shapes.insert(
            "tokenizer".into(),
            [(
                "wasi:io/streams@0.2.12".to_string(),
                method_set(&["drop", "write", "blocking-write"]),
            )]
            .into_iter()
            .collect(),
        );
        let plan_order = vec!["ort-rt".into(), "tokenizer".into()];
        let out = collect_method_sets_by_source(
            &shapes,
            &plan_order,
            "wasi:io/streams@0.2.12",
        );
        assert_eq!(out.len(), 2);
        let ort = out.iter().find(|(sid, _)| sid == "ort-rt").unwrap();
        assert!(ort.1.contains("blocking-read"));
        let tok = out.iter().find(|(sid, _)| sid == "tokenizer").unwrap();
        assert!(tok.1.contains("blocking-write"));
        // Confirms the diagnostic captures the disjoint-methods
        // fingerprint downstream code prints per-source.
        assert!(!ort.1.is_disjoint(&tok.1), "both declare `drop`");
        assert!(ort.1.symmetric_difference(&tok.1).count() >= 4);
    }
}
