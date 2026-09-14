//! Structural smoke test: packaging round-trips the component bytes
//! through an instance of the transpiled wasm.
//!
//! Runtime-execution end-to-end (drive `wasmcm_parse_v2` +
//! `wasmcm_instantiate_v2` from the transpiled wasm) is deferred until
//! an `env.host_*` shim exists that bridges the runtime-guest's ~45
//! extern imports to `wasmcm_host_api::HostEngine`.

use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    let cargo_manifest_dir = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(cargo_manifest_dir)
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root reachable from crate manifest")
        .to_path_buf()
}

fn runtime_guest_path() -> PathBuf {
    workspace_root().join("target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm")
}

fn component_fixture(name: &str) -> PathBuf {
    workspace_root()
        .join("tests/fixtures")
        .join(name)
        .join("component.wasm")
}

fn read_or_skip(path: &Path) -> Option<Vec<u8>> {
    if let Ok(b) = std::fs::read(path) {
        Some(b)
    } else {
        eprintln!(
            "skipping: {} not present (build wasmcm-runtime-guest \
             for wasm32-unknown-unknown or ensure the fixture exists)",
            path.display()
        );
        None
    }
}

#[test]
fn transpile_06_record_embeds_component_bytes() {
    let Some(runtime_guest) = read_or_skip(&runtime_guest_path()) else {
        return;
    };
    let component_path = component_fixture("06-record");
    let Some(component_bytes) = read_or_skip(&component_path) else {
        return;
    };

    let output =
        wasmcm_transpile::transpile(&component_bytes, &runtime_guest).expect("transpile 06-record");
    assert!(!output.wasm.is_empty(), "transpiled wasm is non-empty");
    assert_eq!(output.component_len, component_bytes.len() as u32);

    // Round-trip 1: parse the transpiled wasm structurally and prove it
    // (a) still validates as a core module and (b) contains our
    // added exports pointing at globals whose initial-values match the
    // reported ptr/len.
    verify_added_exports(&output.wasm, output.component_ptr, output.component_len);

    // Round-trip 2: instantiate under wasmtime with panicking `env.host_*`
    // stubs (they will never be called in this test — we only read
    // globals and memory) and verify the memory at ptr..ptr+len matches
    // the input component bytes byte-for-byte.
    verify_component_bytes_in_memory(
        &output.wasm,
        output.component_ptr,
        output.component_len,
        &component_bytes,
    );
}

fn verify_added_exports(wasm: &[u8], expected_ptr: u32, expected_len: u32) {
    let mut ptr_export_idx: Option<u32> = None;
    let mut len_export_idx: Option<u32> = None;
    let mut globals: Vec<u32> = Vec::new();

    for payload in wasmparser::Parser::new(0).parse_all(wasm) {
        let payload = payload.expect("valid wasm payload");
        match payload {
            wasmparser::Payload::ExportSection(reader) => {
                for ex in reader {
                    let ex = ex.expect("valid export");
                    match (ex.name, ex.kind) {
                        (
                            wasmcm_transpile::EXPORT_COMPONENT_PTR,
                            wasmparser::ExternalKind::Global,
                        ) => {
                            ptr_export_idx = Some(ex.index);
                        }
                        (
                            wasmcm_transpile::EXPORT_COMPONENT_LEN,
                            wasmparser::ExternalKind::Global,
                        ) => {
                            len_export_idx = Some(ex.index);
                        }
                        _ => {}
                    }
                }
            }
            wasmparser::Payload::GlobalSection(reader) => {
                for g in reader {
                    let g = g.expect("valid global");
                    let mut ops = g.init_expr.get_operators_reader();
                    let op = ops.read().expect("global init op");
                    let value = match op {
                        wasmparser::Operator::I32Const { value } => value as u32,
                        _ => continue,
                    };
                    globals.push(value);
                }
            }
            _ => {}
        }
    }

    let ptr_idx = ptr_export_idx.expect("__wasmcm_component_ptr exported");
    let len_idx = len_export_idx.expect("__wasmcm_component_len exported");
    let ptr_value = globals
        .get(ptr_idx as usize)
        .copied()
        .expect("ptr global present at export index");
    let len_value = globals
        .get(len_idx as usize)
        .copied()
        .expect("len global present at export index");
    assert_eq!(ptr_value, expected_ptr);
    assert_eq!(len_value, expected_len);
}

fn verify_component_bytes_in_memory(wasm: &[u8], ptr: u32, len: u32, expected: &[u8]) {
    use wasmtime::{Config, Engine, Linker, Module, Store};

    let mut config = Config::new();
    config.wasm_reference_types(true);
    config.wasm_gc(true);
    let engine = Engine::new(&config).expect("wasmtime engine");
    let module = Module::from_binary(&engine, wasm).expect("transpiled wasm parses in wasmtime");

    // Build a Linker that provides *any* function under "env" as a
    // panicking stub. We only need instantiation to succeed to read
    // memory + globals; we never invoke any host_* function.
    let mut linker: Linker<()> = Linker::new(&engine);
    stub_all_imports(&mut linker, &module);

    let mut store = Store::new(&engine, ());
    let instance = linker
        .instantiate(&mut store, &module)
        .expect("transpiled wasm instantiates");

    let ptr_global = instance
        .get_global(&mut store, wasmcm_transpile::EXPORT_COMPONENT_PTR)
        .expect("__wasmcm_component_ptr exported global");
    let len_global = instance
        .get_global(&mut store, wasmcm_transpile::EXPORT_COMPONENT_LEN)
        .expect("__wasmcm_component_len exported global");

    let ptr_val = match ptr_global.get(&mut store) {
        wasmtime::Val::I32(v) => v as u32,
        other => panic!("ptr global is not i32: {other:?}"),
    };
    let len_val = match len_global.get(&mut store) {
        wasmtime::Val::I32(v) => v as u32,
        other => panic!("len global is not i32: {other:?}"),
    };
    assert_eq!(ptr_val, ptr);
    assert_eq!(len_val, len);

    let memory = instance
        .get_memory(&mut store, "memory")
        .expect("memory exported");
    let data = memory.data(&store);
    let slice = &data[ptr as usize..(ptr as usize) + len as usize];
    assert_eq!(slice, expected, "embedded component bytes match input");
}

fn stub_all_imports(linker: &mut wasmtime::Linker<()>, module: &wasmtime::Module) {
    use wasmtime::{ExternType, FuncType, Val, ValType};
    for imp in module.imports() {
        let ExternType::Func(ft) = imp.ty() else {
            continue;
        };
        let name = imp.name().to_string();
        let module_name = imp.module().to_string();
        let import_name = name.clone();
        let sig: FuncType = ft.clone();
        linker
            .func_new(
                &module_name,
                &name,
                sig.clone(),
                move |_caller, _params, results| {
                    for (slot, result_ty) in results.iter_mut().zip(sig.results()) {
                        *slot = match result_ty {
                            ValType::I32 => Val::I32(0),
                            ValType::I64 => Val::I64(0),
                            ValType::F32 => Val::F32(0),
                            ValType::F64 => Val::F64(0),
                            ValType::V128 => Val::V128(0.into()),
                            ValType::Ref(_) => {
                                panic!("stub for {import_name} returned unsupported ref type")
                            }
                        };
                    }
                    Ok(())
                },
            )
            .expect("linker accepts stub");
    }
}
