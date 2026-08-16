//! Nested-component instantiate argument resolution.
//!
//! Extracted from `lib.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4.
//! Mechanical move only — no logic changes from the pre-split shape.
//!
//! Contains the M7 / Wall 5 family that translates an outer
//! component's `SortIdx` (used inside a nested-component
//! instantiate arg list) back to a `RefImportSource` the target
//! component's declared import can consume:
//!
//!   - `resolve_component_arg_source` — the primary walker,
//!     handles every `(SortIdx, Origin)` shape the runtime accepts
//!     for a nested-instantiate arg
//!   - `resolve_alias_func_arg_to_nested_instance` — helper for
//!     the `SortIdx::Func + Origin::Alias(Alias::InstanceExport)`
//!     shape (wit-bindgen 0.36 shim-component pattern)
//!   - `canon_lift_arg_host_callback` — synthesise a
//!     `RefImportSource::HostCallback` from an outer canon-lift
//!     when the outer passes a lifted component-func through as an
//!     instantiate arg
//!   - `clone_ref_import_source` — deep clone of a
//!     `RefImportSource` for the nested instance's own capture
//!     (needed because `RefImportSource::Instance` borrows the
//!     source with a lifetime tied to `instantiate_with_ref_imports`
//!     and we need an owned copy for downstream trampoline
//!     synthesis)
//!
//! All four fns bumped from `fn` / `pub(crate) fn` to `pub(crate) fn`.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use wasmcm_canonical::ComponentValue;
use wasmcm_host_api::FuncHandle;
use wasmcm_ir::{Alias, Canon, Component, FuncType, Origin, SortIdx, SortTag};

use crate::{
    project_through_instance_chain, resolve_instance_ordinal_to_nested_idx, ExportBindingKind,
    HostCallbackDispatch, HostProviderId, RefImportSource, ResolvedCanonOpts, RuntimeError,
    RuntimeInstance,
};

/// M7 / Wall 5: given a nested-component instantiate arg whose target
/// is an index into one of the outer component's sort spaces, walk
/// back to a [`RefImportSource`] the target component's declared
/// import can consume.
///
/// Recognised shapes:
///
/// - `SortIdx::Func(FuncIdx)` with `Origin::Alias(...)` — the alias
///   must be `Alias::InstanceExport { sort: Func, instance, name }`.
///   The `instance` ordinal names a component-level instance which
///   must map back to a nested-component instantiate we already
///   materialised in `nested_instances`. Returned as
///   [`RefImportSource::Instance`].
/// - `SortIdx::Func(FuncIdx)` with `Origin::Canon(canon_ordinal)` —
///   the outer applied a `canon lift` (typically to expose a main-
///   module core-func at component level) and now passes that
///   component-func into a nested component's instantiation.
///   wit-bindgen 0.36's shim-component pattern relies on this shape:
///   the shim declares `import-func-<name>: func` and simply re-
///   exports it under an interface-conventional name.
///
///   The runtime satisfies this import with a [`RefImportSource::HostCallback`]
///   whose dispatch traps if invoked. The shim-component pattern
///   never invokes the passed-in func at instantiate time (it just
///   re-exports it), so the trap only ever fires if a later call path
///   drives the shim's exported func through this stub — which is
///   itself a wire not yet closed. The diagnostic pins the ordinal
///   so the eventual wire (Wall N+1) knows exactly what to route.
/// - `SortIdx::Instance(InstanceIdx)` with `Origin::Definition(k)` —
///   resolves to `nested_instances[k]` directly. Returned as
///   [`RefImportSource::Instance`].
///
/// Any other shape (canon lower on the func-space side, outer aliases,
/// funcs sourced from imports, ...) surfaces as
/// [`RuntimeError::Unsupported`] with a diagnostic that pinpoints the
/// offending sort / origin combination.
#[allow(clippy::too_many_lines)]
pub(crate) fn resolve_component_arg_source<'a>(
    outer: &Component,
    target: SortIdx,
    nested_instances: &'a [RuntimeInstance],
    outer_imports: &BTreeMap<String, RefImportSource<'a>>,
    // Wall 11: pre-resolved FuncHandles for canon-lift args, keyed by
    // canon ordinal. Populated by the caller (which owns `&mut self`
    // and can resolve core-func targets); this free function consults
    // the map without needing engine access. When the entry is
    // present, the arg is satisfied by a direct callable — the
    // canon-lift's core-func handle plus the func type; when absent
    // (either because the caller could not resolve or because the M4
    // Wall-5 test fixtures deliberately do not materialise a core
    // func), we fall back to the trapping HostCallback stub.
    //
    // The third tuple element carries the resolved canon opts when
    // available. `None` means the outer's canon-lift used
    // memory-mode-required signatures without declaring the necessary
    // opts (or the fixture didn't materialise them at all); the shim's
    // subsequent [`try_bind_imported_func_export`] handles either case,
    // recording only the sandwich-facing handle when `canon_opts` is
    // `None`.
    canon_lift_arg_handles: &BTreeMap<
        u32,
        (
            FuncHandle,
            FuncType,
            Option<ResolvedCanonOpts>,
            Option<alloc::string::String>,
        ),
    >,
) -> Result<RefImportSource<'a>, RuntimeError> {
    match target {
        SortIdx::Func(func_idx) => {
            let entry = outer.funcs.get(func_idx.0 as usize).ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "component-instantiate arg targets func #{fx} which is outside the outer \
                     func space",
                    fx = func_idx.0,
                ))
            })?;
            match entry.origin {
                Origin::Alias(alias_idx) => {
                    let inst = resolve_alias_func_arg_to_nested_instance(
                        outer,
                        alias_idx,
                        nested_instances,
                    )?;
                    Ok(RefImportSource::Instance(inst))
                }
                Origin::Canon(canon_ordinal) => {
                    // Wall 11: prefer the pre-resolved FuncHandle when
                    // the caller was able to walk the canon-lift's
                    // core-func target. On miss (e.g. the M4 Wall-5
                    // fixture that does not materialise a core func),
                    // fall back to the trapping HostCallback stub so
                    // the pre-Wall-11 fixture-shape wire stays intact.
                    if let Some((handle, func_ty, canon_opts, canon_opts_err)) =
                        canon_lift_arg_handles.get(&canon_ordinal)
                    {
                        Ok(RefImportSource::Func {
                            handle: *handle,
                            func_ty: func_ty.clone(),
                            canon_opts: *canon_opts,
                            canon_opts_err: canon_opts_err.clone(),
                        })
                    } else {
                        canon_lift_arg_host_callback(outer, func_idx.0, canon_ordinal)
                    }
                }
                other => Err(RuntimeError::Unsupported(alloc::format!(
                    "component-instantiate arg targets outer func #{fx} whose origin is \
                     {other:?} — only Alias (sibling nested-instance projection) and Canon \
                     (canon-lift arg, Wall 5) are wired",
                    fx = func_idx.0,
                ))),
            }
        }
        SortIdx::Instance(instance_idx) => {
            // Wall 10a: instance-space arg source resolution now covers
            // three origins — the M7 classic Definition, Import (route
            // through the outer's own import-satisfaction map), and
            // Alias into a sibling-instance's instance-typed export.
            let entry = outer
                .instances_by_idx
                .get(instance_idx.0 as usize)
                .ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "component-instantiate arg targets instance-space ordinal \
                         #{ord} which is outside component.instances_by_idx",
                        ord = instance_idx.0,
                    ))
                })?;
            match entry.origin {
                Origin::Definition(k) => {
                    let inst = nested_instances.get(k as usize).ok_or_else(|| {
                        RuntimeError::Unsupported(alloc::format!(
                            "component-instantiate arg targets nested instance #{k} which \
                             was not yet materialised (wire-order dependency violation)"
                        ))
                    })?;
                    Ok(RefImportSource::Instance(inst))
                }
                Origin::Import(import_ordinal) => {
                    let imp = outer.imports.get(import_ordinal as usize).ok_or_else(|| {
                        RuntimeError::Unsupported(alloc::format!(
                            "component-instantiate arg targets instance-space ordinal \
                                 #{ord} with Origin::Import({import_ordinal}) but the \
                                 import ordinal is outside component.imports",
                            ord = instance_idx.0,
                        ))
                    })?;
                    let import_name = imp.name.name.as_ref();
                    let src = outer_imports.get(import_name).ok_or_else(|| {
                        RuntimeError::UnsatisfiedImport {
                            name: import_name.into(),
                        }
                    })?;
                    Ok(clone_ref_import_source(src))
                }
                Origin::Alias(alias_idx) => {
                    let alias = outer.aliases.get(alias_idx as usize).ok_or_else(|| {
                        RuntimeError::Unsupported(alloc::format!(
                            "component-instantiate arg targets instance-space ordinal \
                             #{ord} with Origin::Alias({alias_idx}) but the alias ordinal \
                             is outside component.aliases",
                            ord = instance_idx.0,
                        ))
                    })?;
                    let Alias::InstanceExport {
                        sort,
                        instance,
                        name,
                    } = alias
                    else {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "component-instantiate arg's instance alias must be \
                             `alias export instance` — got {alias:?}"
                        )));
                    };
                    if !matches!(sort, SortTag::Instance) {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "component-instantiate arg's instance alias projects sort \
                             {sort:?} — expected Instance"
                        )));
                    }
                    let source_nested_idx =
                        resolve_instance_ordinal_to_nested_idx(outer, *instance)?;
                    let source_inst = nested_instances.get(source_nested_idx).ok_or_else(|| {
                        RuntimeError::Unsupported(alloc::format!(
                            "component-instantiate arg targets instance-space ordinal \
                                 #{ord} via alias projecting sibling nested instance \
                                 #{source_nested_idx} which was not yet materialised",
                            ord = instance_idx.0,
                        ))
                    })?;
                    let export_name = outer.strings.get(*name).ok_or_else(|| {
                        RuntimeError::Unsupported(
                            "component-instantiate arg's instance alias name missing \
                             from the string table"
                                .into(),
                        )
                    })?;
                    let binding = source_inst.exports.get(export_name).ok_or_else(|| {
                        RuntimeError::ImportedExportMissing {
                            import_name: "instance-space arg via alias projection".into(),
                            export_name: export_name.into(),
                        }
                    })?;
                    let ExportBindingKind::Instance(inst_bind) = &binding.kind else {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "component-instantiate arg's instance alias projects export \
                             '{export_name}' from sibling nested instance \
                             #{source_nested_idx} whose binding kind is not \
                             instance-typed — cannot re-wire as an instance arg",
                        )));
                    };
                    let projected = source_inst
                        .nested_instances
                        .get(inst_bind.nested_idx)
                        .ok_or_else(|| {
                            RuntimeError::Unsupported(alloc::format!(
                                "component-instantiate arg's instance alias projects \
                                 export '{export_name}' whose bound nested_idx \
                                 #{nested_idx} is outside the source instance's own \
                                 nested_instances",
                                nested_idx = inst_bind.nested_idx,
                            ))
                        })?;
                    // Wall 4 (M7 alias follow-through, layered shim
                    // composition): `inst_bind.projection` records the
                    // chain of interface-export names the alias must
                    // walk *inside* the resolved nested instance to
                    // reach the ultimate sub-instance. The classic
                    // Wall-3 shape has an empty projection so the
                    // arg is simply the nested instance itself; the
                    // wac-composed multi-shim shape (a wasi-rs big shim
                    // hosting per-interface sub-shims via
                    // `instantiate ...` + `export ... (instance ...)`)
                    // produces a non-empty projection that must be
                    // applied before handing the source out — otherwise
                    // downstream lookups (e.g. Wall 11's Instance-arm
                    // in `synthesize_canon_lower_func`) see the wrong
                    // shim level and fail to find the projected func.
                    let deep_projected =
                        project_through_instance_chain(projected, &inst_bind.projection)?;
                    Ok(RefImportSource::Instance(deep_projected))
                }
                other => Err(RuntimeError::Unsupported(alloc::format!(
                    "component-instantiate arg targets instance-space ordinal \
                     #{ord} whose origin is {other:?} — only Definition, Import \
                     (Wall 10a) and Alias (Wall 10a) are wired",
                    ord = instance_idx.0,
                ))),
            }
        }
        SortIdx::Type(type_idx) => {
            // Wall 6: wit-bindgen 0.36's shim-component pattern
            // includes type args alongside func args, e.g.
            // `(with "import-type-pollable" (type $pollable))`. Walk
            // the outer's type-space to confirm the ordinal is in
            // bounds and pass the TypeIdx through — the nested
            // component's declared import (which must itself be
            // `ExternType::Type(_)` — enforced by validate_ref_imports)
            // consumes it as an opaque handle. No subtype check
            // against the declared TypeBound is performed here; that
            // arm is orthogonal to closing the instantiation walk.
            if outer.types_by_idx.get(type_idx.0 as usize).is_none() {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "component-instantiate arg targets type #{tix} which is outside the outer \
                     type space",
                    tix = type_idx.0,
                )));
            }
            // The ordinal is authoritative in the *outer's* type
            // space. Carry the space's length so the eventual
            // `validate_ref_imports` on the nested component can
            // bounds-check against the producer's space rather than
            // the nested consumer's unrelated `types_by_idx`.
            Ok(RefImportSource::Type {
                type_idx,
                enclosing_type_space_len: outer.types_by_idx.len(),
            })
        }
        _ => Err(RuntimeError::Unsupported(alloc::format!(
            "component-instantiate arg targets sort {target:?} — only Func / Instance / Type \
             are wired at M7"
        ))),
    }
}

/// Walk an `Alias::InstanceExport { sort: Func, ... }` component-arg
/// entry back to the sibling nested [`RuntimeInstance`] the projected
/// func came from. Extracted so the alias branch of
/// [`resolve_component_arg_source`] can share the walk with a later
/// caller if one appears.
pub(crate) fn resolve_alias_func_arg_to_nested_instance<'a>(
    outer: &Component,
    alias_idx: u32,
    nested_instances: &'a [RuntimeInstance],
) -> Result<&'a RuntimeInstance, RuntimeError> {
    let alias = outer.aliases.get(alias_idx as usize).ok_or_else(|| {
        RuntimeError::Unsupported(
            "component-instantiate arg's func alias index is outside the alias space".into(),
        )
    })?;
    let (sort, instance) = match alias {
        Alias::InstanceExport { sort, instance, .. } => (*sort, *instance),
        _ => {
            return Err(RuntimeError::Unsupported(
                "component-instantiate arg's func alias is not an \
                 `alias export instance` projection"
                    .into(),
            ));
        }
    };
    if !matches!(sort, SortTag::Func) {
        return Err(RuntimeError::Unsupported(alloc::format!(
            "component-instantiate arg's func alias projects sort {sort:?} — expected Func"
        )));
    }
    let nested_idx = resolve_instance_ordinal_to_nested_idx(outer, instance)?;
    nested_instances.get(nested_idx).ok_or_else(|| {
        RuntimeError::Unsupported(alloc::format!(
            "component-instantiate arg targets nested instance #{nested_idx} which was \
             not yet materialised (wire-order dependency violation)"
        ))
    })
}

/// Wall 5: build a [`RefImportSource::HostCallback`] stub that
/// satisfies a nested-component's func-typed import when the outer
/// component passes in a canon-lifted func (`funcs[K].origin =
/// Origin::Canon(_)` pointing at a `Canon::Lift`).
///
/// The dispatch traps with a wire-clean diagnostic if invoked — every
/// wit-bindgen 0.36 shim-component seen so far re-exports the passed
/// func without calling it during instantiation, so a real invocation
/// only reaches this stub if a later call path drives the shim's
/// export through the arg. Wiring that call path is a separate wall.
pub(crate) fn canon_lift_arg_host_callback<'a>(
    outer: &Component,
    func_idx: u32,
    canon_ordinal: u32,
) -> Result<RefImportSource<'a>, RuntimeError> {
    let canon_entry = outer.canon.get(canon_ordinal as usize).ok_or_else(|| {
        RuntimeError::Unsupported(alloc::format!(
            "component-instantiate arg targets outer func #{func_idx} whose Origin::Canon \
             ordinal #{canon_ordinal} is outside the canon space",
        ))
    })?;
    match canon_entry {
        Canon::Lift { .. } => {}
        _ => {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "component-instantiate arg targets outer func #{func_idx} whose canon \
                 ordinal #{canon_ordinal} is not a `canon lift` entry — only Lift is a \
                 legal producer of a component-level func (Lower / Resource* / Deferred \
                 belong to the core-func or resource spaces)"
            )));
        }
    }
    let diag_owned = alloc::format!(
        "canon-lift arg wire not yet materialised: outer func #{func_idx} (canon-lift \
         ordinal #{canon_ordinal}) was accepted at instantiate time as a stub \
         HostCallback so the shim-component pattern re-exports it cleanly, but the \
         actual invocation path through the canon-lift's core-func target is Wall N+1"
    );
    let dispatch: HostCallbackDispatch = alloc::sync::Arc::new(
        move |_func_idx_in_iface: u32,
              _args: &[ComponentValue]|
              -> Result<Vec<ComponentValue>, RuntimeError> {
            Err(RuntimeError::Unsupported(diag_owned.clone()))
        },
    );
    Ok(RefImportSource::HostCallback {
        provider_id: HostProviderId(u32::MAX),
        num_funcs: 1,
        dispatch,
        memory: None,
        // Wall 11: this stub is not backed by a wire-declared
        // provider interface — the canon-lift-arg is a single func
        // handed directly through the sandwich, so subset/full
        // translation does not apply. Empty list disables the
        // translation path in `synthesize_canon_lower_func`.
        provider_func_names: alloc::sync::Arc::new(Vec::new()),
    })
}

/// Wall 10a helper — non-consuming clone of a [`RefImportSource`].
///
/// [`RefImportSource::Instance`] wraps a `&'a RuntimeInstance` which is
/// `Copy`; [`RefImportSource::HostCallback`] wraps an `Arc`-backed
/// dispatcher which clones cheaply; [`RefImportSource::Type`] wraps a
/// `TypeIdx` which is `Copy`. Used when the outer's own import table
/// backs a nested-component instantiate arg (Origin::Import routing
/// under composition).
pub(crate) fn clone_ref_import_source<'a>(src: &RefImportSource<'a>) -> RefImportSource<'a> {
    match src {
        RefImportSource::Instance(inst) => RefImportSource::Instance(inst),
        RefImportSource::HostCallback {
            provider_id,
            num_funcs,
            dispatch,
            memory,
            provider_func_names,
        } => RefImportSource::HostCallback {
            provider_id: *provider_id,
            num_funcs: *num_funcs,
            dispatch: alloc::sync::Arc::clone(dispatch),
            memory: memory.clone(),
            provider_func_names: alloc::sync::Arc::clone(provider_func_names),
        },
        RefImportSource::Type {
            type_idx,
            enclosing_type_space_len,
        } => RefImportSource::Type {
            type_idx: *type_idx,
            enclosing_type_space_len: *enclosing_type_space_len,
        },
        RefImportSource::Func {
            handle,
            func_ty,
            canon_opts,
            canon_opts_err,
        } => RefImportSource::Func {
            handle: *handle,
            func_ty: func_ty.clone(),
            canon_opts: *canon_opts,
            canon_opts_err: canon_opts_err.clone(),
        },
    }
}
