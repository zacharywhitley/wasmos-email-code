//! Plan v0.3 §4(5) — explicit wasi-sdk-33 clang + wasip2 CPython 3.14
//! compile gate.
//!
//! Each v0.3 fixture's generator output is compiled with Sapera's
//! vendored wasi-sdk-33 clang, targeting wasm32-wasip2 against the
//! Sapera CPython 3.14 headers. The .o output must begin with the
//! `\0asm` wasm magic.
//!
//! Mirrors `cpython_ext_wasip2_compile.rs` which does the equivalent
//! check for the SQLite extension. Skips cleanly if the Sapera deps
//! aren't present.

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

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn skip_if_missing(p: &std::path::Path, hint: &str) -> bool {
    if !p.exists() {
        eprintln!("[skip] {} missing — {hint}", p.display());
        return true;
    }
    false
}

/// Each entry: (fixture-stem, world-name). The stem is used to build
/// the fixture `.wit` path and the stub `.h` path.
fn v03_fixtures() -> Vec<(&'static str, &'static str, &'static str)> {
    // (fixture-stem, world-name, generated-module-c stem)
    vec![
        (
            "cpython_ext_v03_result_param",
            "cpython-ext-v03-result-param-cap-import",
            "_cpython_ext_v03_result_param_capmodule.c",
        ),
        (
            "cpython_ext_v03_option_param",
            "cpython-ext-v03-option-param-cap-import",
            "_cpython_ext_v03_option_param_capmodule.c",
        ),
        (
            "cpython_ext_v03_tuple",
            "cpython-ext-v03-tuple-cap-import",
            "_cpython_ext_v03_tuple_capmodule.c",
        ),
        (
            "cpython_ext_v03_resource_returning",
            "cpython-ext-v03-resource-returning-cap-import",
            "_cpython_ext_v03_resource_returning_capmodule.c",
        ),
        (
            "cpython_ext_v03_list_handles",
            "cpython-ext-v03-list-handles-cap-import",
            "_cpython_ext_v03_list_handles_capmodule.c",
        ),
        (
            "cpython_ext_v03_multi_iface",
            "cpython-ext-v03-multi-iface-cap-import",
            "_cpython_ext_v03_multi_iface_capmodule.c",
        ),
        (
            "cpython_ext_v03_use_imports",
            "cpython-ext-v03-use-imports-cap-import",
            "_cpython_ext_v03_use_imports_capmodule.c",
        ),
        (
            "cpython_ext_v03_bidirectional",
            "cpython-ext-v03-bidirectional-cap-import",
            "_cpython_ext_v03_bidirectional_capmodule.c",
        ),
        (
            "cpython_ext_v03_nested_variants",
            "cpython-ext-v03-nested-variants-cap-import",
            "_cpython_ext_v03_nested_variants_capmodule.c",
        ),
        (
            "cpython_ext_v03_deep_nest",
            "cpython-ext-v03-deep-nest-cap-import",
            "_cpython_ext_v03_deep_nest_capmodule.c",
        ),
        (
            "cpython_ext_v03_realworld_sockets",
            "cpython-ext-v03-realworld-sockets-cap-import",
            "_cpython_ext_v03_realworld_sockets_capmodule.c",
        ),
    ]
}

fn stub_header_for(stem: &str) -> Option<PathBuf> {
    // Map fixture stem → stub header filename.
    let base = manifest_dir().join("tests/fixtures");
    let candidates = [
        base.join(format!("{}_stub.h", stem.strip_prefix("cpython_ext_").unwrap_or(stem))),
        base.join(format!("v03_{}_stub.h", stem.strip_prefix("cpython_ext_v03_").unwrap_or(stem))),
    ];
    candidates.into_iter().find(|p| p.exists())
}

#[test]
fn v03_fixtures_compile_under_sapera_wasip2_headers() {
    let clang = wasi_sdk_clang();
    let inc = cpython_include();
    let inc_internal = cpython_internal_include();
    let cross_inc = cpython_cross_wasip2_include();

    for (p, hint) in &[
        (&clang, "run `make build PROFILE=default` in Sapera first"),
        (&inc, "cpython-3.14 subtree in Sapera deps"),
    ] {
        if skip_if_missing(p, hint) {
            return;
        }
    }

    let repo_root = manifest_dir().parent().expect("workspace root").to_path_buf();
    let bin_release = repo_root.join("target/release/wit-js-bindgen");
    let bin_debug = repo_root.join("target/debug/wit-js-bindgen");
    let bin = if bin_release.exists() {
        bin_release
    } else if bin_debug.exists() {
        bin_debug
    } else {
        panic!("wit-js-bindgen binary missing — build with `cargo build -p wit-js-bindgen --release`");
    };

    let mut fail_log: Vec<String> = Vec::new();

    for (stem, world, module_c_name) in v03_fixtures() {
        let wit = manifest_dir().join(format!("tests/fixtures/{stem}.wit"));
        assert!(wit.exists(), "fixture WIT missing: {}", wit.display());

        let stub_h = stub_header_for(stem);

        let work = tempfile::tempdir().expect("tempdir");
        let work_path = work.path();

        // 1. Emit the extension.
        let gen = Command::new(&bin)
            .args(["--role", "cpython-ext", "--world", world, "--out"])
            .arg(work_path)
            .arg(&wit)
            .output()
            .expect("wit-js-bindgen run");
        if !gen.status.success() {
            fail_log.push(format!(
                "[{stem}] emitter failed:\n{}",
                String::from_utf8_lossy(&gen.stderr)
            ));
            continue;
        }

        let module_c = work_path.join(module_c_name);
        if !module_c.exists() {
            fail_log.push(format!(
                "[{stem}] emitter did not write {}",
                module_c.display()
            ));
            continue;
        }

        // 2. Place the generated header where the module source expects
        //    it. Prefer the hand-authored stub (fast); fall back to
        //    actual wit-bindgen-c generation when no stub exists.
        let gen_dir = work_path.join("gen");
        std::fs::create_dir_all(&gen_dir).expect("mkdir gen");
        let header_base = world.replace('-', "_");
        let dest = gen_dir.join(format!("{header_base}.h"));
        if let Some(stub) = &stub_h {
            std::fs::copy(stub, &dest).expect("copy stub header");
        } else {
            // Invoke wit-bindgen c to generate the header.
            let wb = Command::new("wit-bindgen")
                .args(["c", "--world", world, "--out-dir"])
                .arg(&gen_dir)
                .arg(&wit)
                .output()
                .expect("wit-bindgen c run");
            if !wb.status.success() {
                fail_log.push(format!(
                    "[{stem}] wit-bindgen c failed:\n{}",
                    String::from_utf8_lossy(&wb.stderr)
                ));
                continue;
            }
        }

        // 3. Compile with Sapera wasi-sdk-33 clang against wasip2 CPython 3.14.
        let out_path = work_path.join(format!("{stem}.o"));
        let args = vec![
            "--target=wasm32-wasip2".to_string(),
            format!("-I{}", inc.display()),
            format!("-I{}", inc_internal.display()),
            format!("-I{}", cross_inc.display()),
            format!("-I{}", work_path.display()),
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
        if !output.status.success() {
            fail_log.push(format!(
                "[{stem}] clang failed:\n--- STDOUT ---\n{}\n--- STDERR ---\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ));
            continue;
        }
        // 4. Verify the .o begins with wasm magic.
        let mut buf = [0u8; 4];
        use std::io::Read;
        std::fs::File::open(&out_path)
            .and_then(|mut f| f.read_exact(&mut buf))
            .expect("read .o");
        if buf != [0x00, 0x61, 0x73, 0x6d] {
            fail_log.push(format!(
                "[{stem}] compiled .o is not a wasm object — first 4 bytes {buf:?}"
            ));
            continue;
        }
        eprintln!("[wasip2_v03] {stem}: ok");
    }

    assert!(
        fail_log.is_empty(),
        "v0.3 wasip2 compile gate failed:\n{}",
        fail_log.join("\n\n")
    );
}
