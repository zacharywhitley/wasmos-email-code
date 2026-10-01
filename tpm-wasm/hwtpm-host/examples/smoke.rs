//! End-to-end smoke: load the hwtpm-wasm cdylib guest through the
//! ADR-0029 wasmos-runtime-api migration with a mock DeviceHandler
//! (no real /dev/tpmrm0 required).
//!
//! Component path is
//! `tpm-wasm/hwtpm-wasm/target/wasm32-wasip2/release/hwtpm_wasm.wasm`
//! by default — the sibling hwtpm-wasm cdylib built via
//! `cargo build --target wasm32-wasip2 --release` — or the first CLI
//! arg if given.
//!
//! Run with:
//!     cargo run --example smoke [-- <component-path>]

use std::path::PathBuf;

use hwtpm_host::{DeviceHandler, HwTpmEngine, TpmVersion};

/// Mock TPM that echoes commands as-is. Enough surface for the
/// hardware-tpm world's lifecycle exports to complete without a real
/// device; not enough for a full TPM protocol exchange.
struct MockDevice;

impl DeviceHandler for MockDevice {
    fn open(&mut self) -> Result<(), u32> {
        Ok(())
    }
    fn send(&mut self, command: &[u8]) -> Result<Vec<u8>, u32> {
        // Echo — a real TPM would reply with a TPM-2 header + payload;
        // the smoke doesn't check the shape.
        Ok(command.to_vec())
    }
    fn close(&mut self) {}
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let comp_path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            // Default: the sibling hwtpm-wasm cdylib output. `cd
            // tpm-wasm/hwtpm-wasm && cargo build --target wasm32-wasip2
            // --release` produces this.
            let mut p = std::env::current_dir().expect("cwd");
            // Walk up until we find the wasmos tpm-wasm dir.
            while !p.join("hwtpm-wasm").exists() {
                if !p.pop() {
                    break;
                }
            }
            p.join("hwtpm-wasm/target/wasm32-wasip2/release/hwtpm_wasm.wasm")
        });
    if !comp_path.exists() {
        return Err(format!(
            "component not found: {}\n\
             build with: cd tpm-wasm/hwtpm-wasm && cargo build --target wasm32-wasip2 --release",
            comp_path.display()
        )
        .into());
    }
    println!("[1] load {}", comp_path.display());
    let mut engine = HwTpmEngine::new_with_device(&comp_path, Box::new(MockDevice))?;

    println!("[2] get-version()");
    let v = engine.get_version()?;
    println!("    version = 0x{:08X}", v);

    println!("[3] choose-version(TPM 2.0)");
    engine.choose_version(TpmVersion::Tpm20)?;
    println!("    ok");

    println!("[4] init() — mock device.open() through the guest");
    engine.init_tpm()?;
    println!("    ok");

    println!("[5] process(short probe command) — round-trips through mock device");
    let resp = engine.process(&[0x80, 0x01, 0x00, 0x00, 0x00, 0x0A, 0x00, 0x00, 0x01, 0x44])?;
    println!("    response = {} bytes (echoed)", resp.len());

    println!("[6] was-manufactured()");
    let m = engine.was_manufactured()?;
    println!("    manufactured = {m}");

    println!("[7] terminate() — mock device.close() through the guest");
    engine.terminate()?;
    println!("    ok");

    println!("\nOK -- hwtpm-host on wasmos-runtime-api drives hwtpm-wasm through a mock DeviceHandler end-to-end.");
    Ok(())
}
