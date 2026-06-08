use std::env;
use std::path::PathBuf;

fn main() {
    // Tell Cargo to rerun if WIT files change
    println!("cargo:rerun-if-changed=wit/");

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());

    // Generate Rust bindings from WIT files
    wit_bindgen::generate!({
        path: "wit",
        world: "wasmtime",
        generate_all: true,
    });
}
