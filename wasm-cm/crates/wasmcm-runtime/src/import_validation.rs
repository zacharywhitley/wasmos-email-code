//! `Runtime::validate_ref_imports` — extern-type validation for
//! caller-supplied `RefImportSource` maps.
//!
//! Extracted from `runtime_impl.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4
//! (post-lib.rs split — this is the second-pass sibling extraction
//! from the residual `Runtime<E>` impl block). Mechanical move only;
//! no logic changes.
//!
//! The extracted fn was `fn validate_ref_imports` (private to the
//! Runtime<E> impl). Cross-module `Self::validate_ref_imports(...)`
//! call sites in `runtime_impl.rs` require crate-visible bodies now
//! that the impl lives in a different module, so the method is
//! promoted to `pub(crate)`. No external-visible API change — the
//! fn was never `pub`.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;

use wasmcm_host_api::HostEngine;
use wasmcm_ir::{Component, ExternType};

use crate::type_resolve::resolve_instance_type_func_count;
use crate::{RefImportSource, Runtime, RuntimeError};

impl<E: HostEngine> Runtime<E> {
    /// Validate every entry in `component.imports` has a matching
    /// entry in the caller-supplied map, and (for
    /// [`RefImportSource::Instance`] slots) that the supplied
    /// instance actually exports something under the same wire name.
    ///
    /// For [`RefImportSource::HostCallback`] slots (Wall 2) the
    /// runtime accepts both func-typed and instance-typed component
    /// imports — the callback dispatcher advertises `num_funcs` at
    /// bind time and the runtime does not otherwise introspect the
    /// interface's shape at validation time.
    ///
    /// For [`RefImportSource::Type`] slots (Wall 7a) the runtime
    /// accepts type-typed imports — the supplied `TypeIdx` is
    /// bounds-checked against the enclosing component's type space
    /// but no subtype check against the declared [`wasmcm_ir::TypeBound`] is
    /// performed at this wall (identity-only). Any other extern-type
    /// on the Type source (Func / Instance / …) is refused because
    /// the runtime has no way to conjure a callable func / instance
    /// out of a bare type reference.
    ///
    /// Every other extern-type (component / core-module / value /
    /// non-type Type source combinations …) still lands as
    /// [`RuntimeError::Unsupported`] for both flavours; wiring them
    /// belongs to the same round that closes the canon-lower ⇒
    /// callback dispatch path.
    ///
    /// Instance-typed imports satisfied by [`RefImportSource::Instance`]
    /// remain rejected as before — an already-instantiated
    /// [`crate::RuntimeInstance`] does not (at this milestone) surface an
    /// interface-level bag-of-exports view the runtime could shape-
    /// check against; that arm's landing is orthogonal.
    pub(crate) fn validate_ref_imports(
        component: &Component,
        imports: &BTreeMap<String, RefImportSource<'_>>,
    ) -> Result<(), RuntimeError> {
        for imp in &component.imports {
            let name = imp.name.name.as_ref();
            let provided = match imports.get(name) {
                Some(src) => src,
                // Extern-type imports (e.g. `(import "message" (type (eq
                // TypeIdx(_))))` — emitted by `cargo component build` from
                // any world-level `use <iface>.{<types>...}` clause) are
                // identity-only per the Wall 7a documentation above: no
                // runtime handle is needed, only a compile-time equality
                // assertion the runtime doesn't yet enforce. Callers that
                // uniformly build HostCallback slots (the runtime-guest
                // harness at `crates/wasmcm-runtime-guest/src/exports.rs`
                // is the primary one) would otherwise be forced to
                // register a stub HostCallback for every type import. Skip
                // the UnsatisfiedImport gate for this case so the caller
                // may omit the entry entirely — the corresponding
                // HostCallback-satisfies-Type arm below still accepts an
                // explicitly-registered stub when a caller chooses to
                // supply one.
                None if matches!(imp.ty, ExternType::Type(_)) => continue,
                // Type-only instance imports (e.g. WIT interface
                // `tegmentum:tpm/types@0.1.0` — records + aliases +
                // abstract resource stubs, zero function exports) are
                // architecturally equivalent to `ExternType::Type` from
                // the runtime's dispatch perspective: the guest can
                // reference the types structurally but has no functions
                // to CALL, so no caller-supplied bag-of-exports is
                // needed. Skip the UnsatisfiedImport gate for the same
                // reason as the `Type(_)` arm above (roadmap-post-
                // second-adapter §A2). Instance-typed imports that DO
                // declare function exports still land as
                // `UnsatisfiedImport` — a real caller-supplied source
                // is required for those.
                None if matches!(imp.ty, ExternType::Instance(idx)
                    if resolve_instance_type_func_count(component, idx) == Some(0)) =>
                {
                    continue;
                }
                None => {
                    return Err(RuntimeError::UnsatisfiedImport { name: name.into() });
                }
            };
            // The Instance/Instance and HostCallback/Instance arms
            // both have empty validation bodies — clippy would fold
            // them, but they land here for different documented
            // reasons (Wall 10a alias projection versus Wall 2 opaque
            // callback), so keep them split.
            #[allow(clippy::match_same_arms)]
            match (provided, &imp.ty) {
                (RefImportSource::Instance(inst), ExternType::Func(_)) => {
                    if !inst.exports.contains_key(name) {
                        return Err(RuntimeError::ImportedExportMissing {
                            import_name: name.into(),
                            export_name: name.into(),
                        });
                    }
                }
                (RefImportSource::Instance(_), ExternType::Instance(_)) => {
                    // Wall 10a landed Origin::Import + Origin::Alias
                    // routing on the outer instance-space; the sandwich
                    // composition uses the alias branch to project the
                    // provider's exported interface into the app's
                    // instantiate-arg map, arriving here as a
                    // `RefImportSource::Instance(projected)`. Wall 11
                    // is what wires the downstream canon-lower target
                    // to walk that projected instance's exports — see
                    // `synthesize_canon_lower_func`'s Instance branch —
                    // and it stays gated by a companion binding-kind
                    // extension that lets shim components re-export
                    // an `Origin::Import` func directly. We accept the
                    // wiring here so the eventual diagnostic points at
                    // the canon-lower site instead of at this
                    // validator arm.
                }
                (
                    RefImportSource::HostCallback { .. },
                    ExternType::Func(_) | ExternType::Instance(_),
                ) => {
                    // HostCallback slots accept func-typed and
                    // instance-typed imports. The callback's declared
                    // `num_funcs` will be bounds-checked at dispatch
                    // time; here we only cross-check the caller
                    // named a declared import. No exports-map check
                    // is available (or needed) — the callback owns
                    // the shape opaquely.
                }
                (RefImportSource::HostCallback { num_funcs, .. }, ExternType::Type(_)) => {
                    // Companion to the `None` skip above: if a caller
                    // (typically the runtime-guest harness, which builds
                    // a HostCallback for every entry in the caller's
                    // frame) DID register a slot against an extern-type
                    // import, accept it as satisfying identity-only.
                    // `num_funcs` must be zero — types declare no
                    // functions to dispatch, so any non-zero count is
                    // an API mistake worth surfacing rather than
                    // silently accepting.
                    if *num_funcs != 0 {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "component-level import '{name}' is an extern-type \
                             (identity-only, {:?}) but the caller-supplied HostCallback \
                             declared num_funcs = {n} > 0 — extern-type imports have no \
                             functions to dispatch, so the slot's function count must be 0",
                            imp.ty,
                            n = num_funcs,
                        )));
                    }
                }
                (
                    RefImportSource::Type {
                        type_idx,
                        enclosing_type_space_len,
                    },
                    ExternType::Type(_),
                ) => {
                    // Wall 7a: the shim-component pattern imports
                    // types (e.g. `import type-pollable (sub
                    // resource)`) that a nested-component
                    // Instantiate satisfies with a
                    // `SortIdx::Type(_)` arg. Identity check only —
                    // confirm the passed ordinal is in the *producer's*
                    // (outer's) type space. The nested component's own
                    // `types_by_idx` is an unrelated space: bounds-
                    // checking against it spuriously rejects valid
                    // outer ordinals whenever the outer's type space
                    // extends beyond the nested's (e.g. the multi-
                    // shim wac composition surfacing
                    // `import-type-input-stream`). A full subtype
                    // check against the declared TypeBound belongs to
                    // the same round that lands cross-component type
                    // equality.
                    if type_idx.0 as usize >= *enclosing_type_space_len {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "component-level import '{name}' is satisfied by a type ordinal \
                             #{tix} that is outside the producer (outer) component's \
                             type space (len = {producer_len})",
                            tix = type_idx.0,
                            producer_len = enclosing_type_space_len,
                        )));
                    }
                }
                (RefImportSource::Type { .. }, _) => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "component-level import '{name}' has extern-type ({:?}) but is \
                         satisfied by a Type ordinal — Type sources only satisfy Type \
                         imports (Wall 7a)",
                        imp.ty,
                    )));
                }
                (RefImportSource::Func { .. }, ExternType::Func(_)) => {
                    // Wall 11: a func-typed import satisfied by a direct
                    // FuncHandle (produced by the outer's
                    // `(with "import-func-<name>" (func $canon-lifted))`
                    // arg-resolution path). The handle is a concrete
                    // callable; downstream shape checking happens where
                    // the binding is consumed (canon-lower synthesis and
                    // `try_bind_imported_func_export`).
                }
                (RefImportSource::Func { .. }, _) => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "component-level import '{name}' has extern-type ({:?}) but is \
                         satisfied by a direct FuncHandle — Func sources only satisfy \
                         Func imports (Wall 11)",
                        imp.ty,
                    )));
                }
                (
                    _,
                    ExternType::Component(_)
                    | ExternType::CoreModule(_)
                    | ExternType::Value(_)
                    | ExternType::Type(_),
                ) => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "component-level import '{name}' has an extern-type \
                         ({:?}) that no ImportedInstance flavour wires at this milestone",
                        imp.ty,
                    )));
                }
            }
        }
        // Also flag caller-supplied imports that do not correspond to
        // any declared import — a silent-typo guard.
        let declared: BTreeSet<&str> = component
            .imports
            .iter()
            .map(|i| i.name.name.as_ref())
            .collect();
        for provided_name in imports.keys() {
            if !declared.contains(provided_name.as_str()) {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "caller supplied an ImportedInstance under name '{provided_name}' but the \
                     component declares no matching import"
                )));
            }
        }
        Ok(())
    }
}
