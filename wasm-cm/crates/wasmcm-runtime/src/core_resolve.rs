//! `Runtime<E>` core-instance-export resolvers + canon-opt resolver.
//!
//! Extracted from `runtime_impl.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4
//! (second-pass sibling extraction, followup 2/5).
//!
//! Four cohesive fns that resolve component-level canonical
//! opts + core-instance-export handles into runtime types the
//! bind-time synthesis machinery consumes:
//!
//! - `resolve_core_mem` / `resolve_core_table` / `resolve_core_global` —
//!   each walks the same `Origin::Alias -> CoreInstanceExport(SortTag::CoreX)`
//!   shape and returns the corresponding `MemoryHandle` / `TableHandle` /
//!   `GlobalHandle` from a source `RuntimeCoreInstance`. Sole variation is
//!   which sort-tag they accept and which handle type they return.
//! - `resolve_canon_opts` — bind-time sufficiency check for a
//!   `CanonOpts` bag (`(memory M) (realloc R) (post-return N) (callback CB)
//!   string-encoding=E async_ always_task_return`) against the
//!   canon-lift's declared signature. Rejects incomplete opt sets up
//!   front (no `(realloc)` when a param needs one, etc.) so the failure
//!   surface has a bind-time line-number rather than a run-time
//!   marshalling crash.
//!
//! Promoted to `pub(crate)` because cross-module `self.resolve_*` calls
//! from runtime_impl.rs's remaining methods (and vice-versa for
//! `resolve_core_func`, still in runtime_impl.rs but called from the
//! moved `resolve_canon_opts`) require crate-level visibility now
//! that the impl blocks live in different modules.

use alloc::string::String;

use wasmcm_host_api::{GlobalHandle, HostEngine, MemoryHandle, TableHandle};
use wasmcm_ir::{
    Alias, CanonOpts, Component, CoreGlobalIdx, CoreMemIdx, CoreTableIdx, FuncType, Origin,
    SortTag, ValType,
};

use crate::{
    func_params_need_realloc, func_signature_needs_memory, is_scalar_prim, marshal,
    ResolvedCanonOpts, Runtime, RuntimeCoreInstance, RuntimeError,
};

impl<E: HostEngine> Runtime<E> {
    /// Resolve a `CoreMemIdx` to a runtime [`MemoryHandle`]. Only the
    /// `Origin::Alias -> CoreInstanceExport(CoreMem)` shape is
    /// accepted at M4; any other alias flavour surfaces as
    /// [`RuntimeError::Unsupported`].
    pub(crate) fn resolve_core_mem(
        &mut self,
        component: &Component,
        core_mem: CoreMemIdx,
        core_instances: &[RuntimeCoreInstance],
    ) -> Result<MemoryHandle, RuntimeError> {
        let entry = component
            .core_mems
            .get(core_mem.0 as usize)
            .ok_or_else(|| {
                RuntimeError::Unsupported(
                    "canon-opt memory references a core-mem index outside the core-mem space"
                        .into(),
                )
            })?;
        let Origin::Alias(alias_idx) = entry.origin else {
            return Err(RuntimeError::Unsupported(
                "canon-opt memory origin is not a core-instance-export alias at M4".into(),
            ));
        };
        let alias = component.aliases.get(alias_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported("canon-opt memory alias index outside the alias space".into())
        })?;
        let (instance_idx, name_id) = match alias {
            Alias::CoreInstanceExport {
                sort,
                instance,
                name,
            } => {
                if !matches!(sort, SortTag::CoreMem) {
                    return Err(RuntimeError::Unsupported(
                        "canon-opt memory alias is not a core-mem alias".into(),
                    ));
                }
                (*instance, *name)
            }
            _ => {
                return Err(RuntimeError::Unsupported(
                    "canon-opt memory alias is not a core-instance-export alias at M4".into(),
                ));
            }
        };
        let src = core_instances.get(instance_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported(
                "canon-opt memory alias references an unknown core instance".into(),
            )
        })?;
        let export_name = component.strings.get(name_id).ok_or_else(|| {
            RuntimeError::Unsupported(
                "canon-opt memory alias name missing from the string table".into(),
            )
        })?;
        match src {
            RuntimeCoreInstance::Engine(inst) => self
                .engine
                .instance_export_memory(*inst, export_name)?
                .ok_or_else(|| {
                    RuntimeError::Engine(wasmcm_host_api::Error::Unlinkable(alloc::format!(
                        "core instance is missing the memory export '{export_name}' referenced \
                         by a canon lift"
                    )))
                }),
            RuntimeCoreInstance::Inline(inline) => {
                inline.mems.get(export_name).copied().ok_or_else(|| {
                    RuntimeError::Engine(wasmcm_host_api::Error::Unlinkable(alloc::format!(
                        "inline core instance has no memory export '{export_name}'"
                    )))
                })
            }
        }
    }

    /// Resolve a core-table into a `TableHandle`, mirroring
    /// `resolve_core_mem`. Only the `Origin::Alias` shape is supported
    /// at this milestone — a `CoreInstanceExport` alias that names a
    /// table export on a source `RuntimeCoreInstance`. Used by the
    /// bag-of-exports form (`SortIdx::CoreTable` in an inline-exports
    /// core instance).
    pub(crate) fn resolve_core_table(
        &mut self,
        component: &Component,
        core_table: CoreTableIdx,
        core_instances: &[RuntimeCoreInstance],
    ) -> Result<TableHandle, RuntimeError> {
        let entry = component
            .core_tables
            .get(core_table.0 as usize)
            .ok_or_else(|| {
                RuntimeError::Unsupported(
                    "bag-of-exports table references a core-table index outside the \
                     core-table space"
                        .into(),
                )
            })?;
        let Origin::Alias(alias_idx) = entry.origin else {
            return Err(RuntimeError::Unsupported(
                "bag-of-exports table origin is not a core-instance-export alias at M11".into(),
            ));
        };
        let alias = component.aliases.get(alias_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported(
                "bag-of-exports table alias index outside the alias space".into(),
            )
        })?;
        let (instance_idx, name_id) = match alias {
            Alias::CoreInstanceExport {
                sort,
                instance,
                name,
            } => {
                if !matches!(sort, SortTag::CoreTable) {
                    return Err(RuntimeError::Unsupported(
                        "bag-of-exports table alias is not a core-table alias".into(),
                    ));
                }
                (*instance, *name)
            }
            _ => {
                return Err(RuntimeError::Unsupported(
                    "bag-of-exports table alias is not a core-instance-export alias at M11".into(),
                ));
            }
        };
        let src = core_instances.get(instance_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported(
                "bag-of-exports table alias references an unknown core instance".into(),
            )
        })?;
        let export_name = component.strings.get(name_id).ok_or_else(|| {
            RuntimeError::Unsupported(
                "bag-of-exports table alias name missing from the string table".into(),
            )
        })?;
        match src {
            RuntimeCoreInstance::Engine(inst) => self
                .engine
                .instance_export_table(*inst, export_name)?
                .ok_or_else(|| {
                    RuntimeError::Engine(wasmcm_host_api::Error::Unlinkable(alloc::format!(
                        "core instance is missing the table export '{export_name}' referenced \
                         by a bag-of-exports"
                    )))
                }),
            RuntimeCoreInstance::Inline(inline) => {
                inline.tables.get(export_name).copied().ok_or_else(|| {
                    RuntimeError::Engine(wasmcm_host_api::Error::Unlinkable(alloc::format!(
                        "inline core instance has no table export '{export_name}'"
                    )))
                })
            }
        }
    }

    /// Resolve a core-global into a `GlobalHandle`, mirroring
    /// `resolve_core_mem` / `resolve_core_table`.
    pub(crate) fn resolve_core_global(
        &mut self,
        component: &Component,
        core_global: CoreGlobalIdx,
        core_instances: &[RuntimeCoreInstance],
    ) -> Result<GlobalHandle, RuntimeError> {
        let entry = component
            .core_globals
            .get(core_global.0 as usize)
            .ok_or_else(|| {
                RuntimeError::Unsupported(
                    "bag-of-exports global references a core-global index outside the \
                     core-global space"
                        .into(),
                )
            })?;
        let Origin::Alias(alias_idx) = entry.origin else {
            return Err(RuntimeError::Unsupported(
                "bag-of-exports global origin is not a core-instance-export alias at M11".into(),
            ));
        };
        let alias = component.aliases.get(alias_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported(
                "bag-of-exports global alias index outside the alias space".into(),
            )
        })?;
        let (instance_idx, name_id) = match alias {
            Alias::CoreInstanceExport {
                sort,
                instance,
                name,
            } => {
                if !matches!(sort, SortTag::CoreGlobal) {
                    return Err(RuntimeError::Unsupported(
                        "bag-of-exports global alias is not a core-global alias".into(),
                    ));
                }
                (*instance, *name)
            }
            _ => {
                return Err(RuntimeError::Unsupported(
                    "bag-of-exports global alias is not a core-instance-export alias at M11".into(),
                ));
            }
        };
        let src = core_instances.get(instance_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported(
                "bag-of-exports global alias references an unknown core instance".into(),
            )
        })?;
        let export_name = component.strings.get(name_id).ok_or_else(|| {
            RuntimeError::Unsupported(
                "bag-of-exports global alias name missing from the string table".into(),
            )
        })?;
        match src {
            RuntimeCoreInstance::Engine(inst) => self
                .engine
                .instance_export_global(*inst, export_name)?
                .ok_or_else(|| {
                    RuntimeError::Engine(wasmcm_host_api::Error::Unlinkable(alloc::format!(
                        "core instance is missing the global export '{export_name}' referenced \
                         by a bag-of-exports"
                    )))
                }),
            RuntimeCoreInstance::Inline(inline) => {
                inline.globals.get(export_name).copied().ok_or_else(|| {
                    RuntimeError::Engine(wasmcm_host_api::Error::Unlinkable(alloc::format!(
                        "inline core instance has no global export '{export_name}'"
                    )))
                })
            }
        }
    }

    /// Resolve a canon-opt bag into runtime handles.
    ///
    /// Rejects async / callback / always-task-return opts up front —
    /// those are deferred features that would silently misbehave if
    /// we forwarded them. Also rejects the "memory required but no
    /// realloc" case — every M4 write path that needs memory also
    /// needs an allocator, so we surface that at bind time rather
    /// than crashing on the first string.
    pub(crate) fn resolve_canon_opts(
        &mut self,
        component: &Component,
        opts: &CanonOpts,
        core_instances: &[RuntimeCoreInstance],
        func_ty: &FuncType,
        component_for_layout: &Component,
    ) -> Result<ResolvedCanonOpts, RuntimeError> {
        // M12c (2026-07-26): relax `opts.async_` and
        // `opts.always_task_return` for the same-task synchronous case.
        // Both bits are accepted at bind time — the lift/lower still
        // takes the standard scalar/aggregate marshalling path; if the
        // guest body invokes `task.return`, the value ends up in
        // `TaskState.return_value` (see
        // `Runtime::synthesize_task_return_trampoline`) and the host-
        // facing caller pulls it via
        // `RuntimeInstance::take_task_return`.
        //
        // M12e-beta.2 (2026-07-26): also relax `opts.callback`. The
        // callback opt names a core func the runtime will invoke when
        // the lifted async task completes; beta.2 resolves the handle
        // at bind time and exposes it to the host caller via
        // [`RuntimeInstance::invoke_lift_callback`] so a scheduler-
        // aware embedder can wire it to `spawn_with_callback`'s
        // on-complete hook. Fully-automatic invocation from the
        // scheduler's completion path is deferred to a follow-up
        // (needs an engine-handle capture the current callback
        // surface doesn't thread — see the beta.2 docs).
        let callback = match opts.callback {
            Some(cb_idx) => Some(self.resolve_core_func(component, cb_idx, core_instances)?),
            None => None,
        };

        let memory = match opts.memory {
            Some(idx) => Some(self.resolve_core_mem(component, idx, core_instances)?),
            None => None,
        };
        let realloc = match opts.realloc {
            Some(idx) => Some(self.resolve_core_func(component, idx, core_instances)?),
            None => None,
        };
        let post_return = match opts.post_return {
            Some(idx) => Some(self.resolve_core_func(component, idx, core_instances)?),
            None => None,
        };

        // M3 review P0 #6: a scalar-only signature whose flat-param
        // count exceeds `MAX_FLAT_PARAMS` also spills to memory (the
        // spec's "indirect params" convention). We surface that with a
        // dedicated diagnostic so the caller sees "scalar signature
        // exceeds the flat cap" rather than the generic
        // aggregate-flavoured error — otherwise a well-formed guest
        // with 17 scalar params and no memory opts produces an
        // opaque wasmtime signature mismatch further down.
        let params_flat_count = {
            let mut n = 0usize;
            for (_, vt) in &func_ty.params {
                n += marshal::flatten_vt(component_for_layout, vt)?.len();
            }
            n
        };
        let scalars_only = func_ty
            .params
            .iter()
            .all(|(_, vt)| matches!(vt, ValType::Prim(p) if is_scalar_prim(*p)))
            && func_ty
                .result
                .as_ref()
                .is_none_or(|vt| matches!(vt, ValType::Prim(p) if is_scalar_prim(*p)));
        if scalars_only
            && params_flat_count > wasmcm_canonical::MAX_FLAT_PARAMS
            && (memory.is_none() || realloc.is_none())
        {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "canon lift's scalar signature exceeds the flat-param cap ({params_flat_count} \
                 flat slots > MAX_FLAT_PARAMS={cap}) — the spec requires memory-mode \
                 marshalling but no (memory)/(realloc) canon opts were declared",
                cap = wasmcm_canonical::MAX_FLAT_PARAMS,
            )));
        }

        // Bind-time canonical-opt sufficiency check. Split into
        // memory-vs-realloc because the two live-load into guest
        // memory on different sides of the call:
        //
        // - `(memory M)` is required whenever ANY param OR result
        //   needs memory-mode marshalling (host must read/write guest
        //   bytes at all).
        // - `(realloc R)` is only required when a PARAM needs host-
        //   allocated space in guest memory — the host writes the
        //   params tuple in via realloc. For memory-mode RESULTS the
        //   guest allocates its own buffer and hands the host a
        //   pointer; `post-return` releases it. No host realloc needed
        //   on the results-only path — that's the wit-bindgen shape
        //   `() -> string` with `(memory M) string-encoding=E
        //   (post-return N)` and no realloc.
        let needs_memory = func_signature_needs_memory(component_for_layout, func_ty)?;
        if needs_memory && memory.is_none() {
            return Err(RuntimeError::Unsupported(
                "canon lift declares aggregate/string/list params or results but does not \
                 supply a (memory) canon opt"
                    .into(),
            ));
        }
        let needs_realloc = func_params_need_realloc(component_for_layout, func_ty)?;
        if needs_realloc && realloc.is_none() {
            return Err(RuntimeError::Unsupported(
                "canon lift's params require host-allocated storage in guest memory \
                 (aggregate/string/list param, or params spill past the flat cap) but \
                 no (realloc) canon opt was declared"
                    .into(),
            ));
        }

        Ok(ResolvedCanonOpts {
            memory,
            realloc,
            post_return,
            string_encoding: opts.string_encoding,
            callback,
            // M12c call-export follow-up: capture the two bits that
            // signal an async lift. `call_export_core` uses this flag
            // to branch into the async dispatch loop. Both bits are
            // accepted at bind time (M12c relaxation above) but only
            // the async lift path knows how to marshal the packed
            // status word the guest returns.
            async_lift: opts.async_ || opts.always_task_return,
        })
    }
}
