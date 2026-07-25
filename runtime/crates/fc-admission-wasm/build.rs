//! Build script for `fc-admission-wasm`.
//!
//! Reads the shipped wasm at `dist/fc_admission.wasm`, computes its
//! SHA-256 hex, and emits it as an env var `FC_ADMISSION_WASM_SHA256`
//! that `src/lib.rs` bakes into the `SHA256_HEX` constant via
//! `env!()`. This keeps the constant in lock-step with the actual
//! bytes: if `regenerate.sh` rebuilds the wasm but someone forgets to
//! update anything else, the next `cargo build` re-derives the hash
//! from the file automatically.
//!
//! Also emits `cargo:rerun-if-changed=dist/fc_admission.wasm` so the
//! constant is recomputed only when the wasm actually changes — not on
//! every incremental rebuild.

use std::path::PathBuf;

use sha2::{Digest, Sha256};

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR")
        .expect("cargo always sets CARGO_MANIFEST_DIR");
    let wasm_path = PathBuf::from(&manifest_dir).join("dist/fc_admission.wasm");

    println!("cargo:rerun-if-changed=dist/fc_admission.wasm");
    println!("cargo:rerun-if-changed=build.rs");

    let bytes = std::fs::read(&wasm_path).unwrap_or_else(|e| {
        panic!(
            "fc-admission-wasm: cannot read `{}`: {}. \
             Regenerate the shipped wasm by running \
             `./regenerate.sh` from this crate's directory.",
            wasm_path.display(),
            e
        );
    });

    let digest = Sha256::digest(&bytes);
    let mut hex = String::with_capacity(64);
    for b in digest.as_slice() {
        hex.push_str(&format!("{:02x}", b));
    }

    println!("cargo:rustc-env=FC_ADMISSION_WASM_SHA256={hex}");
}
