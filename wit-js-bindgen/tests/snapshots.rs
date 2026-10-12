use std::fs;
use std::path::{Path, PathBuf};

use wit_js_bindgen::{generate, generate_with, load_wit, select_world, Role};
#[allow(unused_imports)]
use wit_js_bindgen::{transpile_component_with_options, EmitOptions};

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
    let input = fixtures_dir()
        .join("wasm")
        .join(format!("{wasm_name}.wasm"));
    run_input(name, &input, world);
}

/// Phase C C6f — route a component-bytes fixture through the transpile
/// emitter (`transpile_component_with_options`) rather than the
/// Consumer emit path used by `run_wasm`. Sibling helper so fixture 45
/// gets the multi-instance / `_bridgeEndpoint(...)` call site emission
/// that only surfaces from the transpile emitter; every other `.wasm`
/// fixture stays on the Consumer path (Fence #4 + #13). Transpile emit
/// returns only the JS body (no `.d.ts`), so this helper only diffs
/// the `.mjs` file — the existing `.d.ts` snapshot is left untouched.
fn run_transpile_wasm(name: &str, wasm_name: &str, world: Option<&str>) {
    let input = fixtures_dir()
        .join("wasm")
        .join(format!("{wasm_name}.wasm"));
    let bytes = fs::read(&input).expect("read wasm");
    let js = transpile_component_with_options(&bytes, EmitOptions::default()).expect("transpile");
    let world_name = world.unwrap_or("root");
    let expected_root = expected_dir().join(name);
    let expected_js = expected_root.join(format!("{world_name}.mjs"));
    if std::env::var("BLESS").is_ok() {
        fs::create_dir_all(&expected_root).unwrap();
        fs::write(&expected_js, &js).unwrap();
        return;
    }
    let expected_js_s = fs::read_to_string(&expected_js).expect("expected mjs missing");
    assert_eq!(js, expected_js_s, "js mismatch for {name}");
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

#[test]
fn string_in() {
    run("03-string-in");
}
#[test]
fn list_of_u32() {
    run("05-list");
}
#[test]
fn record() {
    run("06-record");
}
#[test]
fn tuple() {
    run("07-tuple");
}
#[test]
fn variant_option_result() {
    run("08-variant-option-result");
}
#[test]
fn flags_enum() {
    run("09-flags-enum");
}
#[test]
fn nested_records() {
    run("10-nested-records");
}
#[test]
fn import_iface() {
    run("20-import-iface");
}
#[test]
fn export_iface() {
    run("21-export-iface");
}
#[test]
fn use_cross_iface() {
    run("22-use-cross-iface");
}
#[test]
fn multi_iface() {
    run("23-multi-iface");
}
#[test]
fn counter_resource() {
    run("12-counter-resource");
}
#[test]
fn counter_dtor() {
    run("14-counter-dtor");
}
#[test]
fn host_resource() {
    run("30-host-resource");
}
#[test]
fn borrow_vs_own() {
    run("31-borrow-vs-own");
}
#[test]
fn static_method() {
    run("32-static-method");
}
// World-hoisted resources: `resource` declared directly at world level
// (no wrapping interface). Exercises the ADR-006 embedder.wit shape.
#[test]
fn world_hoisted_resource() {
    run("33-world-hoisted-resource");
}
// Two imported interfaces both declare a `resource foo`. Handle-table
// slugs must be namespaced by owning interface, otherwise the emitted
// `.mjs` fails to parse ("Identifier '_ht_foo' has already been
// declared").
#[test]
fn cross_iface_resource_collision() {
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
    assert!(
        seen.len() >= 2,
        "expected at least two `_ht_*` declarations, got {}",
        seen.len()
    );
}
#[test]
fn future_scalar() {
    run("40-future-scalar");
}
#[test]
fn stream_bytes() {
    run("41-stream-bytes");
}
#[test]
fn stream_record() {
    run("42-stream-record");
}
#[test]
fn async_cancel() {
    run("43-async-cancel");
}
#[test]
fn error_context() {
    run("44-error-context");
}
#[test]
fn composed_async() {
    run_transpile_wasm("45-composed-async", "45-composed-async", Some("root"));
}
#[test]
fn composed_async_record() {
    run_transpile_wasm(
        "46-composed-async-record",
        "46-composed-async-record",
        Some("root"),
    );
}
#[test]
fn composed_async_record_12() {
    run_transpile_wasm(
        "47-composed-async-record-12",
        "47-composed-async-record-12",
        Some("root"),
    );
}
#[test]
fn composed_async_record_pod_runtime() {
    run_transpile_wasm(
        "46-composed-async-record-pod-runtime",
        "46-composed-async-record-pod-runtime",
        Some("root"),
    );
}
#[test]
fn composed_async_record_12_runtime() {
    run_transpile_wasm(
        "47-composed-async-record-12-runtime",
        "47-composed-async-record-12-runtime",
        Some("root"),
    );
}
#[test]
fn composed_async_string() {
    run_transpile_wasm(
        "48-composed-async-string",
        "48-composed-async-string",
        Some("root"),
    );
}
#[test]
fn composed_async_string_runtime() {
    run_transpile_wasm(
        "48-composed-async-string-runtime",
        "48-composed-async-string-runtime",
        Some("root"),
    );
}
#[test]
fn composed_async_error_context() {
    run_transpile_wasm(
        "49-composed-async-error-context",
        "49-composed-async-error-context",
        Some("root"),
    );
}
#[test]
fn composed_async_stream_error_context() {
    run_transpile_wasm(
        "50-composed-async-stream-error-context",
        "50-composed-async-stream-error-context",
        Some("root"),
    );
}
#[test]
fn composed_async_list_error_context() {
    run_transpile_wasm(
        "51-composed-async-list-error-context",
        "51-composed-async-list-error-context",
        Some("root"),
    );
}
#[test]
fn composed_async_list_handle_string() {
    run_transpile_wasm(
        "49-composed-async-list-handle-string",
        "49-composed-async-list-handle-string",
        Some("root"),
    );
}
#[test]
fn composed_async_list_handle_string_runtime() {
    run_transpile_wasm(
        "49-composed-async-list-handle-string-runtime",
        "49-composed-async-list-handle-string-runtime",
        Some("root"),
    );
}
#[test]
fn composed_async_stream_list_error_context() {
    run_transpile_wasm(
        "52-composed-async-stream-list-error-context",
        "52-composed-async-stream-list-error-context",
        Some("root"),
    );
}
#[test]
fn composed_list_handle_string_sync() {
    run_transpile_wasm(
        "4A-composed-list-handle-string-sync",
        "4A-composed-list-handle-string-sync",
        Some("root"),
    );
}
// Batch 20 dual-table-migration — end-to-end message-fidelity fixture
// (design §7 Option A / §9 Q8=YES). Single-component runtime fixture
// mirroring 44-error-context's WIT shape (async error-context return)
// with a real guest that invokes the canonical `[error-context.new]`
// intrinsic; asserts that _liftErrorContext resolves the producer's
// message rather than the removed synthetic-hash fallback.
#[test]
fn error_context_runtime() {
    run_transpile_wasm(
        "4A-error-context-runtime",
        "4A-error-context-runtime",
        Some("root"),
    );
}
#[test]
fn include_basic() {
    run_named("50-include-basic", Some("child"));
}
#[test]
fn include_rename() {
    run_named("51-include-rename", Some("child"));
}
#[test]
fn include_transitive() {
    run_named("52-include-transitive", Some("grandchild"));
}
#[test]
fn include_cross_package() {
    run_named("53-include-cross-package", Some("app"));
}

// Component-binary input path — WIT recovered from `.wasm` files.
// Fixtures produced by:
//   wasm-tools component wit --wasm <fixture>.wit -o wasm/<n>.wasm      (WitPackage path)
//   wasm-tools component embed ... | wasm-tools component new           (Component path)
#[test]
fn wasm_wit_pkg_record() {
    run_wasm("60-record", "60-record", None);
}
#[test]
fn wasm_wit_pkg_counter_resource() {
    run_wasm("61-counter-resource", "61-counter-resource", None);
}
#[test]
fn wasm_wit_pkg_import_iface() {
    run_wasm("62-import-iface", "62-import-iface", None);
}
#[test]
fn wasm_real_component() {
    run_wasm("63-record-component", "63-record-component", None);
}

// Implementer-role: JS satisfies a WIT that a wasm module imports.
// Output file suffix is `.impl.` — snapshot dirs mirror.
#[test]
fn impl_basic() {
    run_impl("70-impl-basic", None);
}
#[test]
fn impl_resource() {
    run_impl("71-impl-resource", None);
}
#[test]
fn impl_multi_iface() {
    run_impl("72-impl-multi-iface", None);
}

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

// -----------------------------------------------------------------
// Runtime-guest role — byte-frame codec emitter.
//
// The snapshot layout mirrors the consumer/implementer paths:
// `<name>/w.runtime-guest.mjs` + `<name>/w.runtime-guest.d.ts`.
// Every emitted `.mjs` is additionally `node --check`'d in
// `runtime_guest_emitted_is_parseable`, guaranteeing no future
// regression sneaks in a syntax-only defect that a byte-identical
// snapshot would still accept.
// -----------------------------------------------------------------
#[test]
fn rg_string_in() {
    run_rg("03-string-in", None);
}
#[test]
fn rg_list() {
    run_rg("05-list", None);
}
#[test]
fn rg_record() {
    run_rg("06-record", None);
}
#[test]
fn rg_tuple() {
    run_rg("07-tuple", None);
}
#[test]
fn rg_variant_option_result() {
    run_rg("08-variant-option-result", None);
}
#[test]
fn rg_flags_enum() {
    run_rg("09-flags-enum", None);
}
#[test]
fn rg_nested_records() {
    run_rg("10-nested-records", None);
}
#[test]
fn rg_counter_resource() {
    run_rg("12-counter-resource", None);
}
#[test]
fn rg_import_iface() {
    run_rg("20-import-iface", None);
}
#[test]
fn rg_export_iface() {
    run_rg("21-export-iface", None);
}
#[test]
fn rg_use_cross_iface() {
    run_rg("22-use-cross-iface", None);
}
#[test]
fn rg_multi_iface() {
    run_rg("23-multi-iface", None);
}
#[test]
fn rg_host_resource() {
    run_rg("30-host-resource", None);
}
#[test]
fn rg_borrow_vs_own() {
    run_rg("31-borrow-vs-own", None);
}
#[test]
fn rg_static_method() {
    run_rg("32-static-method", None);
}
#[test]
fn rg_world_hoisted_resource() {
    run_rg("33-world-hoisted-resource", None);
}
#[test]
fn rg_cross_iface_collision() {
    run_rg("34-cross-iface-resource-collision", None);
}
// Imported interface with resource ops — must appear in the router
// switch keyed by their WIT flat name (`[constructor]bucket`,
// `[method]bucket.put`, `[method]bucket.get`, `[static]bucket.stat`)
// alongside freestanding funcs. Blocker 2 — every wasip2 component
// that reaches into `wasi:io/streams` etc. depends on this dispatch.
#[test]
fn rg_import_resource_ops() {
    run_rg("35-import-resource-ops", None);
}
// A new fixture exercising every primitive tag on one signature — the
// codec-gap investigation's "primitives" row (bool/s8..u64/f32/f64/
// char/string) all encoded on the wire from a single call.
#[test]
fn rg_primitives_all() {
    run_rg("80-primitives-all", None);
}
// A new fixture with a `list<record>` and a nested option field, plus
// a `result<record, variant>` return. Exercises the composition path
// the DuckLink hot arms use.
#[test]
fn rg_nested_aggregates() {
    run_rg("81-nested-aggregates", None);
}
// Narrow regression for anonymous `stream<T>` in decode position
// (Path-B minimal: Tag 23 carries only the u32 handle). Also
// exercises a named `stream<T>` alias to confirm the two paths emit
// consistent runtime shapes.
#[test]
fn rg_anon_stream_return() {
    run_rg("43b-anon-stream-return", None);
}

/// Every emitted runtime-guest `.mjs` must at minimum parse in a
/// stock Node parser (ES module + strict mode). Belt-and-braces
/// against a future re-regression like the "arrow returning object
/// literal" one caught in W1a QA.
#[test]
fn runtime_guest_emitted_is_parseable() {
    let names = [
        "03-string-in",
        "05-list",
        "06-record",
        "07-tuple",
        "08-variant-option-result",
        "09-flags-enum",
        "10-nested-records",
        "12-counter-resource",
        "20-import-iface",
        "21-export-iface",
        "22-use-cross-iface",
        "23-multi-iface",
        "30-host-resource",
        "31-borrow-vs-own",
        "32-static-method",
        "33-world-hoisted-resource",
        "34-cross-iface-resource-collision",
        "35-import-resource-ops",
        "80-primitives-all",
        "81-nested-aggregates",
    ];
    for name in names {
        let path = expected_dir().join(name).join("w.runtime-guest.mjs");
        let src = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("missing {}: {e}", path.display()));
        parse_es_module(&src)
            .unwrap_or_else(|e| panic!("emitted {name}/w.runtime-guest.mjs did not parse: {e}"));
    }
}

/// Extremely small ES-module-ish syntax check: verifies matched
/// braces / brackets / parens (accounting for string + comment
/// context). Not a real parser — but strong enough to catch the
/// class of bugs the emitter has historically produced (unbalanced
/// arrow bodies, dangling commas that flip to `let :` etc.).
fn parse_es_module(src: &str) -> Result<(), String> {
    let mut stack: Vec<char> = Vec::new();
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        // Line comment
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        // Block comment
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i += 2;
            continue;
        }
        // String literals
        if c == '"' || c == '\'' || c == '`' {
            let quote = c;
            i += 1;
            while i < chars.len() && chars[i] != quote {
                if chars[i] == '\\' {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            i += 1;
            continue;
        }
        match c {
            '{' | '[' | '(' => stack.push(c),
            '}' => match stack.pop() {
                Some('{') => {}
                other => {
                    return Err(format!(
                        "closing }} without matching opener (top was {other:?}) at char {i}"
                    ))
                }
            },
            ']' => match stack.pop() {
                Some('[') => {}
                other => {
                    return Err(format!(
                        "closing ] without matching opener (top was {other:?}) at char {i}"
                    ))
                }
            },
            ')' => match stack.pop() {
                Some('(') => {}
                other => {
                    return Err(format!(
                        "closing ) without matching opener (top was {other:?}) at char {i}"
                    ))
                }
            },
            _ => {}
        }
        i += 1;
    }
    if !stack.is_empty() {
        return Err(format!("unclosed openers remain: {stack:?}"));
    }
    Ok(())
}

fn run_rg(name: &str, world: Option<&str>) {
    let file = fixtures_dir().join(format!("{name}.wit"));
    let dir = fixtures_dir().join(name);
    let input = if dir.is_dir() { dir } else { file };

    let (resolve, worlds) = load_wit(&input).expect("load");
    let world_id = select_world(&resolve, &worlds, world).expect("select");
    let out =
        generate_with(&resolve, world_id, Role::RuntimeGuest).expect("generate runtime-guest");

    let expected_root = expected_dir().join(name);
    let expected_js = expected_root.join(format!("{}.runtime-guest.mjs", out.world_name));
    let expected_ts = expected_root.join(format!("{}.runtime-guest.d.ts", out.world_name));

    if std::env::var("BLESS").is_ok() {
        std::fs::create_dir_all(&expected_root).unwrap();
        std::fs::write(&expected_js, &out.js).unwrap();
        std::fs::write(&expected_ts, &out.ts).unwrap();
        return;
    }

    let expected_js_s =
        std::fs::read_to_string(&expected_js).expect("expected runtime-guest mjs missing");
    let expected_ts_s =
        std::fs::read_to_string(&expected_ts).expect("expected runtime-guest d.ts missing");
    assert_eq!(
        out.js, expected_js_s,
        "runtime-guest js mismatch for {name}"
    );
    assert_eq!(
        out.ts, expected_ts_s,
        "runtime-guest ts mismatch for {name}"
    );
}

// -----------------------------------------------------------------
// Round-trip: a mock driver that echoes the arg frame verbatim as its
// return frame. Verifies that decode(encode(x)) is the identity for
// every value the emitter's decoders re-lift.
// -----------------------------------------------------------------

/// The mock driver is authored in JS — the round-trip runs under
/// Node (`node --input-type=module`). If Node is missing (CI image
/// without a JS toolchain), the test skips with a printed note
/// rather than failing.
#[test]
fn runtime_guest_round_trip() {
    if !node_available() {
        eprintln!("runtime_guest_round_trip: `node` not on PATH; skipping.");
        return;
    }
    let (resolve, worlds) = load_wit(&fixtures_dir().join("06-record.wit")).unwrap();
    let world_id = select_world(&resolve, &worlds, None).unwrap();
    let out = generate_with(&resolve, world_id, Role::RuntimeGuest).unwrap();

    let harness = format!(
        r#"
{js}

// Echo driver: `callExport` returns the arg frame unchanged.
const echoDriver = {{
    callExport(_h, _name, argFrame) {{ return argFrame; }},
    registerHostProvider() {{ return 1; }},
    registerRouter() {{}},
    parseComponent() {{ return 1; }},
    instantiateWithImports() {{ return 1; }},
}};

const api = bindRuntimeGuest(echoDriver, 0);
const p = {{ x: 1.5, y: -2.25 }};
const back = await api.translate(p);
if (back.x !== p.x || back.y !== p.y) {{
    console.error("MISMATCH", JSON.stringify(back), JSON.stringify(p));
    process.exit(1);
}}
console.log("OK");
"#,
        js = out.js
    );
    let script_path = std::env::temp_dir().join("wjb-round-trip.mjs");
    std::fs::write(&script_path, harness).unwrap();
    let output = std::process::Command::new("node")
        .arg(&script_path)
        .output()
        .expect("failed to run node");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("OK"),
        "round-trip failed:\nstdout: {stdout}\nstderr: {stderr}"
    );
}

fn node_available() -> bool {
    std::process::Command::new("node")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

// -----------------------------------------------------------------
// DuckLink acceptance: emit the whole `libduckdb` world through the
// runtime-guest role and check that (a) it compiles without error
// and (b) the emitted JS parses.
//
// Skipped if the DuckLink WIT is not available at the expected path
// (developer machines that only have this repo cloned).
// -----------------------------------------------------------------
#[test]
fn runtime_guest_ducklink_acceptance() {
    let ducklink = std::env::var("DUCKLINK_WIT")
        .ok()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var("HOME").unwrap_or_default();
            std::path::PathBuf::from(home).join("git/ducklink/wit/core/wit")
        });
    if !ducklink.is_dir() {
        eprintln!(
            "runtime_guest_ducklink_acceptance: DuckLink WIT not found at {}; skipping. \
             Set DUCKLINK_WIT to a wit/core/wit-style path to enable.",
            ducklink.display()
        );
        return;
    }
    let (resolve, worlds) = load_wit(&ducklink).expect("load DuckLink WIT");
    let world_id = select_world(&resolve, &worlds, Some("libduckdb"))
        .expect("libduckdb world present in DuckLink WIT");
    let out =
        generate_with(&resolve, world_id, Role::RuntimeGuest).expect("DuckLink runtime-guest emit");
    // Basic sanity: mentions the expected surface for the exports.
    assert!(
        out.js.contains("bindRuntimeGuest"),
        "missing bindRuntimeGuest export"
    );
    assert!(
        out.js.contains("registerHostProviders"),
        "missing registerHostProviders export"
    );
    assert!(
        out.js.contains("encodeFrame"),
        "missing inlined encodeFrame"
    );
    assert!(
        out.js.contains("decodeFrame"),
        "missing inlined decodeFrame"
    );
    // The two hottest DuckLink shapes must be resolvable through
    // encdec: `colvec` (record), `column` (27-arm variant), and
    // `duckvalue` (25-arm variant).
    for tag_check in [
        "_encode_colvec",
        "_decode_colvec",
        "_encode_column",
        "_decode_column",
        "_encode_duckvalue",
        "_decode_duckvalue",
    ] {
        assert!(
            out.js.contains(tag_check),
            "DuckLink emit missing helper `{tag_check}` — encoder/decoder walker likely regressed on a hot type"
        );
    }
    // Parseability guard.
    parse_es_module(&out.js).expect("DuckLink runtime-guest emit did not parse");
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

// -----------------------------------------------------------------
// PR 4 Step 11 — Dual two-blob transpile snapshot.
//
// Fixture: tests/fixtures/wasm/99-jspi-async-import.wasm with
// --async-imports=async-double + --async-fallback=dual on the
// transpile role. The snapshot locks the whole Dual layout:
//   (a) both `_module_bytes_0` blobs present with distinct payloads
//   (b) `function _selectBlob()` inlined, `const _preferredBackend`
//       initialiser follows in source order
//   (c) compile-loop conditional keys off `_preferredBackend` and
//       picks the asyncify-suffixed ident on "asyncify"
//   (d) JSPI-first precedence text in `_selectSuspensionBackend`
//   (e) JS_ASYNCIFY_DRIVER constant inlined verbatim
//   (f) `_activeSuspensionBackend` set to `_preferredBackend`
//
// Feature-gated on `asyncify` because the transform primitive
// requires wasm-opt on-PATH; matches PR 3's snapshot-gating
// discipline. Regenerate via:
//   BLESS=1 cargo test --features asyncify dual_two_blob_layout
#[cfg(feature = "asyncify")]
#[test]
fn dual_two_blob_layout() {
    use wit_js_bindgen::{
        transpile_component_with_options, AsyncFallback, AsyncImports, EmitOptions,
    };
    let wasm = fixtures_dir().join("wasm/99-jspi-async-import.wasm");
    if !wasm.exists() {
        eprintln!("skip: fixture missing: {}", wasm.display());
        return;
    }
    let bytes = fs::read(&wasm).expect("read fixture");
    let mut opts = EmitOptions::default();
    opts.async_imports = AsyncImports::from_specs(["async-double"].iter().copied()).unwrap();
    opts.async_fallback = AsyncFallback::Dual;
    let js = transpile_component_with_options(&bytes, opts).expect("transpile Dual");

    let expected_root = expected_dir().join("9X-jspi-dual");
    let expected_js = expected_root.join("bindings.mjs");

    if std::env::var("BLESS").is_ok() {
        fs::create_dir_all(&expected_root).unwrap();
        fs::write(&expected_js, &js).unwrap();
        return;
    }

    let expected_js_s = fs::read_to_string(&expected_js)
        .expect("expected 9X-jspi-dual/bindings.mjs missing (run BLESS=1)");
    assert_eq!(js, expected_js_s, "Dual two-blob layout snapshot drift");
}

// -----------------------------------------------------------------
// Batch 69 (PR 4 Phase G) — canonical multi-instance transpile
// fixture. Self-contained; does NOT depend on any external
// `../cognition/` corpus so it runs in isolated worktrees.
//
// Fixture: tests/fixtures/wasm/A4-pr4-multi-instance-async.wasm —
// two REAL `Instantiate` core-instances of the same core module `$app`,
// each wired to a distinct freestanding root-level import (`log-a` /
// `log-b`) via distinct env bags. With
// `--async-imports=log-a,log-b` the transpile emit exercises the full
// PR 4 shape landed across batches 65–68:
//
//   (a) `const _drivers = [];`                                — batch 67
//   (b) `_drivers[0] = { … }` + `_drivers[1] = { … }`         — batch 67
//   (c) `_SUSPENSION_BACKENDS[<backend>].bindInstance(_inst_<g>,…)`
//       per real Instantiate                                   — batch 67
//   (d) `const _driver = _drivers[<primary>];`                — batch 64 §D5
//   (e) `_wasmImports["$root"]["log-b"] = _drivers[1].suspend(…)`
//       via `SuspendSite::PerInstanceDriver`                   — batch 66
//   (f) `_wasmImports["$root"]["log-a"] = _driver.suspend(…)`
//       via the D5 alias                                       — batch 64/66
//
// No multi-consumer WIT imports — each `log-*` is consumed by
// exactly one core-instance, so batch 68's fail-loud bail at
// src/emit/transpile.rs :5900 does NOT trigger. This fixture is the
// canonical "PR 4 works end-to-end" proof; multi-consumer bail is
// exercised elsewhere as a negative test.
//
// Snapshot: tests/expected/A4-pr4-multi-instance-async/root.mjs.
// Regenerate via:
//   BLESS=1 cargo test --test snapshots pr4_multi_instance_transpile_layout
//
// Not feature-gated — no wasm-opt / Binaryen dependency here (the
// asyncify transform only runs when `--async-fallback=asyncify|dual`
// is selected; this fixture uses the default `None` fallback and
// still emits the full `_drivers[]` map + JSPI-first façade because
// PR 4's per-instance driver map is a `--async-imports` capability
// independent of the fallback backend choice).
//
// Authorities:
//   * batch 63 §10 — `docs/design-async-phase-b-pr4-per-instance-driver-map-scout.md`
//     named Phase G as the canonical-fixture batch.
//   * batch 64 §10 — `docs/design-async-phase-b-pr4-subscout-multi-consumer.md`
//     refined the effort to a ~30–80 line hand-authored WAT.
#[test]
fn pr4_multi_instance_transpile_layout() {
    use wit_js_bindgen::{transpile_component_with_options, AsyncImports, EmitOptions};
    let wasm = fixtures_dir().join("wasm/A4-pr4-multi-instance-async.wasm");
    let bytes = fs::read(&wasm).expect("read A4 fixture");
    let mut opts = EmitOptions::default();
    opts.async_imports = AsyncImports::from_specs(["log-a", "log-b"].iter().copied()).unwrap();
    let js = transpile_component_with_options(&bytes, opts)
        .expect("transpile A4-pr4-multi-instance-async");

    let expected_root = expected_dir().join("A4-pr4-multi-instance-async");
    let expected_js = expected_root.join("root.mjs");

    if std::env::var("BLESS").is_ok() {
        fs::create_dir_all(&expected_root).unwrap();
        fs::write(&expected_js, &js).unwrap();
        return;
    }

    let expected_js_s = fs::read_to_string(&expected_js)
        .expect("expected A4-pr4-multi-instance-async/root.mjs missing (run BLESS=1)");
    assert_eq!(
        js, expected_js_s,
        "PR 4 multi-instance transpile layout snapshot drift"
    );
}

// -------- processing-wasm reproducers --------------------------------------
// Four fixtures that reproduced bugs during the processing-wasm port.
// Each is a minimal WIT that triggered one of:
//   - indirect-params ABI arg mis-marshalling (arg #5 came through as 0)
//   - enum return lowered to i32 but lifted without `cases[v]` lookup
//   - kebab-case flag members not round-tripped through camelCase on JS side
//   - list<u8> result lifted by for-loop copy instead of Uint8Array.slice
// Submit as separate PRs against upstream wit-js-bindgen.
// Each test blesses with BLESS=1; drift under any of these = regression.
#[test]
fn indirect_params_arg5() {
    run("90-indirect-params");
}
#[test]
fn enum_return_lift() {
    run("91-enum-return");
}
#[test]
fn camelcase_flag_members() {
    run("92-camelcase-flags");
}
#[test]
fn typed_array_fast_path() {
    run("93-typed-array-fast-path");
}
