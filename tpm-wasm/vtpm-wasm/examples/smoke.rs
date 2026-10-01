//! End-to-end smoke: load a real `tpm-ephemeral.component.wasm`
//! through the ADR-0029 wasmos-runtime-api migration and exercise a
//! handful of lifecycle exports.
//!
//! Component path is `~/git/libtpms-wasm/dist/tpm-ephemeral.component.wasm`
//! by default — the sibling libtpms-wasm checkout's build output —
//! or the first CLI arg if given.
//!
//! Run with:
//!     cargo run --example smoke [-- <component-path>]

use std::path::PathBuf;

use vtpm_wasm::VtpmEngine;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let comp_path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var("HOME").expect("HOME set");
            PathBuf::from(home).join("git/libtpms-wasm/dist/tpm-ephemeral.component.wasm")
        });
    if !comp_path.exists() {
        return Err(format!(
            "component not found: {}\n\
             build with: cd ~/git/libtpms-wasm && make all\n\
             (needs WASI_SDK_PATH; see nested-native-vendor-pattern doc)",
            comp_path.display()
        )
        .into());
    }
    println!("[1] load {}", comp_path.display());
    let mut engine = VtpmEngine::new(&comp_path)?;

    println!("[2] get-version()");
    let v = engine.get_version()?;
    println!(
        "    version = 0x{:08X} ({}.{}.{})",
        v,
        (v >> 16) & 0xFF,
        (v >> 8) & 0xFF,
        v & 0xFF
    );

    println!("[3] was-manufactured()");
    let m = engine.was_manufactured()?;
    println!("    manufactured = {m}");

    println!(
        "\nOK -- vtpm-wasm on wasmos-runtime-api drives the ephemeral-tpm component end-to-end."
    );
    Ok(())
}
