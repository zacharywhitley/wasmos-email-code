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
    let wit = fixtures_dir().join(format!("{name}.wit"));
    let (resolve, worlds) = load_wit(&wit).expect("load");
    let world = select_world(&resolve, &worlds, None).expect("select");
    let out = generate(&resolve, world).expect("generate");

    let dir = expected_dir().join(name);
    let expected_js = fs::read_to_string(dir.join(format!("{}.mjs", out.world_name)))
        .expect("expected mjs missing");
    let expected_ts = fs::read_to_string(dir.join(format!("{}.d.ts", out.world_name)))
        .expect("expected d.ts missing");

    if std::env::var("BLESS").is_ok() {
        fs::write(dir.join(format!("{}.mjs", out.world_name)), &out.js).unwrap();
        fs::write(dir.join(format!("{}.d.ts", out.world_name)), &out.ts).unwrap();
        return;
    }

    assert_eq!(out.js, expected_js, "js mismatch for {name}");
    assert_eq!(out.ts, expected_ts, "ts mismatch for {name}");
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
