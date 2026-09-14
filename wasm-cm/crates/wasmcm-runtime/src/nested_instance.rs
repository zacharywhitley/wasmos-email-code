//! Nested-instance ordinal resolution + instance-projection walking.
//!
//! Extracted from `lib.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4.
//! Mechanical move only — no logic changes.
//!
//! Contains the Wall 3 / Wall 4 pair that jointly resolve an
//! outer-component `instance` ordinal down to a concrete
//! [`RuntimeInstance`]:
//!
//! - [`NestedInstancePath`] — carries both direct-definition and
//!   `alias export instance` chain shapes uniformly.
//! - [`resolve_instance_ordinal_to_nested_path`] — Wall 3 primary
//!   walker, follows `alias export instance` hops through sibling
//!   instances.
//! - [`resolve_instance_ordinal_to_nested_idx`] — bare-ordinal caller,
//!   refuses paths with a projection chain.
//! - [`project_through_instance_chain`] — Wall 4 layered wac shim
//!   projection walker.
//! - [`feature_label`] — small helper that names M4 unsupported
//!   Component-Model features for the refuse-at-instantiate paths.

use alloc::string::String;
use alloc::vec::Vec;

use wasmcm_ir::{Alias, Component, Origin, SortTag};

use crate::{ExportBindingKind, RuntimeError, RuntimeInstance};

/// Wall 3 (M7 alias-space follow-through): the outer component's
/// instance-space may address a nested instance either directly (a
/// definition slot) or via one or more `alias export instance` hops
/// through a sibling nested instance's own instance-typed exports.
/// [`NestedInstancePath`] carries both shapes uniformly: a
/// [`Self::nested_idx`] into the outer's own
/// [`RuntimeInstance::nested_instances`] plus a [`Self::projection`]
/// chain of interface-export names to follow *inside* that sibling to
/// reach the ultimately-projected instance.
///
/// An empty projection means the ordinal resolved to a direct
/// definition slot — the classic pre-Wall-3 shape.
#[derive(Debug, Clone)]
pub(crate) struct NestedInstancePath {
    /// Slot in the outer's [`RuntimeInstance::nested_instances`]. When
    /// [`Self::projection`] is empty this is the ordinal of the
    /// aliased-through target; when non-empty this is the ordinal of
    /// the sibling that roots the projection chain.
    pub(crate) nested_idx: usize,
    /// Chain of interface-export names to follow through
    /// instance-typed exports on `nested_instances[nested_idx]`. The
    /// first name is projected first; each subsequent name is projected
    /// off the previous step's resolved sub-instance. Empty for direct
    /// (non-aliased) resolution.
    pub(crate) projection: Vec<String>,
}

/// Translate a raw ordinal into `Component::instances_by_idx` to the
/// matching position in `RuntimeInstance::nested_instances`, following
/// `alias export instance` hops when the ordinal was introduced by an
/// alias entry (Wall 3, M7 follow-through).
///
/// A component-instance-space entry with `Origin::Definition(k)` maps
/// directly to `nested_instances[k]`. A slot with `Origin::Alias(k)`
/// whose alias is `Alias::InstanceExport { sort: Instance, instance,
/// name }` recursively resolves `instance` and appends `name` to the
/// projection chain (the sibling's instance-typed export the alias
/// picks out). Other origins — including outer-alias forms and non-
/// `Instance` sort tags — surface as [`RuntimeError::Unsupported`].
pub(crate) fn resolve_instance_ordinal_to_nested_path(
    outer: &Component,
    instance_ordinal: u32,
) -> Result<NestedInstancePath, RuntimeError> {
    let entry = outer
        .instances_by_idx
        .get(instance_ordinal as usize)
        .ok_or_else(|| {
            RuntimeError::Unsupported(alloc::format!(
                "instance-space ordinal #{instance_ordinal} is outside \
                 component.instances_by_idx"
            ))
        })?;
    match entry.origin {
        Origin::Definition(k) => Ok(NestedInstancePath {
            nested_idx: k as usize,
            projection: Vec::new(),
        }),
        Origin::Alias(alias_idx) => {
            let alias = outer.aliases.get(alias_idx as usize).ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "instance-space ordinal #{instance_ordinal} has Origin::Alias({alias_idx}) \
                     but the alias ordinal is outside component.aliases"
                ))
            })?;
            let (sort, inner_instance, name_id) = match alias {
                Alias::InstanceExport {
                    sort,
                    instance,
                    name,
                } => (*sort, *instance, *name),
                Alias::CoreInstanceExport { .. } => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "instance-space ordinal #{instance_ordinal} aliases through a \
                         `core-instance` export — a component-level instance can only be \
                         introduced by `alias export instance` on a component instance"
                    )));
                }
                Alias::Outer { .. } => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "instance-space ordinal #{instance_ordinal} aliases through `alias \
                         outer` — outer-alias projection of a component instance is not wired \
                         at M7 (only `alias export instance` chains through sibling nested \
                         instances are handled)"
                    )));
                }
            };
            if !matches!(sort, SortTag::Instance) {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "instance-space ordinal #{instance_ordinal}'s `alias export instance` \
                     projects sort {sort:?} — expected Instance"
                )));
            }
            let name_str = outer.strings.get(name_id).ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "instance-space ordinal #{instance_ordinal} aliases a projection whose \
                     name is missing from the string table"
                ))
            })?;
            let mut inner = resolve_instance_ordinal_to_nested_path(outer, inner_instance)?;
            inner.projection.push(name_str.into());
            Ok(inner)
        }
        other => Err(RuntimeError::Unsupported(alloc::format!(
            "instance-space ordinal #{instance_ordinal} has origin {other:?} — only \
             Definition (via ComponentInstance::Instantiate) and Alias (`alias export \
             instance` chains through sibling nested instances) are wired at M7"
        ))),
    }
}

/// Translate a raw ordinal into `Component::instances_by_idx` to the
/// matching position in `RuntimeInstance::nested_instances`. Both
/// vectors preserve wire order; a component-instance-space entry with
/// `Origin::Definition(k)` maps to `nested_instances[k]`. Alias
/// entries that resolve to a chain (`alias export instance` picking a
/// sub-instance out of a sibling's exports) refuse here because a
/// bare `usize` cannot carry the projection chain — callers that need
/// aliased-instance support go through
/// [`resolve_instance_ordinal_to_nested_path`] directly and interpret
/// the projection.
pub(crate) fn resolve_instance_ordinal_to_nested_idx(
    outer: &Component,
    instance_ordinal: u32,
) -> Result<usize, RuntimeError> {
    let path = resolve_instance_ordinal_to_nested_path(outer, instance_ordinal)?;
    if !path.projection.is_empty() {
        return Err(RuntimeError::Unsupported(alloc::format!(
            "instance-space ordinal #{instance_ordinal} resolves to an aliased sub-instance \
             chain (projection depth {depth}) — this caller only accepts direct nested \
             ordinals; the path-aware caller ({fn_name}) must be used instead",
            depth = path.projection.len(),
            fn_name = "resolve_instance_ordinal_to_nested_path",
        )));
    }
    Ok(path.nested_idx)
}

/// Wall 4 (layered wac shim projection): given a starting
/// [`RuntimeInstance`] and a chain of interface-export names, walk
/// through the instance's own instance-typed re-exports so the
/// caller receives the ultimate sub-instance the projection chain
/// names.
///
/// At each step the current instance's `exports[step]` must be
/// [`ExportBindingKind::Instance`]; the walk descends into
/// `nested_instances[inst_bind.nested_idx]` and then recursively
/// applies that binding's own `projection` chain before moving to
/// the next step from the caller's chain. This composes the classic
/// Wall-3 pattern (a sibling's own aliased instance-typed export)
/// with the multi-shim wac composition (a big shim aliasing per-
/// interface sub-shims via `alias export instance` chains).
///
/// An empty starting projection returns `start` unchanged — the
/// classic non-aliased-through-a-sibling shape needs no walk.
pub(crate) fn project_through_instance_chain<'a>(
    start: &'a RuntimeInstance,
    projection: &[String],
) -> Result<&'a RuntimeInstance, RuntimeError> {
    let mut current = start;
    for step in projection {
        let binding = current.exports.get(step).ok_or_else(|| {
            RuntimeError::Unsupported(alloc::format!(
                "instance projection step '{step}' is not present on the source \
                 instance's export map — the projection chain recorded at bind time \
                 no longer matches the source's actual exports"
            ))
        })?;
        let ExportBindingKind::Instance(inst_bind) = &binding.kind else {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "instance projection step '{step}' resolves to an export whose \
                 binding kind is not Instance — only instance-typed re-exports can \
                 carry a projection chain"
            )));
        };
        let next = current
            .nested_instances
            .get(inst_bind.nested_idx)
            .ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "instance projection step '{step}' targets nested-instance ordinal \
                 #{nested_idx} which is outside the source's nested_instances",
                    nested_idx = inst_bind.nested_idx,
                ))
            })?;
        current = project_through_instance_chain(next, &inst_bind.projection)?;
    }
    Ok(current)
}

pub(crate) fn feature_label(f: wasmcm_ir::Feature) -> &'static str {
    match f {
        wasmcm_ir::Feature::Async => "async component-model features at M4",
        // Kept for symmetry / future callers even though `Feature::Stream`
        // is no longer in the eager refuse-set at instantiate time as
        // of M12d (2026-07-26). Streams tier A dispatches through the
        // `Canon::Stream*` arms of `synthesize_canon_lower_func`.
        wasmcm_ir::Feature::Stream => "component-model streams at M4",
        wasmcm_ir::Feature::Future => "component-model futures at M4",
        wasmcm_ir::Feature::ErrorContext => "component-model error-context at M4",
        wasmcm_ir::Feature::Threads => "component-model threads at M4",
        wasmcm_ir::Feature::SharedThreads => "component-model shared-everything threads at M4",
        wasmcm_ir::Feature::Values => "component-model value section at M4",
        wasmcm_ir::Feature::MapType => "component-model map<K,V> type at M4",
        wasmcm_ir::Feature::FixedLengthList => "component-model fixed-length list at M4",
    }
}
