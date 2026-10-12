//! Plan §Checkpoint-C §C6 — tp_dealloc exactly-once validation.
//!
//! Builds the generated counter cap module against a test-only stub
//! provider that EXPORTS `_wasmos_test_drop_count_counter` /
//! `_wasmos_test_live_count_counter` globals with default visibility
//! so ctypes can read them from Python side. Then invokes python3.14
//! on `counter_dealloc_probe.py`, which asserts tp_dealloc drops
//! exactly once per owned instance via counted-drop reads of the
//! stub's globals.
//!
//! Preflight: skips if `python3.14` is not on PATH (CI without a
//! Python 3.14 toolchain). On the maintainer's Mac the test is a
//! blocking gate; without 3.14, the Rust emitter test and the pylon
//! acceptance suite still cover the plan's other C6 points.

use std::path::PathBuf;
use std::process::Command;

fn python3_14_available() -> bool {
    Command::new("python3.14")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn c6_counter_dealloc_exactly_once_native_run() {
    if !python3_14_available() {
        eprintln!("[skip] python3.14 not on PATH — see fixtures/README");
        return;
    }

    // ─── Preflight: binary + source files ────────────────────────
    let manifest = manifest_dir();
    let wit = manifest.join("tests/fixtures/cpython_ext_counter.wit");
    let stub_h = manifest.join("tests/fixtures/counter_provider_stub.h");
    let stub_c = manifest.join("tests/fixtures/counter_provider_stub.c");
    let probe_py = manifest.join("tests/fixtures/counter_dealloc_probe.py");
    for p in [&wit, &stub_h, &stub_c, &probe_py] {
        assert!(p.exists(), "missing fixture: {}", p.display());
    }

    // The wit-js-bindgen binary — favor the release build the
    // workspace typically uses; fall back to debug.
    let repo_root = manifest.parent().expect("workspace root");
    let bin_release = repo_root.join("target/release/wit-js-bindgen");
    let bin_debug = repo_root.join("target/debug/wit-js-bindgen");
    let bin = if bin_release.exists() {
        bin_release
    } else if bin_debug.exists() {
        bin_debug
    } else {
        panic!(
            "wit-js-bindgen binary missing — build with `cargo build -p wit-js-bindgen --release`"
        );
    };

    // ─── Discover Python 3.14 build config ───────────────────────
    let pycfg = Command::new("python3.14")
        .args(["-c", "import sysconfig,sys; p=sysconfig.get_paths(); print(p['include'])"])
        .output()
        .expect("python3.14 sysconfig");
    assert!(pycfg.status.success(), "python3.14 sysconfig failed");
    let include_dir = String::from_utf8_lossy(&pycfg.stdout).trim().to_string();

    // ─── Scratch directory ───────────────────────────────────────
    let work = tempfile::tempdir().expect("tempdir");
    let work_path = work.path();

    // ─── Generate the counter cap ────────────────────────────────
    let gen = Command::new(&bin)
        .args([
            "--role",
            "cpython-ext",
            "--world",
            "cpython-ext-counter-cap-import",
            "--out",
        ])
        .arg(work_path)
        .arg(&wit)
        .output()
        .expect("wit-js-bindgen run");
    assert!(
        gen.status.success(),
        "wit-js-bindgen failed:\nSTDOUT:\n{}\nSTDERR:\n{}",
        String::from_utf8_lossy(&gen.stdout),
        String::from_utf8_lossy(&gen.stderr)
    );
    let module_c = work_path.join("_cpython_ext_counter_capmodule.c");
    assert!(module_c.exists(), "generator did not write _*_capmodule.c");

    // ─── Stage gen/<name>_import.h (stub) ────────────────────────
    let gen_dir = work_path.join("gen");
    std::fs::create_dir_all(&gen_dir).expect("mkdir gen");
    std::fs::copy(&stub_h, gen_dir.join("cpython_ext_counter_cap_import.h"))
        .expect("copy stub header");

    // ─── Compile .so ─────────────────────────────────────────────
    // macOS Python extension convention: -undefined dynamic_lookup
    // lets Python symbols resolve against the embedding interpreter
    // at import time, so we do NOT link libpython here.
    let so_path = work_path.join("_cpython_ext_counter_cap.so");
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let compile = Command::new(cc)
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
        .arg(&include_dir)
        .arg("-I")
        .arg(work_path)
        .arg(&module_c)
        .arg(&stub_c)
        .arg("-o")
        .arg(&so_path)
        .output()
        .expect("cc run");
    assert!(
        compile.status.success(),
        "cc failed:\nSTDOUT:\n{}\nSTDERR:\n{}",
        String::from_utf8_lossy(&compile.stdout),
        String::from_utf8_lossy(&compile.stderr)
    );
    assert!(so_path.exists(), "cc did not produce .so");

    // ─── Run the dealloc probe ───────────────────────────────────
    let run = Command::new("python3.14")
        .arg(&probe_py)
        .env("COUNTER_WORK_DIR", work_path)
        .output()
        .expect("python3.14 probe run");
    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        run.status.success(),
        "dealloc probe failed:\n--- STDOUT ---\n{stdout}\n--- STDERR ---\n{stderr}"
    );
    assert!(
        stdout.contains("COUNTER_DEALLOC_OK"),
        "dealloc probe did not print success marker:\n--- STDOUT ---\n{stdout}\n--- STDERR ---\n{stderr}"
    );
}
