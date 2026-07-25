use std::fs;
use std::path::{Path, PathBuf};

use wit_js_bindgen::{generate, generate_with, load_wit, select_world, Role};

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn expected_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/expected")
}

fn run(name: &str) {
    run_named(name, None);
}

fn run_named(name: &str, world: Option<&str>) {
    let file = fixtures_dir().join(format!("{name}.wit"));
    let dir = fixtures_dir().join(name);
    let input = if dir.is_dir() { dir } else { file };
    run_input(name, &input, world);
}

fn run_wasm(name: &str, wasm_name: &str, world: Option<&str>) {
    let input = fixtures_dir().join("wasm").join(format!("{wasm_name}.wasm"));
    run_input(name, &input, world);
}

fn run_input(name: &str, input: &Path, world: Option<&str>) {
    let (resolve, worlds) = load_wit(input).expect("load");
    let world_id = select_world(&resolve, &worlds, world).expect("select");
    let out = generate(&resolve, world_id).expect("generate");

    let expected_root = expected_dir().join(name);
    let expected_js = expected_root.join(format!("{}.mjs", out.world_name));
    let expected_ts = expected_root.join(format!("{}.d.ts", out.world_name));

    if std::env::var("BLESS").is_ok() {
        fs::create_dir_all(&expected_root).unwrap();
        fs::write(&expected_js, &out.js).unwrap();
        fs::write(&expected_ts, &out.ts).unwrap();
        return;
    }

    let expected_js_s = fs::read_to_string(&expected_js).expect("expected mjs missing");
    let expected_ts_s = fs::read_to_string(&expected_ts).expect("expected d.ts missing");
    assert_eq!(out.js, expected_js_s, "js mismatch for {name}");
    assert_eq!(out.ts, expected_ts_s, "ts mismatch for {name}");
}

#[test] fn string_in()             { run("03-string-in"); }
#[test] fn list_of_u32()           { run("05-list"); }
#[test] fn record()                { run("06-record"); }
#[test] fn tuple()                 { run("07-tuple"); }
#[test] fn variant_option_result() { run("08-variant-option-result"); }
#[test] fn flags_enum()            { run("09-flags-enum"); }
#[test] fn nested_records()        { run("10-nested-records"); }
#[test] fn import_iface()          { run("20-import-iface"); }
#[test] fn export_iface()          { run("21-export-iface"); }
#[test] fn use_cross_iface()       { run("22-use-cross-iface"); }
#[test] fn multi_iface()           { run("23-multi-iface"); }
#[test] fn counter_resource()      { run("12-counter-resource"); }
#[test] fn counter_dtor()          { run("14-counter-dtor"); }
#[test] fn host_resource()         { run("30-host-resource"); }
#[test] fn borrow_vs_own()         { run("31-borrow-vs-own"); }
#[test] fn static_method()         { run("32-static-method"); }
// World-hoisted resources: `resource` declared directly at world level
// (no wrapping interface). Exercises the ADR-006 embedder.wit shape.
#[test] fn world_hoisted_resource() { run("33-world-hoisted-resource"); }
// Two imported interfaces both declare a `resource foo`. Handle-table
// slugs must be namespaced by owning interface, otherwise the emitted
// `.mjs` fails to parse ("Identifier '_ht_foo' has already been
// declared").
#[test] fn cross_iface_resource_collision() {
    run("34-cross-iface-resource-collision");
    // Belt-and-braces guard against a future re-regression: even if
    // the snapshot is re-blessed to something that still parses, the
    // *shape* invariant (no duplicate `_ht_<...>` declarations) is
    // what the world was written to exercise. Assert directly.
    let expected = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/expected/34-cross-iface-resource-collision/w.mjs");
    let js = std::fs::read_to_string(&expected).expect("snapshot missing");
    let mut seen = std::collections::HashSet::new();
    for line in js.lines() {
        // Match `const _ht_<slug> = _makeHandleTable();`.
        let l = line.trim_start();
        if let Some(rest) = l.strip_prefix("const _ht_") {
            if let Some(eq_idx) = rest.find(' ') {
                let slug = &rest[..eq_idx];
                assert!(
                    seen.insert(slug.to_string()),
                    "duplicate handle-table declaration `_ht_{slug}` in cross-iface fixture"
                );
            }
        }
    }
    assert!(seen.len() >= 2, "expected at least two `_ht_*` declarations, got {}", seen.len());
}
#[test] fn future_scalar()         { run("40-future-scalar"); }
#[test] fn stream_bytes()          { run("41-stream-bytes"); }
#[test] fn stream_record()         { run("42-stream-record"); }
#[test] fn async_cancel()          { run("43-async-cancel"); }
#[test] fn error_context()         { run("44-error-context"); }
#[test] fn include_basic()         { run_named("50-include-basic",     Some("child")); }
#[test] fn include_rename()        { run_named("51-include-rename",    Some("child")); }
#[test] fn include_transitive()    { run_named("52-include-transitive", Some("grandchild")); }
#[test] fn include_cross_package() { run_named("53-include-cross-package", Some("app")); }

// Component-binary input path — WIT recovered from `.wasm` files.
// Fixtures produced by:
//   wasm-tools component wit --wasm <fixture>.wit -o wasm/<n>.wasm      (WitPackage path)
//   wasm-tools component embed ... | wasm-tools component new           (Component path)
#[test] fn wasm_wit_pkg_record()             { run_wasm("60-record",             "60-record",             None); }
#[test] fn wasm_wit_pkg_counter_resource()   { run_wasm("61-counter-resource",   "61-counter-resource",   None); }
#[test] fn wasm_wit_pkg_import_iface()       { run_wasm("62-import-iface",       "62-import-iface",       None); }
#[test] fn wasm_real_component()             { run_wasm("63-record-component",   "63-record-component",   None); }

// Implementer-role: JS satisfies a WIT that a wasm module imports.
// Output file suffix is `.impl.` — snapshot dirs mirror.
#[test] fn impl_basic()       { run_impl("70-impl-basic",       None); }
#[test] fn impl_resource()    { run_impl("71-impl-resource",    None); }
#[test] fn impl_multi_iface() { run_impl("72-impl-multi-iface", None); }

fn run_impl(name: &str, world: Option<&str>) {
    let file = fixtures_dir().join(format!("{name}.wit"));
    let dir = fixtures_dir().join(name);
    let input = if dir.is_dir() { dir } else { file };

    let (resolve, worlds) = load_wit(&input).expect("load");
    let world_id = select_world(&resolve, &worlds, world).expect("select");
    let out = generate_with(&resolve, world_id, Role::Implementer).expect("generate impl");

    let expected_root = expected_dir().join(name);
    let expected_js = expected_root.join(format!("{}.impl.mjs", out.world_name));
    let expected_ts = expected_root.join(format!("{}.impl.d.ts", out.world_name));

    if std::env::var("BLESS").is_ok() {
        fs::create_dir_all(&expected_root).unwrap();
        fs::write(&expected_js, &out.js).unwrap();
        fs::write(&expected_ts, &out.ts).unwrap();
        return;
    }

    let expected_js_s = fs::read_to_string(&expected_js).expect("expected impl mjs missing");
    let expected_ts_s = fs::read_to_string(&expected_ts).expect("expected impl d.ts missing");
    assert_eq!(out.js, expected_js_s, "impl js mismatch for {name}");
    assert_eq!(out.ts, expected_ts_s, "impl ts mismatch for {name}");
}

// A WIT-package-encoded-as-wasm must produce byte-identical output to
// its source .wit file — the recovered Resolve is meant to be the same
// object graph. If this drifts, either the encoder or wit-parser changed
// shape in a way we need to notice.
#[test]
fn wasm_and_wit_input_agree() {
    let wasm = fixtures_dir().join("wasm/60-record.wasm");
    let wit = fixtures_dir().join("06-record.wit");

    let (r1, w1) = load_wit(&wasm).expect("load wasm");
    let g1 = generate(&r1, select_world(&r1, &w1, None).unwrap()).expect("gen wasm");

    let (r2, w2) = load_wit(&wit).expect("load wit");
    let g2 = generate(&r2, select_world(&r2, &w2, None).unwrap()).expect("gen wit");

    assert_eq!(g1.js, g2.js, "js differs between wasm and wit input");
    assert_eq!(g1.ts, g2.ts, "ts differs between wasm and wit input");
    assert_eq!(g1.world_name, g2.world_name, "world name differs");
}
