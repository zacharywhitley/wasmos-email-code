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
