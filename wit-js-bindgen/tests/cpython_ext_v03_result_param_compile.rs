//! v0.3 §A1 — `result<T, E>` as PARAMETER compiles + runs.
//!
//! Generates `_cpython_ext_v03_result_param_cap` from the §A1 fixture
//! WIT, links against `v03_result_param_stub.c`, loads under python3.14,
//! runs `v03_result_param_probe.py`.
//!
//! Skips if `python3.14` is not on PATH.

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
fn v03_result_param_compiles_and_runs_under_python_3_14() {
    if !python3_14_available() {
        eprintln!("[skip] python3.14 not on PATH");
        return;
    }
    let manifest = manifest_dir();
    let wit = manifest.join("tests/fixtures/cpython_ext_v03_result_param.wit");
    let stub_h = manifest.join("tests/fixtures/v03_result_param_stub.h");
    let stub_c = manifest.join("tests/fixtures/v03_result_param_stub.c");
    let probe_py = manifest.join("tests/fixtures/v03_result_param_probe.py");
    for p in [&wit, &stub_h, &stub_c, &probe_py] {
        assert!(p.exists(), "missing fixture: {}", p.display());
    }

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

    let pycfg = Command::new("python3.14")
        .args(["-c", "import sysconfig; print(sysconfig.get_paths()['include'])"])
        .output()
        .expect("python3.14 sysconfig");
    assert!(pycfg.status.success());
    let include_dir = String::from_utf8_lossy(&pycfg.stdout).trim().to_string();

    let work = tempfile::tempdir().expect("tempdir");
    let work_path = work.path();

    let gen = Command::new(&bin)
        .args([
            "--role",
            "cpython-ext",
            "--world",
            "cpython-ext-v03-result-param-cap-import",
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
    let module_c = work_path.join("_cpython_ext_v03_result_param_capmodule.c");
    assert!(module_c.exists(), "generator did not write module.c");

    let gen_dir = work_path.join("gen");
    std::fs::create_dir_all(&gen_dir).expect("mkdir gen");
    std::fs::copy(&stub_h, gen_dir.join("cpython_ext_v03_result_param_cap_import.h"))
        .expect("copy stub header");

    let so_path = work_path.join("_cpython_ext_v03_result_param_cap.so");
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let compile = Command::new(cc)
        .args([
            "-shared",
            "-fPIC",
            "-undefined",
            "dynamic_lookup",
            "-O0",
            "-g",
            "-Wno-everything",
            "-DPyMem_Malloc=wasmos_mock_PyMem_Malloc",
            "-DPyMem_Free=wasmos_mock_PyMem_Free",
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

    let run = Command::new("python3.14")
        .arg(&probe_py)
        .env("V03_RESULT_PARAM_WORK_DIR", work_path)
        .output()
        .expect("python3.14 probe");
    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        run.status.success(),
        "v03 result-param probe failed:\n--- STDOUT ---\n{stdout}\n--- STDERR ---\n{stderr}"
    );
    assert!(
        stdout.contains("V03_RESULT_PARAM_PROBE_OK"),
        "probe did not print success marker:\n--- STDOUT ---\n{stdout}\n--- STDERR ---\n{stderr}"
    );
}
