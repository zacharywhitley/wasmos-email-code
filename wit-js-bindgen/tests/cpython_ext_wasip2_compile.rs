//! Plan §5 validation gate: generated C compiles against Sapera's
//! Python 3.14 wasip2 headers.
//!
//! This test does an EXPLICIT compile check — not just the "OK ->"
//! print from the full `build-wasmos-py-sqlite-core.sh` build (which
//! does many other things). We invoke Sapera's `wasi-sdk-33` clang
//! with the sapera CPython 3.14 wasip2 include path, pointed at the
//! emitter-generated `_wasmos_sqlite_capmodule.c`, and assert it
//! produces a valid `.o` with zero errors.
//!
//! Skips cleanly if the Sapera dependencies aren't present (e.g.
//! CI machines without `~/git/sapera`).

use std::path::PathBuf;
use std::process::Command;

fn sapera_root() -> PathBuf {
    PathBuf::from(
        std::env::var("SAPERA_ROOT")
            .unwrap_or_else(|_| format!("{}/git/sapera", std::env::var("HOME").unwrap())),
    )
}

fn wasi_sdk_clang() -> PathBuf {
    sapera_root().join("deps/wasi-sdk-33.0-arm64-macos/bin/clang")
}

fn cpython_include() -> PathBuf {
    sapera_root().join("deps/cpython-3.14/Include")
}

fn cpython_internal_include() -> PathBuf {
    sapera_root().join("deps/cpython-3.14/Include/internal")
}

fn cpython_cross_wasip2_include() -> PathBuf {
    sapera_root().join("deps/cpython-3.14/cross-build/wasm32-wasip2")
}

fn sqlite_module_c() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .join("crates/wasmos-py-sqlite-ext/cap/_wasmos_sqlite_capmodule.c")
}

fn sqlite_gen_header() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .join("crates/wasmos-py-sqlite-ext/cap/gen/wasmos_sqlite_cap_import.h")
}

fn skip_if_missing(p: &std::path::Path, hint: &str) -> bool {
    if !p.exists() {
        eprintln!("[skip] {} missing — {hint}", p.display());
        return true;
    }
    false
}

#[test]
fn generated_sqlite_cap_compiles_under_sapera_wasip2_headers() {
    let clang = wasi_sdk_clang();
    let inc = cpython_include();
    let inc_internal = cpython_internal_include();
    let cross_inc = cpython_cross_wasip2_include();
    let module_c = sqlite_module_c();
    let gen_h = sqlite_gen_header();

    for (p, hint) in &[
        (&clang, "run `make build PROFILE=default` in Sapera first"),
        (&inc, "cpython-3.14 subtree in Sapera deps"),
        (&module_c, "regenerate via wit-js-bindgen --role cpython-ext"),
        (&gen_h, "wit-bindgen-c generated header expected alongside module.c"),
    ] {
        if skip_if_missing(p, hint) {
            return;
        }
    }

    let out = tempfile::NamedTempFile::new().expect("tempfile");
    let out_path = out.path().with_extension("o");

    // Mirror the key `clang` invocation from
    // `scripts/build-wasmos-py-sqlite-core.sh`, pared down to just
    // the preprocessor + compile step that validates header-
    // compatibility. We skip `-c` link-stage files since we are
    // only checking the generated .c is header-clean.
    let args = vec![
        "--target=wasm32-wasip2".to_string(),
        format!("-I{}", inc.display()),
        format!("-I{}", inc_internal.display()),
        format!("-I{}", cross_inc.display()),
        "-D_WASI_EMULATED_SIGNAL".to_string(),
        "-DPY_SSIZE_T_CLEAN".to_string(),
        "-fPIC".to_string(),
        "-O0".to_string(),
        "-c".to_string(),
        module_c.display().to_string(),
        "-o".to_string(),
        out_path.display().to_string(),
    ];

    let output = Command::new(&clang)
        .args(&args)
        .output()
        .expect("sapera wasi-sdk clang run");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        output.status.success(),
        "generated SQLite cap failed to compile against Sapera's wasip2 \
         CPython 3.14 headers.\n\
         clang: {}\n\
         args: {args:?}\n\
         --- STDOUT ---\n{stdout}\n--- STDERR ---\n{stderr}",
        clang.display()
    );

    // Produced .o must be a non-empty wasm object.
    let meta = std::fs::metadata(&out_path).expect("stat compiled .o");
    assert!(meta.len() > 0, "compiled .o is empty");

    // First 4 bytes should be the wasm magic `\0asm`.
    let mut buf = [0u8; 4];
    use std::io::Read;
    std::fs::File::open(&out_path)
        .expect("open .o")
        .read_exact(&mut buf)
        .expect("read 4");
    assert_eq!(
        buf,
        [0x00, 0x61, 0x73, 0x6d],
        "compiled .o is not a wasm object — first 4 bytes {buf:?}"
    );

    let _ = std::fs::remove_file(&out_path);
}
