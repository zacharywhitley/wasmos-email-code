//! v0.3 §E1 — real-consumer validation.
//!
//! Generates `_cpython_ext_v03_realworld_sockets_cap` from the sockets-
//! shaped fixture, generates the companion `.h`/`.c` via wit-bindgen-c,
//! and compiles them together. Validates that the v0.3 emitter output
//! works against ACTUAL wit-bindgen-c output (not just hand-authored
//! stubs), on a WIT that exercises:
//!
//! - result<T, E> return (v0.2) + result<_, E> return (v0.2)
//! - tuple<...> param + return (v0.3 §A2)
//! - option<T> param (v0.3 §A3)
//! - variant with tuple arms (v0.3 §D2 adjacent)
//! - borrow<T> param (v0.2)
//! - multi-interface world (v0.3 §C1)
//! - use imports across interfaces (v0.3 §C2)
//! - bidirectional types — ip-socket-address used both ways (v0.3 §C3)
//! - use-imported enum return (v0.3 §C3 Type-alias recursion)
//!
//! Skips if `python3.14` or `wit-bindgen` is not on PATH.

use std::path::PathBuf;
use std::process::Command;

fn python3_14_available() -> bool {
    Command::new("python3.14")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn wit_bindgen_available() -> bool {
    Command::new("wit-bindgen")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn v03_realworld_sockets_compiles_against_real_wit_bindgen_c() {
    if !python3_14_available() {
        eprintln!("[skip] python3.14 not on PATH");
        return;
    }
    if !wit_bindgen_available() {
        eprintln!("[skip] wit-bindgen not on PATH");
        return;
    }
    let manifest = manifest_dir();
    let wit = manifest.join("tests/fixtures/cpython_ext_v03_realworld_sockets.wit");
    assert!(wit.exists());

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

    let pycfg = Command::new("python3.14")
        .args(["-c", "import sysconfig; print(sysconfig.get_paths()['include'])"])
        .output()
        .expect("python3.14 sysconfig");
    assert!(pycfg.status.success());
    let include_dir = String::from_utf8_lossy(&pycfg.stdout).trim().to_string();

    let work = tempfile::tempdir().expect("tempdir");
    let work_path = work.path();

    // 1. Generate the cpython-ext extension.
    let gen = Command::new(&bin)
        .args([
            "--role",
            "cpython-ext",
            "--world",
            "cpython-ext-v03-realworld-sockets-cap-import",
            "--out",
        ])
        .arg(work_path)
        .arg(&wit)
        .output()
        .expect("wit-js-bindgen run");
    let gen_stderr = String::from_utf8_lossy(&gen.stderr);
    assert!(
        gen.status.success(),
        "wit-js-bindgen failed:\nSTDOUT:\n{}\nSTDERR:\n{}",
        String::from_utf8_lossy(&gen.stdout),
        gen_stderr,
    );
    // Zero unsupported-stub warnings — every method emits real
    // marshalling, not a fallback stub.
    assert!(
        !gen_stderr.contains("unsupported"),
        "emitter produced unsupported-stub warnings on real-consumer WIT:\n{gen_stderr}"
    );

    let module_c = work_path.join("_cpython_ext_v03_realworld_sockets_capmodule.c");
    assert!(module_c.exists(), "generator did not write module.c");

    // 2. Generate the companion wit-bindgen-c header + source.
    let gen_dir = work_path.join("gen");
    std::fs::create_dir_all(&gen_dir).expect("mkdir gen");
    let wit_bindgen = Command::new("wit-bindgen")
        .args(["c", "--world", "cpython-ext-v03-realworld-sockets-cap-import", "--out-dir"])
        .arg(&gen_dir)
        .arg(&wit)
        .output()
        .expect("wit-bindgen c run");
    assert!(
        wit_bindgen.status.success(),
        "wit-bindgen c failed:\nSTDOUT:\n{}\nSTDERR:\n{}",
        String::from_utf8_lossy(&wit_bindgen.stdout),
        String::from_utf8_lossy(&wit_bindgen.stderr)
    );

    // 3. Compile emitter output + wit-bindgen-c-generated .c together.
    let so_path = work_path.join("_rwsockets.so");
    let gen_c = gen_dir.join("cpython_ext_v03_realworld_sockets_cap_import.c");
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
            "-I",
        ])
        .arg(&include_dir)
        .arg("-I")
        .arg(work_path)
        .arg(&module_c)
        .arg(&gen_c)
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
    assert!(so_path.exists(), ".so not produced");
    let md = std::fs::metadata(&so_path).expect("stat .so");
    assert!(md.len() > 10_000, ".so smaller than expected: {} bytes", md.len());
}
