//! Integration tests for the corpus survey harness.

use std::fs;

use wasmos_component_opt::inspect::UnitKind;
use wasmos_component_opt::survey::{CorpusOutcome, format_markdown, survey_dir};
use wasm_encoder::{
    CanonicalOption, CodeSection, ComponentBuilder, ComponentExportKind, ComponentValType,
    ExportKind, ExportSection, Function, FunctionSection, Module, ModuleArg, TypeSection,
};

fn synthetic_component() -> Vec<u8> {
    let core_bytes = {
        let mut m = Module::new();
        let mut types = TypeSection::new();
        types.ty().function([], []);
        m.section(&types);
        let mut funcs = FunctionSection::new();
        funcs.function(0);
        m.section(&funcs);
        let mut exports = ExportSection::new();
        exports.export("run", ExportKind::Func, 0);
        m.section(&exports);
        let mut code = CodeSection::new();
        let mut f = Function::new([]);
        f.instructions().end();
        code.function(&f);
        m.section(&code);
        m.finish()
    };
    let mut c = ComponentBuilder::default();
    let module_idx = c.core_module_raw(None, &core_bytes);
    let no_args: [(&str, ModuleArg); 0] = [];
    let core_instance_idx = c.core_instantiate(None, module_idx, no_args);
    let core_func_idx = c.core_alias_export(None, core_instance_idx, "run", ExportKind::Func);
    let (ty_idx, mut ty_enc) = c.type_function(None);
    let no_params: [(&str, ComponentValType); 0] = [];
    ty_enc.params(no_params).result(None);
    let no_options: [CanonicalOption; 0] = [];
    let comp_func_idx = c.lift_func(None, core_func_idx, ty_idx, no_options);
    c.export("run", ComponentExportKind::Func, comp_func_idx, None);
    c.finish()
}

const EMPTY_MODULE: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, // \0asm
    0x01, 0x00, 0x00, 0x00,
];

#[test]
fn survey_aggregates_components_and_modules() {
    let tmp = tempdir_isolated("survey_aggregates");
    let sub = tmp.join("nested");
    fs::create_dir_all(&sub).unwrap();

    fs::write(tmp.join("a.wasm"), synthetic_component()).unwrap();
    fs::write(sub.join("b.wasm"), EMPTY_MODULE).unwrap();
    fs::write(tmp.join("not_wasm.txt"), b"ignore me").unwrap();
    fs::write(tmp.join("broken.wasm"), b"totally not wasm").unwrap();

    let report = survey_dir(&tmp).expect("survey must succeed");

    assert_eq!(report.files_scanned, 3, "three .wasm files, txt is ignored");
    assert_eq!(report.successful, 2);
    assert_eq!(report.failed, 1);

    let a = &report.aggregate;
    assert_eq!(a.components, 1, "one top-level component");
    assert!(a.modules >= 2, "one standalone module + one nested module");
    assert!(a.total_nested_modules >= 1);
    assert_eq!(a.summed_canonicals.lifts, 1);

    let markdown = format_markdown(&report);
    assert!(markdown.contains("# Component Model Corpus Report"));
    assert!(markdown.contains("| Files successfully inspected | 2 |"));
    assert!(markdown.contains("lifts"));
    assert!(markdown.contains("broken.wasm"));

    let broken = report
        .entries
        .iter()
        .find(|e| e.path.ends_with("broken.wasm"))
        .expect("broken entry present");
    match &broken.outcome {
        CorpusOutcome::Error { error } => assert!(error.contains("magic")),
        _ => panic!("broken.wasm should have failed"),
    }

    let good_component = report
        .entries
        .iter()
        .find(|e| e.path.ends_with("a.wasm"))
        .expect("component entry present");
    match &good_component.outcome {
        CorpusOutcome::Ok { report } => assert_eq!(report.kind, UnitKind::Component),
        _ => panic!("a.wasm should have parsed"),
    }
}

#[test]
fn survey_json_is_serializable() {
    let tmp = tempdir_isolated("survey_json");
    fs::write(tmp.join("m.wasm"), EMPTY_MODULE).unwrap();

    let report = survey_dir(&tmp).unwrap();
    let json = serde_json::to_string_pretty(&report).unwrap();
    assert!(json.contains("\"aggregate\""));
    assert!(json.contains("\"status\": \"ok\""));

    let round: wasmos_component_opt::CorpusReport = serde_json::from_str(&json).unwrap();
    assert_eq!(round.successful, report.successful);
    assert_eq!(round.failed, report.failed);
}

fn tempdir_isolated(tag: &str) -> std::path::PathBuf {
    let base = std::env::var_os("CARGO_TARGET_TMPDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!(
        "component-opt-{tag}-{pid}",
        pid = std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}
