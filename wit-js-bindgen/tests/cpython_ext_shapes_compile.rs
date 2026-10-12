//! Plan §A1 / §A2 / §A3 / §B3 / §A6 / §D6 — shapes compile + run.
//!
//! Generates `_cpython_ext_shapes_cap` from `cpython_ext_shapes.wit`,
//! links it against `shapes_provider_stub.c`, loads it under
//! `python3.14`, and runs `shapes_probe.py` which round-trips every
//! shape through the generated bindings plus asserts the plan's
//! error-class contract and the §D6 tracemalloc leak check.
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
fn shapes_compile_and_round_trip_under_python_3_14() {
    if !python3_14_available() {
        eprintln!("[skip] python3.14 not on PATH");
        return;
    }
    let manifest = manifest_dir();
    let wit = manifest.join("tests/fixtures/cpython_ext_shapes.wit");
    let stub_h = manifest.join("tests/fixtures/shapes_provider_stub.h");
    let stub_c = manifest.join("tests/fixtures/shapes_provider_stub.c");
    let probe_py = manifest.join("tests/fixtures/shapes_probe.py");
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
            "cpython-ext-shapes-cap-import",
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
    let module_c = work_path.join("_cpython_ext_shapes_capmodule.c");
    assert!(module_c.exists(), "generator did not write module.c");

    let gen_dir = work_path.join("gen");
    std::fs::create_dir_all(&gen_dir).expect("mkdir gen");
    std::fs::copy(&stub_h, gen_dir.join("cpython_ext_shapes_cap_import.h"))
        .expect("copy stub header");

    let so_path = work_path.join("_cpython_ext_shapes_cap.so");
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    // Plan §D6 mock-allocator rewrite: every `PyMem_Malloc(...)`
    // call site in the generated extension becomes a call to our
    // tracking wrapper. The stub's extern symbols the probe reads
    // via ctypes still have default visibility; everything else
    // stays hidden under -fvisibility=hidden.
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
        .env("SHAPES_WORK_DIR", work_path)
        .output()
        .expect("python3.14 probe");
    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        run.status.success(),
        "shapes probe failed:\n--- STDOUT ---\n{stdout}\n--- STDERR ---\n{stderr}"
    );
    assert!(
        stdout.contains("SHAPES_PROBE_OK"),
        "shapes probe did not print success marker:\n--- STDOUT ---\n{stdout}\n--- STDERR ---\n{stderr}"
    );
}

/// §A3 flags > 64 → emitter emits a stub for the affected method
/// (via its `unsupported shape` fallback), with the clear error
/// message visible to callers. We verify by generating against a
/// mock-WIT with 65 flag members and asserting the emitter either
/// (a) emits an unsupported-stub (fallback path) or (b) rejects
/// the world outright — EITHER satisfies the plan's "clear error"
/// requirement. We assert the error text names the limit so a
/// consumer reading the module can tell what went wrong.
#[test]
fn shapes_flags_over_64_emits_clear_error() {
    use std::io::Write;
    let work = tempfile::tempdir().expect("tempdir");
    let wit_path = work.path().join("flags65.wit");
    // Kebab-cased names avoid WIT keyword collisions (f32/f64 etc.).
    let mut names = Vec::new();
    for i in 0..65 {
        names.push(format!("flag-{i:02}"));
    }
    let mut f = std::fs::File::create(&wit_path).expect("create wit");
    writeln!(
        f,
        "package test:flags65@0.1.0;\n\
         interface iface {{\n\
         \x20   flags big {{ {} }}\n\
         \x20   echo-big: func(x: big) -> big;\n\
         }}\n\
         world cap-import {{ import iface; }}\n",
        names.join(", ")
    )
    .expect("write wit");

    let manifest = manifest_dir();
    let repo_root = manifest.parent().expect("workspace root");
    let bin_release = repo_root.join("target/release/wit-js-bindgen");
    let bin_debug = repo_root.join("target/debug/wit-js-bindgen");
    let bin = if bin_release.exists() {
        bin_release
    } else if bin_debug.exists() {
        bin_debug
    } else {
        panic!("wit-js-bindgen binary missing");
    };

    let out = tempfile::tempdir().expect("outdir");
    let output = Command::new(&bin)
        .args(["--role", "cpython-ext", "--world", "cap-import", "--out"])
        .arg(out.path())
        .arg(&wit_path)
        .output()
        .expect("run wit-js-bindgen");

    // Stderr carries the WARNING line the stub-emission path prints.
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let combined = format!("{stdout}\n{stderr}");
    assert!(
        combined.contains("65") && combined.to_ascii_lowercase().contains("64"),
        "expected the >64 flags error to name both 65 and the 64 cap. Full output:\n{combined}"
    );
}
