//! Real pass-through core module generator for adapter blobs.
//!
//! This mirrors the shape of `wit_component::dummy_module` but replaces
//! the `unreachable` export bodies with `call $imported_N` forwarding
//! and swaps the stub `cabi_realloc` for a working bump allocator so
//! the imported wrappers' canonical lowering steps (which allocate
//! into our linear memory when materializing list/string/record
//! results) can execute at runtime.
//!
//! Assumptions this generator relies on (all true for our adapters):
//!   * Every export function has an identically-shaped import.
//!     The world imports and exports the *same* interfaces with the
//!     same version and (via outer alias) the same resource identities.
//!   * ManglingAndAbi is Legacy(Sync); no async intrinsics.
//!   * Import and export core signatures for a given function match
//!     (Sync ABI, and the `resolve.wasm_signature(import_variant)` and
//!     `export_variant` agree in this configuration).
//!
//! Resource-handle translation: because our WIT world declares
//! `import wasi:io/streams; export wasi:io/streams;` with the same
//! resource type reached via `alias outer`, wit-component treats the
//! resource identities as the same at the component level. The core
//! module still receives distinct `[resource-drop]` / `[resource-new]`
//! / `[resource-rep]` intrinsic imports for the import-side and
//! export-side handle tables — but our forwarding never allocates a
//! new export-side handle. When an imported function returns an
//! *imported* handle, we return that i32 as the export result; when a
//! caller passes us an *export-side* handle, we pass it straight to
//! the imported function. Both paths rely on `alias outer` collapsing
//! the resource identity at the component boundary. Empirically this
//! is what wac-graph's rewiring already assumes and what `wasm-tools
//! validate` accepts.
//!
//! The bump allocator is deliberately simple: no free (grows the
//! memory monotonically) and single-page initial memory that expands
//! by `memory.grow` when needed. This is fine for adapter workloads
//! (short-lived call sequences bounded by a compose lifetime) but
//! would leak in a long-running host. See `adapter-synthesis.md`
//! §"Runtime pass-through" for how a real free-list would look; not
//! implementing that here because the crate's own tests never invoke
//! the composed components — they only validate the shape.

use wit_parser::abi::WasmType;
use wit_parser::{
    Alignment, ArchitectureSize, Function, LiftLowerAbi, ManglingAndAbi, Resolve,
    ResourceIntrinsic, SizeAlign, TypeDefKind, TypeId, WasmExport, WasmExportKind, WasmImport,
    WorldId, WorldItem, WorldKey,
};

/// Generates a forwarding core module for the given world. Returns
/// raw wasm bytes ready to be handed to `ComponentEncoder`.
pub fn forwarding_module(resolve: &Resolve, world: WorldId, mangling: ManglingAndAbi) -> Vec<u8> {
    // Sanity check — this generator only supports the sync Legacy ABI.
    // Async worlds retain the dummy_module fallback.
    match mangling {
        ManglingAndAbi::Legacy(LiftLowerAbi::Sync) => {}
        _ => return wit_component::dummy_module(resolve, world, mangling),
    }

    let world_ref = &resolve.worlds[world];
    let mut sizes = SizeAlign::default();
    sizes.fill(resolve);

    let mut wat = String::new();
    wat.push_str("(module\n");

    // Emit non-intrinsic imports with symbolic names so exports can
    // reference them by `call $forwarded_<key>`. Intrinsic imports
    // (resource drop/new/rep, post-return signatures) retain their
    // dummy_module shape — we never call them, but they must still be
    // declared so ComponentEncoder synthesizes matching wrappers.
    let mut counter: usize = 0;
    let mut import_names: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();

    for (name, import) in world_ref.imports.iter() {
        match import {
            WorldItem::Function(func) => {
                let sym = push_named_import(&mut wat, resolve, None, func, mangling, &mut counter);
                import_names.insert(func_key(None, &func.name), sym);
            }
            WorldItem::Interface { id: iface, .. } => {
                for (_, func) in resolve.interfaces[*iface].functions.iter() {
                    let sym = push_named_import(
                        &mut wat,
                        resolve,
                        Some(name),
                        func,
                        mangling,
                        &mut counter,
                    );
                    import_names.insert(func_key(Some(name), &func.name), sym);
                }
                for (_, ty) in resolve.interfaces[*iface].types.iter() {
                    push_imported_type_intrinsics(&mut wat, resolve, Some(name), *ty, mangling);
                }
            }
            WorldItem::Type { id, .. } => {
                push_imported_type_intrinsics(&mut wat, resolve, None, *id, mangling);
            }
        }
    }

    // Intrinsic imports for exported resources — declared but never
    // called by our forwarding bodies. wit-component synthesizes the
    // matching component-level canonical wrappers around them.
    for (name, export) in world_ref.exports.iter() {
        if let WorldItem::Interface { id: iface, .. } = export {
            for (_, ty) in resolve.interfaces[*iface].types.iter() {
                push_exported_type_intrinsics(&mut wat, resolve, Some(name), *ty, mangling);
            }
        }
    }

    // Exports: for each function, emit a body that forwards to the
    // matching import. For post-return exports, keep an empty body
    // (dummy_module shape) — the imported side's canonical wrapper
    // already reclaimed its own scratch and there's nothing to free
    // in our own memory beyond what the bump allocator ignores.
    for (name, export) in world_ref.exports.iter() {
        match export {
            WorldItem::Function(func) => {
                let key = func_key(None, &func.name);
                let import_sym = import_names.get(&key).map(|s| s.as_str());
                push_forwarding_export(
                    &mut wat, resolve, &sizes, None, func, mangling, import_sym,
                );
            }
            WorldItem::Interface { id: iface, .. } => {
                for (_, func) in resolve.interfaces[*iface].functions.iter() {
                    let key = func_key(Some(name), &func.name);
                    let import_sym = import_names.get(&key).map(|s| s.as_str());
                    push_forwarding_export(
                        &mut wat,
                        resolve,
                        &sizes,
                        Some(name),
                        func,
                        mangling,
                        import_sym,
                    );
                }
                for (_, ty) in resolve.interfaces[*iface].types.iter() {
                    push_exported_resource_dtor(&mut wat, resolve, name, *ty, mangling);
                }
            }
            WorldItem::Type { .. } => {}
        }
    }

    // Working memory + bump-allocator realloc. Start with 1 page and
    // grow on demand. See the module doc for why free is a no-op.
    let memory = resolve.wasm_export_name(mangling, WasmExport::Memory);
    wat.push_str(&format!("(memory (export {memory:?}) 1)\n"));
    wat.push_str("(global $bump (mut i32) (i32.const 1024))\n");
    let realloc = resolve.wasm_export_name(mangling, WasmExport::Realloc);
    wat.push_str(&format!(
        r#"(func $cabi_realloc (export {realloc:?}) (param $old_ptr i32) (param $old_size i32) (param $align i32) (param $new_size i32) (result i32)
  (local $addr i32)
  (local $need i32)
  ;; New size == 0 means free — no-op for our bump allocator.
  local.get $new_size
  i32.eqz
  if
    i32.const 0
    return
  end
  ;; Align the current bump pointer up to `$align`.
  global.get $bump
  local.get $align
  i32.const 1
  i32.sub
  i32.add
  local.get $align
  i32.const 1
  i32.sub
  i32.const -1
  i32.xor
  i32.and
  local.set $addr
  ;; Compute the required end address.
  local.get $addr
  local.get $new_size
  i32.add
  local.set $need
  ;; Grow memory if `$need` overflows current pages.
  block $ok
    local.get $need
    memory.size
    i32.const 16
    i32.shl
    i32.le_u
    br_if $ok
    local.get $need
    memory.size
    i32.const 16
    i32.shl
    i32.sub
    i32.const 65535
    i32.add
    i32.const 16
    i32.shr_u
    memory.grow
    i32.const -1
    i32.eq
    if
      unreachable
    end
  end
  ;; Advance the bump pointer and, if this is a realloc (old_ptr != 0),
  ;; copy the min(old_size, new_size) bytes over.
  local.get $need
  global.set $bump
  local.get $old_ptr
  i32.eqz
  if (result i32)
    local.get $addr
  else
    local.get $addr
    local.get $old_ptr
    local.get $old_size
    local.get $new_size
    i32.lt_u
    if (result i32)
      local.get $old_size
    else
      local.get $new_size
    end
    memory.copy
    local.get $addr
  end
)
"#
    ));

    let initialize = resolve.wasm_export_name(mangling, WasmExport::Initialize);
    wat.push_str(&format!("(func (export {initialize:?}))\n"));
    wat.push_str(")\n");

    match wat::parse_str(&wat) {
        Ok(bytes) => bytes,
        Err(e) => panic!(
            "forwarding_module wat parse failure:\n---\n{}\n---\nerror: {e}",
            wat
        ),
    }
}

/// Build a stable lookup key for `(interface, function name)` — the
/// import and export sides use the same key so forwarding can match.
fn func_key(interface: Option<&WorldKey>, name: &str) -> String {
    match interface {
        Some(key) => format!("{key:?}::{name}"),
        None => format!("::{name}"),
    }
}

fn push_named_import(
    wat: &mut String,
    resolve: &Resolve,
    interface: Option<&WorldKey>,
    func: &Function,
    mangling: ManglingAndAbi,
    counter: &mut usize,
) -> String {
    let sig = resolve.wasm_signature(mangling.import_variant(), func);
    let (module, name) = resolve.wasm_import_name(mangling, WasmImport::Func { interface, func });
    let sym = format!("$imp{counter}");
    *counter += 1;
    wat.push_str(&format!("(import {module:?} {name:?} (func {sym}"));
    push_tys(wat, "param", &sig.params);
    push_tys(wat, "result", &sig.results);
    wat.push_str("))\n");
    sym
}

fn push_imported_type_intrinsics(
    wat: &mut String,
    resolve: &Resolve,
    interface: Option<&WorldKey>,
    resource: TypeId,
    mangling: ManglingAndAbi,
) {
    let ty = &resolve.types[resource];
    if matches!(ty.kind, TypeDefKind::Resource) {
        let (module, name) = resolve.wasm_import_name(
            mangling.sync(),
            WasmImport::ResourceIntrinsic {
                interface,
                resource,
                intrinsic: ResourceIntrinsic::ImportedDrop,
            },
        );
        wat.push_str(&format!("(import {module:?} {name:?} (func (param i32)))\n"));
    }
}

fn push_exported_type_intrinsics(
    wat: &mut String,
    resolve: &Resolve,
    interface: Option<&WorldKey>,
    resource: TypeId,
    mangling: ManglingAndAbi,
) {
    let ty = &resolve.types[resource];
    if matches!(ty.kind, TypeDefKind::Resource) {
        let intrinsics = [
            (ResourceIntrinsic::ExportedDrop, "(func (param i32))"),
            (
                ResourceIntrinsic::ExportedNew,
                "(func (param i32) (result i32))",
            ),
            (
                ResourceIntrinsic::ExportedRep,
                "(func (param i32) (result i32))",
            ),
        ];
        for (intrinsic, sig) in intrinsics {
            let (module, name) = resolve.wasm_import_name(
                mangling.sync(),
                WasmImport::ResourceIntrinsic {
                    interface,
                    resource,
                    intrinsic,
                },
            );
            wat.push_str(&format!("(import {module:?} {name:?} {sig})\n"));
        }
    }
}

fn push_exported_resource_dtor(
    wat: &mut String,
    resolve: &Resolve,
    interface: &WorldKey,
    resource: TypeId,
    mangling: ManglingAndAbi,
) {
    let ty = &resolve.types[resource];
    if !matches!(ty.kind, TypeDefKind::Resource) {
        return;
    }
    let name = resolve.wasm_export_name(
        mangling,
        WasmExport::ResourceDtor {
            interface,
            resource,
        },
    );
    // Destroying a resource on the export side — since our forwarding
    // never allocates a rep of its own, the dtor has nothing to clean
    // up. Empty body matches dummy_module.
    wat.push_str(&format!("(func (export {name:?}) (param i32))\n"));
}

fn push_forwarding_export(
    wat: &mut String,
    resolve: &Resolve,
    sizes: &SizeAlign,
    interface: Option<&WorldKey>,
    func: &Function,
    mangling: ManglingAndAbi,
    import_sym: Option<&str>,
) {
    let sig = resolve.wasm_signature(mangling.export_variant(), func);
    let import_sig = resolve.wasm_signature(mangling.import_variant(), func);
    let name = resolve.wasm_export_name(
        mangling,
        WasmExport::Func {
            interface,
            func,
            kind: WasmExportKind::Normal,
        },
    );
    wat.push_str(&format!("(func (export \"{name}\")"));
    push_tys(wat, "param", &sig.params);
    push_tys(wat, "result", &sig.results);

    // Three cases:
    // (A) Direct match — export and import core sigs are identical.
    //     Body: local.get 0..N; call $imp.
    // (B) Indirect return — export has extra i32 result (the callee-
    //     allocated return-pointer), import has extra i32 param (the
    //     caller-provided return-pointer). Same semantic function,
    //     different ABI direction. Body: allocate result-size bytes,
    //     forward flat params + our pointer, return our pointer.
    // (C) Any other mismatch (indirect_params on one side only, etc.)
    //     — fall back to `unreachable` so the shape validates and the
    //     runtime failure is loud rather than silently wrong.
    let is_ptr_ty = |t: &WasmType| matches!(t, WasmType::I32 | WasmType::Pointer);
    // Core-level type compatibility: WasmType::Pointer and
    // WasmType::I32 both lower to `i32` in the emitted module, and
    // wit-parser chooses between them by role (a pointer-typed value
    // versus a plain i32 argument). Since our forwarding emits `i32`
    // uniformly, treat them as interchangeable when structurally
    // matching import against export sigs.
    let types_compatible = |a: &WasmType, b: &WasmType| -> bool {
        a == b || (is_ptr_ty(a) && is_ptr_ty(b))
    };
    let slice_compatible = |a: &[WasmType], b: &[WasmType]| -> bool {
        a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| types_compatible(x, y))
    };

    // Retptr case: sig.results is a single pointer (the callee-
    // allocated buffer we return), import_sig.params is sig.params
    // followed by one extra pointer (the caller-provided buffer we
    // pass in). The retptr flag on the two sides can be set
    // independently by wasm_signature, so structure — not the flags —
    // is what we key on.
    let retptr_case = sig.results.len() == 1
        && is_ptr_ty(&sig.results[0])
        && import_sig.results.is_empty()
        && import_sig.params.len() == sig.params.len() + 1
        && slice_compatible(
            &import_sig.params[..sig.params.len()],
            &sig.params[..],
        )
        && import_sig.params.last().map(is_ptr_ty).unwrap_or(false);

    let mut body_emitted = false;
    if let Some(sym) = import_sym {
        if slice_compatible(&sig.params, &import_sig.params)
            && slice_compatible(&sig.results, &import_sig.results)
        {
            // (A) direct forward
            for i in 0..sig.params.len() {
                wat.push_str(&format!(" local.get {i}"));
            }
            wat.push_str(&format!(" call {sym}"));
            body_emitted = true;
        } else if retptr_case && func.result.is_some() {
            // (B) indirect-return forward.
            let ty = func.result.as_ref().unwrap();
            let size_bytes = sizes.size(ty).size_wasm32();
            let align_bytes = sizes.align(ty).align_wasm32();
            let alloc_size = size_bytes.max(1);
            let alloc_align = align_bytes.max(1);
            let retptr_local = sig.params.len();
            wat.push_str(" (local i32) ");
            wat.push_str(&format!(
                " i32.const 0 i32.const 0 i32.const {alloc_align} i32.const {alloc_size} call $cabi_realloc local.set {retptr_local} "
            ));
            for i in 0..sig.params.len() {
                wat.push_str(&format!(" local.get {i}"));
            }
            wat.push_str(&format!(
                " local.get {retptr_local} call {sym} local.get {retptr_local}"
            ));
            body_emitted = true;
        }
    }
    if !body_emitted {
        wat.push_str(" unreachable");
    }
    wat.push_str(")\n");

    // Post-return export (Sync ABI): empty body — the imported side
    // already handled its own cleanup; our bump allocator has no
    // per-call state to unwind.
    if let ManglingAndAbi::Legacy(LiftLowerAbi::Sync) = mangling {
        let post = resolve.wasm_export_name(
            mangling,
            WasmExport::Func {
                interface,
                func,
                kind: WasmExportKind::PostReturn,
            },
        );
        wat.push_str(&format!("(func (export \"{post}\")"));
        push_tys(wat, "param", &sig.results);
        wat.push_str(")\n");
    }
}

fn push_tys(dst: &mut String, desc: &str, params: &[WasmType]) {
    if params.is_empty() {
        return;
    }
    dst.push_str(" (");
    dst.push_str(desc);
    for ty in params {
        dst.push(' ');
        match ty {
            WasmType::I32 => dst.push_str("i32"),
            WasmType::I64 => dst.push_str("i64"),
            WasmType::F32 => dst.push_str("f32"),
            WasmType::F64 => dst.push_str("f64"),
            WasmType::Pointer => dst.push_str("i32"),
            WasmType::PointerOrI64 => dst.push_str("i64"),
            WasmType::Length => dst.push_str("i32"),
        }
    }
    dst.push(')');
}
