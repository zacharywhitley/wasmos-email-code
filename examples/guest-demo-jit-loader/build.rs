//! Compile the two static wasm fixtures (outer + inner) from WAT at build
//! time. Emits `outer.wasm` + `inner.wasm` under `$OUT_DIR` for lib.rs to
//! `include_bytes!`.

fn main() {
    let outer_wat = r#"
        (module
          (memory (export "memory") 1)
          (table (export "table") 1 funcref))
    "#;

    let inner_wat = r#"
        (module
          (import "env" "memory" (memory 1))
          (import "env" "table" (table 1 funcref))
          (func (export "main") (result i32) i32.const 42))
    "#;

    let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR");
    let outer_bytes =
        wat::parse_str(outer_wat).expect("outer.wat parse — check literal");
    let inner_bytes =
        wat::parse_str(inner_wat).expect("inner.wat parse — check literal");

    std::fs::write(format!("{}/outer.wasm", out_dir), &outer_bytes)
        .expect("write outer.wasm");
    std::fs::write(format!("{}/inner.wasm", out_dir), &inner_bytes)
        .expect("write inner.wasm");

    println!("cargo:rerun-if-changed=build.rs");
}
