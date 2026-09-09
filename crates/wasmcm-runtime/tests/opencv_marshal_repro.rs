//! ADR-0026 F.6 marshal-fix reproducer — load the opencv.adopt.wasm
//! component through `wasmcm-runtime` (portable, not through the
//! runtime-guest wrapper) and drive its projection walker so we can
//! see which None-arm inside `project_instance_body_type_export_inlined`
//! fires for the cross-interface-use aggregate case.
//!
//! Native test (not wasm32), so `eprintln!` prints reach cargo's
//! captured-output pane. Ignored by default because the fixture is
//! out-of-tree; runs on a workspace where the sibling checkout is
//! present.

use std::path::Path;
use std::sync::Arc;

use wasmcm_adapter_mock::MockEngine;
use wasmcm_runtime::Runtime;

const OPENCV_ADOPT: &str =
    "/Users/zacharywhitley/git/opencv-wasm/web/public/adopt/opencv.adopt.wasm";

#[test]
#[ignore = "requires the sibling opencv-wasm checkout"]
fn opencv_component_parses_and_probes_projection_walker() {
    let path = Path::new(OPENCV_ADOPT);
    if !path.exists() {
        eprintln!(
            "skipping: opencv.adopt.wasm not present at {}",
            path.display()
        );
        return;
    }
    let bytes = std::fs::read(path).expect("read opencv.adopt.wasm");
    eprintln!("== opencv.adopt.wasm loaded: {} bytes ==", bytes.len());

    let ir = wasmcm_parser::parse(&bytes).expect("parse opencv component");
    let component = Arc::new(ir);

    eprintln!(
        "component: {} types, {} imports, {} exports, {} instances",
        component.types.len(),
        component.imports.len(),
        component.exports.len(),
        component.instances_by_idx.len(),
    );

    // Component already carries an always-present synthetic sidecar
    // per ADR-0026 F.6 (2026-08-10); no attach step needed.

    // Instantiate via the portable Runtime.  Uses MockEngine so we
    // don't need wasmtime — the interesting bit is the projection
    // walker, which runs regardless of engine backing.
    let _engine = MockEngine::new();
    let _rt: Runtime<MockEngine> = Runtime::new(_engine);

    // Enumerate every outer TypeIdx and print its shape + origin so
    // we can spot the one that trips the projection walker.
    eprintln!("\n== outer types_by_idx (first 40) ==");
    for (i, r) in component.types_by_idx.iter().take(40).enumerate() {
        eprintln!("  [{i}] origin={:?}", r.origin);
    }

    // Drive flatten_vt on Ref(TypeIdx(31)) — the exact call
    // resolve_canon_opts makes when marshalling to-grayscale's
    // params. This reproduces the runtime-guest's "value type
    // references type index 31" failure path.
    eprintln!("\n== flatten_vt(Ref(31)) direct probe ==");
    let flat_result = wasmcm_runtime::__marshal_probe_flatten_vt(
        component.as_ref(),
        &wasmcm_ir::ValType::Ref(wasmcm_ir::TypeIdx(31)),
    );
    eprintln!("  flatten_vt(Ref(31)) → {flat_result:?}");

    // Try to project each Alias(InstanceExport{sort:Type}) via the
    // outer resolver. Any that fail tell us which cross-scope type
    // export the walker refuses.
    eprintln!("\n== probing Alias(InstanceExport) type exports ==");
    for (i, r) in component.types_by_idx.iter().enumerate() {
        use wasmcm_ir::{Alias, Origin, SortTag};
        if let Origin::Alias(k) = r.origin {
            if let Some(Alias::InstanceExport {
                sort: SortTag::Type,
                instance,
                name,
            }) = component.aliases.get(k as usize)
            {
                let name_str = component.strings.get(*name).unwrap_or("<?>");
                let result = wasmcm_runtime::__marshal_probe_resolve_local_or_outer(
                    component.as_ref(),
                    wasmcm_ir::TypeIdx(i as u32),
                );
                match result {
                    Ok(td) => eprintln!(
                        "  ok  [{i}] instance={instance} name={name_str:?} → {:?}",
                        type_def_kind(&td)
                    ),
                    Err(e) => {
                        eprintln!("  ERR [{i}] instance={instance} name={name_str:?} → {e:?}")
                    }
                }
            }
        }
    }
}

fn type_def_kind(td: &wasmcm_ir::TypeDef) -> &'static str {
    match td {
        wasmcm_ir::TypeDef::Defined(d) => match d {
            wasmcm_ir::DefValType::Prim(_) => "Defined(Prim)",
            wasmcm_ir::DefValType::Record(_) => "Defined(Record)",
            wasmcm_ir::DefValType::Variant(_) => "Defined(Variant)",
            wasmcm_ir::DefValType::List(_) => "Defined(List)",
            wasmcm_ir::DefValType::Tuple(_) => "Defined(Tuple)",
            wasmcm_ir::DefValType::Flags(_) => "Defined(Flags)",
            wasmcm_ir::DefValType::Enum(_) => "Defined(Enum)",
            wasmcm_ir::DefValType::Option(_) => "Defined(Option)",
            wasmcm_ir::DefValType::Result { .. } => "Defined(Result)",
            _ => "Defined(other)",
        },
        wasmcm_ir::TypeDef::Instance(_) => "Instance",
        wasmcm_ir::TypeDef::Func(_) => "Func",
        wasmcm_ir::TypeDef::Component(_) => "Component",
        wasmcm_ir::TypeDef::Resource(_) => "Resource",
    }
}
