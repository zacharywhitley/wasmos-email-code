//! `Runtime<E>` export-binding cluster — six bind-time fns that
//! translate a component's declared exports into
//! [`ExportBinding`]s the runtime dispatches through at call time.
//!
//! Extracted from `runtime_impl.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4
//! (second-pass sibling extraction, followup 3/5).
//!
//! - `try_bind_export`               — dispatcher for the four flavours
//! - `try_bind_imported_func_export` — Wall 11 import-re-export
//! - `try_bind_instance_export`      — Wall 7b instance-typed exports
//! - `bind_local_export`             — the canon-lift export path
//! - `try_generate_adapter`          — wasi-reactor / init-hook adapter
//! - `try_bind_delegate_export`      — M7 sibling-export delegation
//!
//! All six promoted to `pub(crate)` for cross-module call access from
//! `runtime_impl.rs`'s remaining orchestration methods. Also bumped
//! `resolve_canon_lift_target` (still in runtime_impl.rs) to
//! `pub(crate)` — `bind_local_export`'s body reaches it via
//! `self.resolve_canon_lift_target(...)`.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use wasmcm_adapter_gen::generate_lift_adapter;
use wasmcm_host_api::{ExternBinding, ExternImport, FuncHandle, HostEngine, ImportKey};
use wasmcm_ir::{
    Alias, Canon, CanonOpts, Component, ExternType, FuncType, Origin, SortIdx, SortTag,
    TypeDef, TypeIdx,
};

use crate::{
    detect_wasi_reactor_start_shim, export_ascribed_func_type, fingerprint_func_type,
    func_signature_needs_memory, gen_error_reason, plan, resolve_instance_ordinal_to_nested_idx,
    resolve_instance_ordinal_to_nested_path, resolve_interface_func_slot, resolve_type_def,
    resolve_type_def_alias_ref, shim_ascribed_func_type, string_encoding_tag,
    AdapterCacheEntry, AdapterCacheKey, AdapterDirection, AdapterPolicy,
    ComponentTypeResolver, DelegateBinding, ExportBinding, ExportBindingKind,
    GeneratedAdapter, ImportedFuncBinding, InstanceExportBinding, LocalBinding,
    NestedInstancePath, OuterCtx, RefImportSource, ResolvedCanonOpts, Runtime,
    RuntimeCoreInstance, RuntimeError, RuntimeInstance, SignatureCache,
};

impl<E: HostEngine> Runtime<E> {
    /// Resolve one component export to a callable [`ExportBinding`].
    ///
    /// Two shapes are recognised:
    ///
    /// - The export's func-space entry has `Origin::Canon(...)` — a
    ///   locally-defined canon lift. Bind time reads the canon opts,
    ///   resolves the memory / realloc / post-return handles against
    ///   the just-instantiated core instances, and emits an
    ///   [`ExportBindingKind::Local`].
    /// - The export's func-space entry has `Origin::Alias(...)` and the
    ///   alias is `InstanceExport { sort: Func, instance, name }` — the
    ///   export is a projection out of a nested-component instance
    ///   (M7 composition). Bind time locates the corresponding
    ///   [`RuntimeInstance`] in `nested_instances`, checks that the
    ///   nested instance exports the projected name, and emits an
    ///   [`ExportBindingKind::Delegate`]. The actual call is driven by
    ///   the nested instance's own `call_export` when invoked.
    pub(crate) fn try_bind_export(
        &mut self,
        component: &Component,
        export: &wasmcm_ir::Export,
        core_instances: &[RuntimeCoreInstance],
        nested_instances: &[RuntimeInstance],
        imports: &BTreeMap<String, RefImportSource<'_>>,
    ) -> Result<Option<(String, ExportBinding)>, RuntimeError> {
        match export.target {
            SortIdx::Func(func_idx) => {
                let resolved = component.funcs.get(func_idx.0 as usize).ok_or_else(|| {
                    RuntimeError::Unsupported(
                        "export references a func index outside the func space".into(),
                    )
                })?;
                match resolved.origin {
                    Origin::Canon(canon_ordinal) => self
                        .bind_local_export(component, export, canon_ordinal, core_instances)
                        .map(Some),
                    Origin::Alias(alias_idx) => Self::try_bind_delegate_export(
                        component,
                        export,
                        alias_idx,
                        nested_instances,
                    ),
                    Origin::Import(import_ordinal) => Self::try_bind_imported_func_export(
                        component,
                        export,
                        import_ordinal,
                        imports,
                    ),
                    _ => Ok(None),
                }
            }
            SortIdx::Instance(instance_idx) => {
                Self::try_bind_instance_export(component, export, instance_idx.0, nested_instances)
            }
            _ => Ok(None),
        }
    }

    /// Wall 11: bind a func-typed export whose `Origin::Import` traces
    /// back to a component-level import satisfied by
    /// [`RefImportSource::Func`]. The wit-bindgen 0.36 shim-component
    /// pattern emits this shape — the shim imports
    /// `import-func-<name>` (Func-typed) and re-exports it under an
    /// interface-conventional name (`now`, `resolution`, ...). The
    /// outer that instantiates the shim supplies the underlying
    /// callable via the canon-lift-arg wire; here we lift that
    /// callable into an [`ExportBindingKind::ImportedFunc`] so a
    /// downstream canon-lower target walker (`synthesize_canon_lower_func`)
    /// can pull the handle out via
    /// [`RuntimeInstance::imported_func_handle`].
    ///
    /// Non-`RefImportSource::Func` satisfiers (HostCallback,
    /// Instance-backed, Type-backed) don't have a per-name callable to
    /// bind here; we return `Ok(None)` so those exports simply stay
    /// unbound at this milestone. That preserves the pre-Wall-11
    /// silent-skip behaviour for shapes we don't yet close, while
    /// letting the Wall-11-covered shape produce a callable.
    pub(crate) fn try_bind_imported_func_export(
        component: &Component,
        export: &wasmcm_ir::Export,
        import_ordinal: u32,
        imports: &BTreeMap<String, RefImportSource<'_>>,
    ) -> Result<Option<(String, ExportBinding)>, RuntimeError> {
        let imp = component
            .imports
            .get(import_ordinal as usize)
            .ok_or_else(|| {
                RuntimeError::Unsupported(alloc::format!(
                    "export '{name}' re-exports import ordinal #{import_ordinal} which is \
                 outside the component's import list",
                    name = export.name.name,
                ))
            })?;
        let import_name = imp.name.name.as_ref();
        let Some(source) = imports.get(import_name) else {
            // Missing import satisfaction would already have been
            // caught by validate_ref_imports; if we get here with no
            // entry, silently skip binding this export.
            return Ok(None);
        };
        match source {
            RefImportSource::Func {
                handle,
                func_ty,
                canon_opts,
                canon_opts_err,
            } => {
                // Wall 11 (call_export routing): materialise a full
                // LocalBinding view when the outer resolved canon opts
                // for this canon-lift arg. That view carries the
                // memory/realloc/string-encoding the outer's canon-lift
                // declared, letting `call_export_core` drive the shim's
                // re-export through the ordinary lower/call/lift
                // pipeline. Adapter + marshal_plan are intentionally
                // left off — the shim binding is a hop, not a
                // long-lived compile-cache target, and the R1 adapter
                // generator needs a canonical opts-owning site the
                // shim's re-export doesn't provide (adapter caching
                // keys on the compile-time-recognisable canon-lift the
                // outer already owns, not the shim's forward). The
                // interpreter walker's byte-identical output covers
                // this hop.
                //
                // Prefer the shim's OWN ascribed func-type over the
                // outer canon-lift's — the shim's export
                // `(func $f) (func (type $T))` ascription references
                // shim-local type indices, and the marshalling code
                // resolves `ValType::Ref(TypeIdx)` against `self.component`
                // (the shim). Falling back to the outer's stored
                // func_ty would leave `Ref(TypeIdx(N))` payloads
                // pointing into the outer's type space, where they
                // resolve to different types (typically a `TypeDef::Func`
                // rather than a `TypeDef::Defined`), tripping the
                // marshaller with a "type index N does not resolve to
                // a defined value type" diagnostic. Structural
                // equivalence between the two func_types is guaranteed
                // by the component-model's subtyping wire at
                // instantiate time; using the shim's is a scope-swap,
                // not a semantic change. When the ascription is
                // missing (rare for wit-bindgen output but permitted
                // by the component-model IR) we fall back to the
                // outer's func_ty — the marshalling may still refuse
                // aggregate shapes, but scalar-only re-exports keep
                // working.
                let effective_func_ty: FuncType = shim_ascribed_func_type(component, export)
                    .cloned()
                    .unwrap_or_else(|| func_ty.clone());
                let local = canon_opts.map(|opts| LocalBinding {
                    core_func: *handle,
                    func_ty: effective_func_ty.clone(),
                    signature: SignatureCache::from_func_type(&effective_func_ty),
                    canon_opts: opts,
                    adapter: GeneratedAdapter::NotAttempted,
                    marshal_plan: None,
                });
                let local_err = if local.is_none() {
                    canon_opts_err.clone()
                } else {
                    None
                };
                Ok(Some((
                    export.name.name.to_string(),
                    ExportBinding {
                        kind: ExportBindingKind::ImportedFunc(ImportedFuncBinding {
                            handle: *handle,
                            func_ty: effective_func_ty,
                            local,
                            local_err,
                        }),
                    },
                )))
            }
            RefImportSource::HostCallback { .. }
            | RefImportSource::Instance(_)
            | RefImportSource::Type { .. } => Ok(None),
        }
    }

    /// Wall 7b: bind an instance-typed export by walking the target
    /// instance ordinal back to a nested-component
    /// [`RuntimeInstance`] materialised earlier in the same
    /// instantiation pass. Emits [`ExportBindingKind::Instance`]
    /// carrying the nested-instance ordinal. Non-nested-component
    /// backings (an instance sourced from an outer alias, an as-yet-
    /// unsupported `Origin::Import` on the instance space, …) surface
    /// as [`RuntimeError::Unsupported`] with a diagnostic that
    /// pinpoints the offending arm.
    pub(crate) fn try_bind_instance_export(
        component: &Component,
        export: &wasmcm_ir::Export,
        instance_ordinal: u32,
        nested_instances: &[RuntimeInstance],
    ) -> Result<Option<(String, ExportBinding)>, RuntimeError> {
        // Wall 3 (M7 alias follow-through): use the path-aware
        // resolver so `alias export instance` chains project into the
        // sibling's own instance-typed exports rather than tripping
        // the direct-`Origin::Definition`-only refusal. The projection
        // chain flows into `InstanceExportBinding` where
        // `RuntimeInstance::project_instance_export` composes it with
        // the caller's `<iface>.<inner>` request at call time.
        let NestedInstancePath {
            nested_idx,
            projection,
        } = resolve_instance_ordinal_to_nested_path(component, instance_ordinal)?;
        if nested_instances.get(nested_idx).is_none() {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "instance-typed export '{name}' references nested component instance \
                 #{nested_idx} which was not materialised (component-instance list mismatch)",
                name = export.name.name,
            )));
        }
        Ok(Some((
            export.name.name.to_string(),
            ExportBinding {
                kind: ExportBindingKind::Instance(InstanceExportBinding {
                    nested_idx,
                    projection,
                }),
            },
        )))
    }

    /// Bind a `Local`-flavoured canon-lift export. Split out of
    /// [`Self::try_bind_export`] so the delegate branch stays isolated.
    pub(crate) fn bind_local_export(
        &mut self,
        component: &Component,
        export: &wasmcm_ir::Export,
        canon_ordinal: u32,
        core_instances: &[RuntimeCoreInstance],
    ) -> Result<(String, ExportBinding), RuntimeError> {
        let canon = component.canon.get(canon_ordinal as usize).ok_or_else(|| {
            RuntimeError::Unsupported("export's canon ordinal is outside the canon space".into())
        })?;
        let Canon::Lift {
            core_func,
            opts,
            ty,
        } = canon
        else {
            return Err(RuntimeError::Unsupported(
                "component func's canon entry is not a lift".into(),
            ));
        };

        // Cross-check the export's ascribed type against the canon
        // lift's target type (M3 review finding P1 #11). An
        // `ascribed = None` export is fine — the runtime uses the
        // canon lift's declared type directly. When both are present
        // and disagree, that's a validator-side inconsistency and we
        // refuse to bind the export.
        let export_declared = export_ascribed_func_type(export);
        if let Some(declared) = export_declared {
            if declared != *ty {
                return Err(RuntimeError::TypeMismatch {
                    export_declared: Some(declared),
                    canon_target: *ty,
                });
            }
        }

        let func_handle = self.resolve_canon_lift_target(component, *core_func, core_instances)?;
        // Resolve typeidx through the per-sort resolution table
        // (types_by_idx) — the producer vector `component.types` only
        // holds direct definitions, whereas the typeidx space also
        // accumulates entries introduced by imports / aliases /
        // component-level exports (see M4 review). Definition(k) points
        // back into `component.types[k]`.
        let func_ty = resolve_type_def(component, *ty)
            .and_then(|def| match def {
                TypeDef::Func(f) => Some(f),
                _ => None,
            })
            .ok_or_else(|| {
                RuntimeError::Unsupported(
                    "canon lift's ty index does not point at a func type".into(),
                )
            })?
            .clone();

        let canon_opts =
            self.resolve_canon_opts(component, opts, core_instances, &func_ty, component)?;

        let adapter = self.try_generate_adapter(component, &func_ty, opts, func_handle);

        // M10 R3 (ADR-007): precompile a marshal plan for the covered
        // surface (scalar / record / tuple / enum / flags / own /
        // borrow — no memory-mode, no variant/option/result payloads).
        // When the plan is present the call-time dispatch bypasses the
        // interpreter's recursive walker in `marshal::lower_flat_value`
        // / `lift_flat_value`. When it's `None` (or `Err`), the
        // interpreter path remains authoritative — no behaviour change,
        // just no speedup. Plan build errors are downgraded to `None`
        // so a genuinely broken IR does not silently prevent the
        // interpreter from ever running. Honours the
        // [`Runtime::plan_enabled`] toggle so bench harnesses can
        // isolate the plan's contribution.
        let marshal_plan = if self.plan_enabled {
            plan::MarshalPlan::try_build(component, &func_ty)
                .unwrap_or(None)
                .map(Arc::new)
        } else {
            None
        };

        let name = export.name.name.to_string();
        Ok((
            name,
            ExportBinding {
                kind: ExportBindingKind::Local(LocalBinding {
                    core_func: func_handle,
                    func_ty: func_ty.clone(),
                    signature: SignatureCache::from_func_type(&func_ty),
                    canon_opts,
                    adapter,
                    marshal_plan,
                }),
            },
        ))
    }

    /// M10 R1: attempt to generate + compile a canon-lift adapter for
    /// this export's `(func_ty, canon_opts)` tuple.
    ///
    /// The heavy lifting lives in
    /// [`wasmcm_adapter_gen::generate_lift_adapter`]; this method wires
    /// it in via a [`ComponentTypeResolver`] shim and threads the
    /// resulting bytes through [`HostEngine::compile`] with a
    /// runtime-level cache so shape-identical exports across multiple
    /// components / instances re-use one compilation.
    ///
    /// Returns:
    /// - [`GeneratedAdapter::NotAttempted`] when the runtime's
    ///   [`AdapterPolicy`] is [`AdapterPolicy::Disabled`].
    /// - [`GeneratedAdapter::Compiled`] on success.
    /// - [`GeneratedAdapter::Deferred`] if the generator refuses
    ///   (memory-mode, deferred value family, unresolved ref) or if
    ///   the engine fails to compile the bytes.
    ///
    /// This method never surfaces an error to the caller — every
    /// failure mode is folded into [`GeneratedAdapter::Deferred`] so
    /// the runtime falls back to the interpreter silently. That
    /// mirrors the R1 design contract: the generated path is an
    /// *optimisation*, and the reference (interpreter) path stays
    /// authoritative.
    pub(crate) fn try_generate_adapter(
        &mut self,
        component: &Component,
        func_ty: &FuncType,
        opts: &CanonOpts,
        core_target: FuncHandle,
    ) -> GeneratedAdapter {
        if matches!(self.adapter_policy, AdapterPolicy::Disabled) {
            return GeneratedAdapter::NotAttempted;
        }

        // Eligibility gate: skip generation for any shape where the
        // runtime's interpreter path would take the memory-mode
        // branch — either because a value transitively needs guest
        // memory (string / list / error-context) OR because the
        // combined flat count exceeds `MAX_FLAT_PARAMS` /
        // `MAX_FLAT_RESULTS` and the params/results spill to a
        // realloc'd tuple.
        //
        // The R1 generator's flat-passthrough body emits an adapter
        // whose signature IS the flat form, which does not match the
        // core func's `(...) -> i32-pointer` signature in the spill
        // case. Skipping here keeps the cache honest — every entry
        // in the cache corresponds to a shape the R2 invocation path
        // can safely wire up.
        match func_signature_needs_memory(component, func_ty) {
            Ok(true) => {
                return GeneratedAdapter::Deferred {
                    reason: "func signature needs memory-mode marshalling; R2 covers this",
                };
            }
            Err(_) => {
                return GeneratedAdapter::Deferred {
                    reason: "could not decide memory-mode eligibility",
                };
            }
            Ok(false) => {}
        }

        // Fingerprint first so we can consult the cache before doing
        // the encode work. A `None` fingerprint means "shape carries a
        // ref we can't resolve" — fall back cleanly.
        let Some(fingerprint) = fingerprint_func_type(component, func_ty) else {
            return GeneratedAdapter::Deferred {
                reason: "func type carries an unresolvable type ref",
            };
        };
        // The cache is keyed on shape + direction + string-encoding —
        // NOT on the concrete target-func or post-return handles. Two
        // exports whose canon-lift for `add(u32, u32) -> u32` differ
        // only in which core-func index the target lives at share one
        // cached compilation.
        //
        // We deliberately do NOT include post-return in the key or in
        // the emitted body: the runtime still calls post-return
        // itself after the adapter returns (see call_export_core's
        // `post_return_ctx` block). Baking the post-return call into
        // the adapter would either double-fire it or force the
        // runtime to special-case the adapter path — neither pays for
        // itself at R1.
        let key = AdapterCacheKey {
            fingerprint,
            direction: AdapterDirection::Lift,
            has_post_return: false,
            string_encoding: string_encoding_tag(opts.string_encoding),
        };
        let module = if let Some(entry) = self.adapter_cache.get(&key) {
            entry.module
        } else {
            let resolver = ComponentTypeResolver(component);
            let bytes = match generate_lift_adapter(
                func_ty,
                &resolver,
                /* memory_idx     */ 0,
                /* realloc_idx    */ 0,
                /* post_return    */ None,
                /* core_target    */ 0,
                opts.string_encoding,
            ) {
                Ok(b) => b,
                Err(e) => {
                    return GeneratedAdapter::Deferred {
                        reason: gen_error_reason(&e),
                    };
                }
            };
            let Ok(m) = self.engine.compile(&bytes) else {
                return GeneratedAdapter::Deferred {
                    reason: "engine rejected the generated adapter bytes",
                };
            };
            self.adapter_cache
                .insert(key, AdapterCacheEntry { module: m });
            m
        };

        // The generator emits every adapter with `core_target_idx = 0`
        // so the target's import wire is always `wasmcm:adapter-poc /
        // f0`. Wire the actual target FuncHandle through the new
        // `ExternBinding::CoreFunc` — engines resolve this to a direct
        // cross-instance link (no host callback), so per-call cost
        // stays engine-native.
        let target_key = ImportKey {
            module: "wasmcm:adapter-poc".to_string(),
            name: "f0".to_string(),
        };
        let imports = [ExternImport {
            key: target_key,
            binding: ExternBinding::CoreFunc(core_target),
        }];
        let Ok(adapter_instance) = self.engine.instantiate(module, &imports) else {
            return GeneratedAdapter::Deferred {
                reason: "engine rejected the adapter instantiation (import wiring)",
            };
        };
        let Ok(Some(adapter_func)) = self
            .engine
            .instance_export_func(adapter_instance, "adapter")
        else {
            return GeneratedAdapter::Deferred {
                reason: "adapter instance did not expose the `adapter` export",
            };
        };
        GeneratedAdapter::Compiled {
            module,
            adapter_instance,
            adapter_func,
        }
    }

    /// Bind an export whose func-space entry is `Origin::Alias(...)`.
    ///
    /// The only shape we recognise for M7 is
    /// `Alias::InstanceExport { sort: Func, instance, name }` naming a
    /// component-level instance that resolves to a
    /// [`ComponentInstance::Instantiate`] entry — i.e. a nested
    /// component we already materialised as a
    /// [`RuntimeInstance`]. Anything else (outer aliases into the
    /// enclosing scope, aliases through as-yet-unsupported
    /// component-instance flavours, non-func projections) returns
    /// [`RuntimeError::Unsupported`] with a diagnostic that pinpoints
    /// the offending arm.
    pub(crate) fn try_bind_delegate_export(
        component: &Component,
        export: &wasmcm_ir::Export,
        alias_idx: u32,
        nested_instances: &[RuntimeInstance],
    ) -> Result<Option<(String, ExportBinding)>, RuntimeError> {
        let alias = component.aliases.get(alias_idx as usize).ok_or_else(|| {
            RuntimeError::Unsupported("export alias index outside the alias space".into())
        })?;
        let (sort, instance, name_id) = match alias {
            Alias::InstanceExport {
                sort,
                instance,
                name,
            } => (*sort, *instance, *name),
            Alias::CoreInstanceExport { .. } => {
                return Err(RuntimeError::Unsupported(
                    "component-level export cannot alias through a core-instance export".into(),
                ));
            }
            Alias::Outer { .. } => {
                return Err(RuntimeError::Unsupported(
                    "component-level export aliased via `alias outer` at M7 (only nested \
                     instance-export projections are wired)"
                        .into(),
                ));
            }
        };
        if !matches!(sort, SortTag::Func) {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "component-level export delegates through alias with unsupported sort \
                 {sort:?} (only Func is wired at M7)"
            )));
        }
        let nested_idx = resolve_instance_ordinal_to_nested_idx(component, instance)?;
        let nested = nested_instances.get(nested_idx).ok_or_else(|| {
            RuntimeError::Unsupported(alloc::format!(
                "export alias references nested component instance #{nested_idx} which was \
                 not materialised (component-instance list mismatch)"
            ))
        })?;
        let projected_name = component.strings.get(name_id).ok_or_else(|| {
            RuntimeError::Unsupported(
                "alias projected export name missing from the string table".into(),
            )
        })?;
        if !nested.exports.contains_key(projected_name) {
            return Err(RuntimeError::ImportedExportMissing {
                import_name: export.name.name.to_string(),
                export_name: projected_name.into(),
            });
        }
        let outer_name = export.name.name.to_string();
        Ok(Some((
            outer_name,
            ExportBinding {
                kind: ExportBindingKind::Delegate(DelegateBinding {
                    nested_idx,
                    export_name: projected_name.into(),
                }),
            },
        )))
    }
}
