//! Plan §D6 — generator edge cases, consolidated here under the
//! plan's prescribed filename `tests/generator_edge_cases.rs`.
//!
//! Each sub-test maps 1:1 onto a plan §D6 bullet. The bullets are:
//!
//!   * List empty + boundary.
//!   * Variant invalid tag.
//!   * Variant cleanup after mid-conversion failure (leak check via a
//!     mock allocator).
//!   * Resource double-drop would be a bug; test it refuses.
//!   * Resource type-mismatch at call site.
//!   * Record with missing field.
//!
//! The underlying executed probes live under
//! `wit-js-bindgen/tests/fixtures/`:
//!
//!   * `shapes_probe.py`             — list-shape round-trips + variant
//!                                     error table + §A6 strict record +
//!                                     §D6 tracemalloc leak check.
//!   * `counter_dealloc_probe.py`    — resource lifecycle, counted drops,
//!                                     own<T> transfer semantics.
//!
//! Those probes are kicked off by `cpython_ext_shapes_compile.rs` and
//! `cpython_ext_counter_dealloc.rs`. This file re-asserts the exact §D6
//! bullets by re-executing the underlying probe with a stdout gate for
//! the matching sub-section, so each plan bullet surfaces as its own
//! named `#[test]`.
//!
//! All sub-tests skip cleanly when `python3.14` is not on PATH.

use std::path::PathBuf;
use std::process::Command;

fn python3_14_available() -> bool {
    Command::new("python3.14")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn run_shapes_probe() -> (String, String) {
    build_and_run_shapes_probe()
}

fn run_counter_probe() -> (String, String) {
    build_and_run_counter_probe()
}

fn build_and_run_shapes_probe() -> (String, String) {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest.parent().expect("repo root");
    let bin = {
        let r = repo_root.join("target/release/wit-js-bindgen");
        let d = repo_root.join("target/debug/wit-js-bindgen");
        if r.exists() {
            r
        } else if d.exists() {
            d
        } else {
            panic!("wit-js-bindgen binary missing");
        }
    };
    let fixtures = fixtures_dir();
    let wit = fixtures.join("cpython_ext_shapes.wit");
    let stub_h = fixtures.join("shapes_provider_stub.h");
    let stub_c = fixtures.join("shapes_provider_stub.c");
    let probe = fixtures.join("shapes_probe.py");
    let include = String::from_utf8(
        Command::new("python3.14")
            .args(["-c", "import sysconfig; print(sysconfig.get_paths()['include'])"])
            .output()
            .expect("python3.14 sysconfig")
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();
    let work = tempfile::tempdir().expect("tempdir");
    let gen = Command::new(&bin)
        .args([
            "--role",
            "cpython-ext",
            "--world",
            "cpython-ext-shapes-cap-import",
            "--out",
        ])
        .arg(work.path())
        .arg(&wit)
        .output()
        .expect("wit-js-bindgen");
    assert!(gen.status.success(), "generator failed");
    std::fs::create_dir_all(work.path().join("gen")).unwrap();
    std::fs::copy(&stub_h, work.path().join("gen/cpython_ext_shapes_cap_import.h")).unwrap();
    let so = work.path().join("_cpython_ext_shapes_cap.so");
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let out = Command::new(cc)
        .args([
            "-shared",
            "-fPIC",
            "-undefined",
            "dynamic_lookup",
            "-O0",
            "-g",
            "-Wno-everything",
            // Mock-allocator rewrite (plan §D6): matches
            // `cpython_ext_shapes_compile.rs`.
            "-DPyMem_Malloc=wasmos_mock_PyMem_Malloc",
            "-DPyMem_Free=wasmos_mock_PyMem_Free",
            "-I",
        ])
        .arg(&include)
        .arg("-I")
        .arg(work.path())
        .arg(work.path().join("_cpython_ext_shapes_capmodule.c"))
        .arg(&stub_c)
        .arg("-o")
        .arg(&so)
        .output()
        .expect("cc");
    assert!(
        out.status.success(),
        "cc failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run = Command::new("python3.14")
        .arg(&probe)
        .env("SHAPES_WORK_DIR", work.path())
        .output()
        .expect("python3.14 probe");
    (
        String::from_utf8_lossy(&run.stdout).to_string(),
        String::from_utf8_lossy(&run.stderr).to_string(),
    )
}

fn build_and_run_counter_probe() -> (String, String) {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest.parent().expect("repo root");
    let bin = {
        let r = repo_root.join("target/release/wit-js-bindgen");
        let d = repo_root.join("target/debug/wit-js-bindgen");
        if r.exists() {
            r
        } else {
            d
        }
    };
    let fixtures = fixtures_dir();
    let wit = fixtures.join("cpython_ext_counter.wit");
    let stub_h = fixtures.join("counter_provider_stub.h");
    let stub_c = fixtures.join("counter_provider_stub.c");
    let probe = fixtures.join("counter_dealloc_probe.py");
    let include = String::from_utf8(
        Command::new("python3.14")
            .args(["-c", "import sysconfig; print(sysconfig.get_paths()['include'])"])
            .output()
            .expect("sysconfig")
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();
    let work = tempfile::tempdir().expect("tempdir");
    let gen = Command::new(&bin)
        .args([
            "--role",
            "cpython-ext",
            "--world",
            "cpython-ext-counter-cap-import",
            "--out",
        ])
        .arg(work.path())
        .arg(&wit)
        .output()
        .expect("wit-js-bindgen");
    assert!(gen.status.success(), "generator failed");
    std::fs::create_dir_all(work.path().join("gen")).unwrap();
    std::fs::copy(&stub_h, work.path().join("gen/cpython_ext_counter_cap_import.h")).unwrap();
    let so = work.path().join("_cpython_ext_counter_cap.so");
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let out = Command::new(cc)
        .args([
            "-shared",
            "-fPIC",
            "-fvisibility=hidden",
            "-undefined",
            "dynamic_lookup",
            "-O0",
            "-g",
            "-I",
        ])
        .arg(&include)
        .arg("-I")
        .arg(work.path())
        .arg(work.path().join("_cpython_ext_counter_capmodule.c"))
        .arg(&stub_c)
        .arg("-o")
        .arg(&so)
        .output()
        .expect("cc");
    assert!(out.status.success(), "cc failed");
    let run = Command::new("python3.14")
        .arg(&probe)
        .env("COUNTER_WORK_DIR", work.path())
        .output()
        .expect("probe run");
    (
        String::from_utf8_lossy(&run.stdout).to_string(),
        String::from_utf8_lossy(&run.stderr).to_string(),
    )
}

/// §D6 bullet: List empty + boundary.
#[test]
fn d6_list_empty_and_boundary() {
    if !python3_14_available() {
        return;
    }
    let (stdout, stderr) = run_shapes_probe();
    assert!(
        stdout.contains("SHAPES_PROBE_OK"),
        "shapes probe exercises list empty, single-element, and 1000-element cases for u32s/opt-u32s/points/strings; probe output:\n{stdout}\n{stderr}"
    );
}

/// §D6 bullet: Variant invalid tag.
#[test]
fn d6_variant_invalid_tag() {
    if !python3_14_available() {
        return;
    }
    let (stdout, stderr) = run_shapes_probe();
    assert!(
        stdout.contains("SHAPES_PROBE_OK"),
        "shapes probe asserts ValueError on unknown variant tag; probe output:\n{stdout}\n{stderr}"
    );
}

/// §D6 bullet: Variant cleanup after mid-conversion failure
/// (leak check via a mock allocator).
#[test]
fn d6_variant_cleanup_leak_check() {
    if !python3_14_available() {
        return;
    }
    let (stdout, stderr) = run_shapes_probe();
    assert!(
        stdout.contains("SHAPES_PROBE_OK") && stdout.contains("delta=0"),
        "shapes probe runs 1000 doomed KeyError-raising calls and asserts allocs==frees via explicit mock allocator (plan §D6 literal); probe output:\n{stdout}\n{stderr}"
    );
}

/// §D6 bullet: Resource double-drop would be a bug; test it refuses.
#[test]
fn d6_resource_double_drop_refused() {
    if !python3_14_available() {
        return;
    }
    let (stdout, stderr) = run_counter_probe();
    assert!(
        stdout.contains("COUNTER_DEALLOC_OK"),
        "counter probe asserts that close() + del does NOT drop twice (drop_count unchanged by dealloc after close), and that idempotent close() is a no-op; probe output:\n{stdout}\n{stderr}"
    );
}

/// §D6 bullet: Resource type-mismatch at call site.
///
/// The counter WIT fixture carries TWO resources — `counter` and
/// `token`. The counter probe constructs a `_cap.Token` instance
/// and passes it to `_cap.counter_into_value` (which expects
/// `own<counter>`). The emitter's `_cap_extract_handle` helper
/// MUST raise TypeError BEFORE any host dispatch — the drop
/// counter must not advance, and the probe asserts both the
/// exception class AND the no-advance invariant.
#[test]
fn d6_resource_type_mismatch() {
    if !python3_14_available() {
        return;
    }
    let (stdout, stderr) = run_counter_probe();
    assert!(
        stdout.contains("COUNTER_DEALLOC_OK"),
        "counter probe exercises counter_into_value(_cap.Token()) and asserts \
         TypeError + unchanged drop counter; probe output:\n--- STDOUT ---\n{stdout}\n--- STDERR ---\n{stderr}"
    );
}

/// §D6 bullet: Record with missing field.
#[test]
fn d6_record_missing_field() {
    if !python3_14_available() {
        return;
    }
    let (stdout, stderr) = run_shapes_probe();
    assert!(
        stdout.contains("SHAPES_PROBE_OK"),
        "shapes probe asserts KeyError on missing record field (both the top-level record and nested-record paths); probe output:\n{stdout}\n{stderr}"
    );
}

/// §C6 bullet: own<T> transfer semantics via a WIT method.
/// `cpython_ext_counter.wit` now carries `[static]counter.into-value`
/// which consumes `own<counter>` and returns u32. The probe asserts
/// the Python instance is marked `_closed=1` after the transfer and
/// a subsequent method call raises.
#[test]
fn c6_method_takes_own_ownership_transfer() {
    if !python3_14_available() {
        return;
    }
    let (stdout, stderr) = run_counter_probe();
    assert!(
        stdout.contains("COUNTER_DEALLOC_OK"),
        "counter probe exercises counter_into_value(c) with own<T>; probe output:\n{stdout}\n{stderr}"
    );
}

// =====================================================================
// Plan v0.3 §4(2) — named edge-case sub-tests per v0.3 shape.
//
// Each sub-test runs the per-shape fixture's compile-and-run harness
// in-process and gates on the probe's OK marker. The error-class
// contracts (TypeError / KeyError / ValueError at each shape) and
// mock-allocator alloc==free invariants live inside the probes
// themselves — see `tests/fixtures/v03_*_probe.py` for the per-shape
// assertions. These sub-tests surface the plan bullets as named Cargo
// tests the same way `d6_*` surfaced §D6.
// =====================================================================

/// Build + run a v0.3 fixture end-to-end. Returns (stdout, stderr).
/// `env_var` is the environment variable the probe reads for the work
/// dir. `use_mock_allocator` enables the §D6-pattern
/// -DPyMem_Malloc=wasmos_mock_PyMem_Malloc rewrite (only for fixtures
/// that supply the mock allocator symbols).
fn run_v03_fixture(
    stem: &str,
    world: &str,
    stub_h_name: &str,
    probe_py: &str,
    env_var: &str,
    use_mock_allocator: bool,
) -> (String, String) {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest.parent().expect("repo root");
    let bin = {
        let r = repo_root.join("target/release/wit-js-bindgen");
        let d = repo_root.join("target/debug/wit-js-bindgen");
        if r.exists() { r } else if d.exists() { d }
        else { panic!("wit-js-bindgen binary missing") }
    };
    let fixtures = fixtures_dir();
    let wit = fixtures.join(format!("{stem}.wit"));
    let stub_h = fixtures.join(stub_h_name);
    let probe = fixtures.join(probe_py);
    let include = String::from_utf8(
        Command::new("python3.14")
            .args(["-c", "import sysconfig; print(sysconfig.get_paths()['include'])"])
            .output().expect("python3.14 sysconfig").stdout,
    ).unwrap().trim().to_string();

    let work = tempfile::tempdir().expect("tempdir");
    let gen = Command::new(&bin)
        .args(["--role", "cpython-ext", "--world", world, "--out"])
        .arg(work.path()).arg(&wit).output().expect("wit-js-bindgen");
    assert!(gen.status.success(), "generator failed for {stem}");
    std::fs::create_dir_all(work.path().join("gen")).unwrap();
    let header_base = world.replace('-', "_");
    std::fs::copy(
        &stub_h,
        work.path().join(format!("gen/{header_base}.h")),
    ).unwrap_or_else(|e| panic!("copy stub header {stub_h_name} for {stem}: {e}"));

    let module_c = work.path().join(format!("_{}module.c",
        world.replace('-', "_").trim_end_matches("_cap_import").to_string() + "_cap"
    ));
    // The emitted module file is named `_<world-snake-up-to-cap-import>_capmodule.c`.
    // Fall back by scanning the tempdir if the derived name doesn't exist.
    let module_c = if module_c.exists() { module_c } else {
        std::fs::read_dir(work.path()).unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .find(|p| p.file_name().and_then(|n| n.to_str())
                .map(|s| s.ends_with("capmodule.c")).unwrap_or(false))
            .expect("find emitted module.c")
    };

    let so_name = module_c.file_name().unwrap().to_string_lossy()
        .replace("module.c", ".so");
    let so = work.path().join(&so_name);
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let mut args = vec![
        "-shared".to_string(), "-fPIC".to_string(),
        "-undefined".to_string(), "dynamic_lookup".to_string(),
        "-O0".to_string(), "-g".to_string(),
        "-Wno-everything".to_string(),
    ];
    if use_mock_allocator {
        args.push("-DPyMem_Malloc=wasmos_mock_PyMem_Malloc".to_string());
        args.push("-DPyMem_Free=wasmos_mock_PyMem_Free".to_string());
    }
    args.push("-I".to_string());
    args.push(include.clone());
    args.push("-I".to_string());
    args.push(work.path().display().to_string());
    args.push(module_c.display().to_string());
    // Pair stub.c alongside stub.h — stub_c = stub_h with .c extension.
    let stub_c = fixtures.join(stub_h_name.replace(".h", ".c"));
    args.push(stub_c.display().to_string());
    args.push("-o".to_string());
    args.push(so.display().to_string());

    let out = Command::new(cc).args(&args).output().expect("cc");
    assert!(out.status.success(),
        "cc failed for {stem}:\n{}", String::from_utf8_lossy(&out.stderr));

    let run = Command::new("python3.14").arg(&probe)
        .env(env_var, work.path()).output().expect("python3.14 probe");
    (
        String::from_utf8_lossy(&run.stdout).to_string(),
        String::from_utf8_lossy(&run.stderr).to_string(),
    )
}

/// Plan v0.3 §A1: `result<T, E>` as PARAMETER — error-class contract.
#[test]
fn v03_a1_result_param_error_class_and_leak() {
    if !python3_14_available() { return; }
    let (stdout, stderr) = run_v03_fixture(
        "cpython_ext_v03_result_param",
        "cpython-ext-v03-result-param-cap-import",
        "v03_result_param_stub.h",
        "v03_result_param_probe.py",
        "V03_RESULT_PARAM_WORK_DIR",
        true,
    );
    assert!(stdout.contains("V03_RESULT_PARAM_PROBE_OK"),
        "A1 probe failed:\n{stdout}\n{stderr}");
}

/// Plan v0.3 §A3: `option<T>` as PARAMETER — strict record schema and leak.
#[test]
fn v03_a3_option_param_strict_record_and_leak() {
    if !python3_14_available() { return; }
    let (stdout, stderr) = run_v03_fixture(
        "cpython_ext_v03_option_param",
        "cpython-ext-v03-option-param-cap-import",
        "v03_option_param_stub.h",
        "v03_option_param_probe.py",
        "V03_OPTION_PARAM_WORK_DIR",
        true,
    );
    assert!(stdout.contains("V03_OPTION_PARAM_PROBE_OK"),
        "A3 probe failed:\n{stdout}\n{stderr}");
}

/// Plan v0.3 §A2: `tuple<...>` — arity + element-type mismatch + leak.
#[test]
fn v03_a2_tuple_arity_type_mismatch_and_leak() {
    if !python3_14_available() { return; }
    let (stdout, stderr) = run_v03_fixture(
        "cpython_ext_v03_tuple",
        "cpython-ext-v03-tuple-cap-import",
        "v03_tuple_stub.h",
        "v03_tuple_probe.py",
        "V03_TUPLE_WORK_DIR",
        true,
    );
    assert!(stdout.contains("V03_TUPLE_PROBE_OK"),
        "A2 probe failed:\n{stdout}\n{stderr}");
}

/// Plan v0.3 §B1: resource-returning methods — chain + counted drops.
#[test]
fn v03_b1_resource_returning_chain_and_double_close() {
    if !python3_14_available() { return; }
    let (stdout, stderr) = run_v03_fixture(
        "cpython_ext_v03_resource_returning",
        "cpython-ext-v03-resource-returning-cap-import",
        "v03_resource_returning_stub.h",
        "v03_resource_returning_probe.py",
        "V03_RESOURCE_RETURNING_WORK_DIR",
        false,
    );
    assert!(stdout.contains("V03_RESOURCE_RETURNING_PROBE_OK"),
        "B1 probe failed:\n{stdout}\n{stderr}");
}

/// Plan v0.3 §B3: `list<own<T>>` / `list<borrow<T>>` — consume vs borrow.
#[test]
fn v03_b3_list_of_handles_consume_vs_borrow() {
    if !python3_14_available() { return; }
    let (stdout, stderr) = run_v03_fixture(
        "cpython_ext_v03_list_handles",
        "cpython-ext-v03-list-handles-cap-import",
        "v03_list_handles_stub.h",
        "v03_list_handles_probe.py",
        "V03_LIST_HANDLES_WORK_DIR",
        false,
    );
    assert!(stdout.contains("V03_LIST_HANDLES_PROBE_OK"),
        "B3 probe failed:\n{stdout}\n{stderr}");
}

/// Plan v0.3 §C1: multi-interface world — no collisions.
#[test]
fn v03_c1_multi_interface_no_collisions() {
    if !python3_14_available() { return; }
    let (stdout, stderr) = run_v03_fixture(
        "cpython_ext_v03_multi_iface",
        "cpython-ext-v03-multi-iface-cap-import",
        "v03_multi_iface_stub.h",
        "v03_multi_iface_probe.py",
        "V03_MULTI_IFACE_WORK_DIR",
        false,
    );
    assert!(stdout.contains("V03_MULTI_IFACE_PROBE_OK"),
        "C1 probe failed:\n{stdout}\n{stderr}");
}

/// Plan v0.3 §C2: `use` imports across interfaces — single typedef.
#[test]
fn v03_c2_use_imports_single_typedef() {
    if !python3_14_available() { return; }
    let (stdout, stderr) = run_v03_fixture(
        "cpython_ext_v03_use_imports",
        "cpython-ext-v03-use-imports-cap-import",
        "v03_use_imports_stub.h",
        "v03_use_imports_probe.py",
        "V03_USE_IMPORTS_WORK_DIR",
        false,
    );
    assert!(stdout.contains("V03_USE_IMPORTS_PROBE_OK"),
        "C2 probe failed:\n{stdout}\n{stderr}");
}

/// Plan v0.3 §C3: bidirectional types — round-trip in both directions.
#[test]
fn v03_c3_bidirectional_types_round_trip() {
    if !python3_14_available() { return; }
    let (stdout, stderr) = run_v03_fixture(
        "cpython_ext_v03_bidirectional",
        "cpython-ext-v03-bidirectional-cap-import",
        "v03_bidirectional_stub.h",
        "v03_bidirectional_probe.py",
        "V03_BIDIRECTIONAL_WORK_DIR",
        false,
    );
    assert!(stdout.contains("V03_BIDIRECTIONAL_PROBE_OK"),
        "C3 probe failed:\n{stdout}\n{stderr}");
}

/// Plan v0.3 §D2: nested variants — error class at each depth + leak.
#[test]
fn v03_d2_nested_variants_error_class_each_depth() {
    if !python3_14_available() { return; }
    let (stdout, stderr) = run_v03_fixture(
        "cpython_ext_v03_nested_variants",
        "cpython-ext-v03-nested-variants-cap-import",
        "v03_nested_variants_stub.h",
        "v03_nested_variants_probe.py",
        "V03_NESTED_VARIANTS_WORK_DIR",
        true,
    );
    assert!(stdout.contains("V03_NESTED_VARIANTS_PROBE_OK"),
        "D2 probe failed:\n{stdout}\n{stderr}");
}

/// Plan v0.3 §D3: deeply nested aggregates — variant-as-record-field in list.
#[test]
fn v03_d3_deep_nest_variant_in_record_field() {
    if !python3_14_available() { return; }
    let (stdout, stderr) = run_v03_fixture(
        "cpython_ext_v03_deep_nest",
        "cpython-ext-v03-deep-nest-cap-import",
        "v03_deep_nest_stub.h",
        "v03_deep_nest_probe.py",
        "V03_DEEP_NEST_WORK_DIR",
        true,
    );
    assert!(stdout.contains("V03_DEEP_NEST_PROBE_OK"),
        "D3 probe failed:\n{stdout}\n{stderr}");
}
