//! Probe test: instantiate the WAC-plug composed
//! `inflect.adopt.wasm` — cognition's inflect component composed with
//! the wasi-rs shim stack (io + cli + clocks + random + filesystem) —
//! through the runtime with HostCallback-backed providers for its
//! remaining imports.
//!
//! Self-skips when the sibling cognition workspace has not built the
//! composed artifact
//! (`../cognition/target/wasm32-wasip1/release/inflect.adopt.wasm`
//! or a `WASMCM_INFLECT_ADOPT` env override).
//!
//! # Purpose
//!
//! Pin the multi-shim WAC composition trap where
//! `flatten_vt_local` / `scalar_kind_of` picked the OUTER component's
//! resource-typed `TypeIdx(k)` in preference to the interface's
//! *local* `TypeIdx(k)` — the numeric collision between outer
//! resources at low ordinals and an interface body's inline
//! list / result / variant slots at those same ordinals produced a
//! `CoreFunc` handle whose stored `FuncType` mismatched the shim
//! module's declared import.
//!
//! Reproducer traps at instantiate-time with a
//! `RuntimeError::Unsupported` naming the specific bag-of-exports
//! entry whose flat sig disagreed with the target module import.
//! Post-fix the local override wins and the walkers reach the
//! correct flat form; the test asserts that whatever error surfaces
//! from `instantiate_with_imports` is NOT that specific mismatch
//! (i.e. the local-vs-outer routing bug is closed).
//!
//! Downstream errors past this specific bug are separate M7 gaps
//! (retptr-protocol for memory-mode canon-lower results, nested-
//! component Alias-into-instance-space, cross-scope type ordinal
//! passing at nested-Instantiate wall) — those keep the probe from
//! reaching `Ok(_)` on the composed inflect fixture, but they are
//! outside the scope of this fix.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_canonical::ComponentValue;
use wasmcm_parser::parse;
use wasmcm_runtime::{HostCallbackDispatch, HostProviderId, ImportedInstance, Runtime};

const ENV_KEY: &str = "WASMCM_INFLECT_ADOPT";
const FALLBACK: &str =
    "/Users/zacharywhitley/git/cognition/target/wasm32-wasip1/release/inflect.adopt.wasm";

fn adopt_blob_path() -> Option<PathBuf> {
    if let Ok(v) = std::env::var(ENV_KEY) {
        let p = PathBuf::from(v);
        return if p.is_file() { Some(p) } else { None };
    }
    let p = PathBuf::from(FALLBACK);
    if p.is_file() {
        Some(p)
    } else {
        None
    }
}

fn ok_empty_dispatch() -> HostCallbackDispatch {
    Arc::new(|_idx: u32, _args: &[ComponentValue]| Ok(vec![]))
}

#[test]
fn inflect_adopt_flat_classification_honours_interface_local_overrides() {
    let Some(path) = adopt_blob_path() else {
        eprintln!(
            "SKIP: inflect.adopt.wasm fixture not present at {FALLBACK} \
             (set {ENV_KEY} to override)"
        );
        return;
    };
    let bytes = std::fs::read(&path).expect("read inflect.adopt.wasm");
    let component = parse(&bytes).expect("parse inflect.adopt.wasm");
    let engine = WasmtimeCoreEngine::new().expect("engine");
    let mut rt = Runtime::new(engine);

    // Stub providers — the probe never invokes them; every interface
    // returns an empty result vector. The dispatchers exist so
    // instantiate-time validation has something to bind against.
    let mut imports: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    imports.insert(
        "wasip2:host/primitives@0.1.0".into(),
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(1),
            num_funcs: 19,
            dispatch: ok_empty_dispatch(),
            memory: None,
        },
    );
    imports.insert(
        "host:onnx-runtime/runtime@0.1.0".into(),
        ImportedInstance::HostCallback {
            provider_id: HostProviderId(2),
            num_funcs: 3,
            dispatch: ok_empty_dispatch(),
            memory: None,
        },
    );
    for (name, provider_id) in [
        ("wasi:cli/terminal-input@0.2.3", 3),
        ("wasi:cli/terminal-output@0.2.3", 4),
    ] {
        imports.insert(
            name.into(),
            ImportedInstance::HostCallback {
                provider_id: HostProviderId(provider_id),
                num_funcs: 0,
                dispatch: ok_empty_dispatch(),
                memory: None,
            },
        );
    }
    for (name, provider_id) in [
        ("wasi:cli/terminal-stdin@0.2.3", 5),
        ("wasi:cli/terminal-stdout@0.2.3", 6),
        ("wasi:cli/terminal-stderr@0.2.3", 7),
    ] {
        imports.insert(
            name.into(),
            ImportedInstance::HostCallback {
                provider_id: HostProviderId(provider_id),
                num_funcs: 1,
                dispatch: ok_empty_dispatch(),
                memory: None,
            },
        );
    }

    let result = rt.instantiate_with_imports(Arc::new(component), imports);
    match result {
        Ok(_) => {
            // Instantiation reached the end. Nothing to assert
            // beyond the survival — the point is that the specific
            // local-vs-outer flat-classification collision no longer
            // trips.
        }
        Err(e) => {
            let msg = alloc_string(&e);
            // The pre-fix trap for the local-vs-outer collision has
            // the shape: bag entry '<N>' (a canon-lower into an
            // instance-typed interface import) stores a `[I32, I32]`
            // FuncType where the module declared `[I32, I32, I32]`,
            // because `flatten_vt_local` / `scalar_kind_of` walked
            // through the OUTER component's Resource TypeIdx at the
            // same ordinal instead of the interface body's local
            // list<u8> / result<u32, host-error> / … slot.
            //
            // Post-fix the walkers honour the local override, so
            // whatever surfaces here MUST NOT be that specific
            // collision. Downstream errors (memory-mode retptr,
            // nested-Alias instance-space, cross-scope type ordinal
            // pass-through) are separate M7 gaps and are permitted.
            assert!(
                !msg.contains("declared FuncType FuncType { params: [I32, I32, I32], results: [] } but the bag-of-exports source picked a CoreFunc handle whose stored FuncType is FuncType { params: [I32, I32], results: [] }"),
                "the local-vs-outer flat-classification collision returned — \
                 canon-lower into an instance-typed interface import is still \
                 walking the OUTER component's resource slot instead of the \
                 interface body's local type override:\n{msg}"
            );
            // Wall 2: `validate_ref_imports` used to bounds-check a
            // producer-space `TypeIdx` against the *nested consumer's*
            // unrelated `types_by_idx`, spuriously refusing valid
            // outer ordinals with "is satisfied by a type ordinal
            // #<n> that is outside the enclosing component's type
            // space". The wac composition surfaces this on the
            // `import-type-input-stream` slot at outer type #37.
            // Post-fix, the check runs against the producer's type
            // space (carried on the `RefImportSource::Type` variant),
            // so this specific refusal no longer appears.
            assert!(
                !msg.contains(
                    "is satisfied by a type ordinal #37 that is outside the enclosing \
                     component's type space"
                ),
                "wall 2 regression — `validate_ref_imports` is still bounds-checking a \
                 producer-space `TypeIdx` against the nested consumer's type space:\n{msg}"
            );
            // Wall 3: `resolve_instance_ordinal_to_nested_idx` used to
            // refuse `Origin::Alias(_)` on instance-space ordinals with
            // the "only Definition (via ComponentInstance::Instantiate)
            // is wired at M7" diagnostic. The wac shim composition
            // surfaces this whenever an outer component re-exports a
            // nested interface via `alias export instance` — for the
            // adopt fixture that hit at instance-space ordinal #8 /
            // Alias(3). Post-fix the resolver follows the alias chain
            // through the sibling's own instance-typed exports (via
            // `resolve_instance_ordinal_to_nested_path`) and the
            // `InstanceExportBinding` records the projection for
            // `project_instance_export` to compose with the caller's
            // inner name.
            assert!(
                !msg.contains(
                    "only Definition (via ComponentInstance::Instantiate) is wired at M7"
                ),
                "wall 3 regression — `resolve_instance_ordinal_to_nested_idx` is still \
                 refusing `Origin::Alias(_)` on instance-space ordinals; \
                 `try_bind_instance_export` needs the path-aware resolver to bind aliased \
                 instance-typed exports:\n{msg}"
            );
            // Wall 4: `synthesize_canon_lower_func`'s Instance-backed
            // arm used to fail immediately when the caller-supplied
            // shim instance did not bind `projected_name` as a
            // top-level [`ExportBindingKind::ImportedFunc`]. The
            // wac-composed multi-shim shape (a wasi-rs big shim
            // hosting per-interface sub-shims) leaves the projected
            // func one instance-typed re-export hop deeper — the
            // outer alias-projection was returning the higher-level
            // shim (with the interface names still as top-level
            // Instance re-exports) instead of the deepest sub-shim.
            // Post-fix `resolve_component_arg_source` applies the
            // recorded projection chain when handing out
            // `RefImportSource::Instance` sources, and the Instance
            // arm gained a fallback walk through the shim's own
            // instance-typed re-exports — so the wac shim's
            // `get-stderr` resolves through Wall 11 without
            // surfacing this refusal.
            assert!(
                !msg.contains(
                    "is not bound as an ImportedFunc — the shim's re-export shape does \
                     not match Wall 11's supported arm"
                ),
                "wall 4 regression — `synthesize_canon_lower_func`'s Instance-backed \
                 arm is still refusing the wac-composed shim's projected func; the \
                 alias-projection needs to apply the recorded projection chain (or the \
                 Instance arm needs to walk the shim's own instance-typed re-exports) \
                 so the deepest sub-shim's ImportedFunc binding is reachable:\n{msg}"
            );
            // Wall 6: `synthesize_canon_lower_func`'s Instance-backed
            // arm used to hand the wac shim's `imported_func_handle`
            // handle back to the caller unchanged. That handle was
            // materialised on the source side by a canon-*lift* — its
            // core signature is `flatten_functype(_, _, 'lift')`.
            // The current canon-lower expects
            // `flatten_functype(_, _, 'lower')`. Those agree for
            // scalars and for aggregates whose flat results fit inside
            // `MAX_FLAT_RESULTS`, but diverge whenever the CM signature
            // spills a result through the retptr rule (lift returns
            // the retptr, lower accepts it as a trailing param). The
            // pre-fix wire surfaced this as a generic bag-of-exports
            // `declared FuncType { params: [I32], results: [] } but
            // the bag-of-exports source picked a CoreFunc handle whose
            // stored FuncType is FuncType { params: [], results:
            // [I32] }` — the swapped-direction shape at core-instance
            // #23 import #15 (:: '15'), which is the wac-composed
            // `wasi:cli/environment` shim's `get-environment`
            // re-export.
            //
            // Post-fix the Instance arm computes the lower shape,
            // compares it to the shim handle's actual core sig, and
            // refuses cleanly at synth time (naming the wac boundary)
            // when the two disagree; the sandwich / scalar path still
            // short-circuits with the raw handle.
            assert!(
                !msg.contains(
                    "declared FuncType FuncType { params: [I32], results: [] } but the \
                     bag-of-exports source picked a CoreFunc handle whose stored FuncType \
                     is FuncType { params: [], results: [I32] }"
                ),
                "wall 6 regression — the Instance-arm of \
                 `synthesize_canon_lower_func` is again handing a raw shim handle \
                 through when its core signature is the lift shape but the current \
                 canon-lower needs the lower shape (memory-mode retptr direction \
                 mismatch); the arm needs to compare shapes and refuse cleanly \
                 (or emit a lift-to-lower adapter) so the wac composition boundary \
                 is named at synth time rather than surfacing anonymously at \
                 core-instance instantiate time:\n{msg}"
            );
            // Wall 8: `resolve_canon_opts` used to refuse a canon-lift
            // whose param / result signature walked through a type slot
            // whose origin was `Alias::Outer { sort: Type, count: 0 }`
            // or `Alias::InstanceExport { sort: Type, .. }` — the outer
            // component's `types_by_idx` shape wit-bindgen mints when
            // an interface's func signature transitively `use
            // pkg:iface.{some-type}`s at the enclosing scope. The
            // pre-cleanup `flatten_vt` / `type_needs_memory` routed
            // through `resolve_type_def` (`Origin::Definition`-only)
            // and refused with "value type references type index N
            // (origin=Alias(K)) which resolve_type_def cannot follow".
            // The bind-time refusal downgraded the shim's
            // `ImportedFuncBinding.local` to `None`, which cascaded
            // into the Wall 7 adapter synthesizer's refusal for every
            // wac-composed shape whose LIFT side needed OUTER memory
            // (the `descriptor.stat` case surfaced it first). Post-fix
            // `flatten_vt` delegates to `flatten_vt_local(None, ...)`
            // and `type_needs_memory` chases through
            // `resolve_type_def_through_aliases`, so the pre-fix Wall
            // 7 refusal for `descriptor.stat` no longer appears.
            assert!(
                !msg.contains(
                    "[method]descriptor.stat' has core signature FuncType { params: [I32], \
                     results: [I32] }"
                ) || !msg.contains(
                    "ImportedFuncBinding.local` did not carry resolvable canon opts"
                ),
                "wall 8 regression — `resolve_canon_opts` is again refusing a canon-lift \
                 whose param/result signature transitively walks through an outer-alias or \
                 instance-export-alias type slot; the `flatten_vt` / `type_needs_memory` \
                 walks need to chase alias chains (Wall 8 landing) so the shim's \
                 `ImportedFuncBinding.local` receives resolvable canon opts and Wall 7's \
                 lift-to-lower adapter can marshal the memory-mode retptr direction \
                 across:\n{msg}"
            );
        }
    }
}

fn alloc_string<T: core::fmt::Debug>(t: &T) -> String {
    format!("{t:?}")
}
