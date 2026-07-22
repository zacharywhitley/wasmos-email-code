use std::fs;
use std::path::PathBuf;

use wit_js_bindgen::{generate, load_wit, select_world};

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

    let (resolve, worlds) = load_wit(&input).expect("load");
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
#[test] fn future_scalar()         { run("40-future-scalar"); }
#[test] fn stream_bytes()          { run("41-stream-bytes"); }
#[test] fn stream_record()         { run("42-stream-record"); }
#[test] fn async_cancel()          { run("43-async-cancel"); }
#[test] fn error_context()         { run("44-error-context"); }
#[test] fn include_basic()         { run_named("50-include-basic",     Some("child")); }
#[test] fn include_rename()        { run_named("51-include-rename",    Some("child")); }
#[test] fn include_transitive()    { run_named("52-include-transitive", Some("grandchild")); }
#[test] fn include_cross_package() { run_named("53-include-cross-package", Some("app")); }
