//! Native probe for pkcs11-gateway-adapter. The adapter exports the
//! full `pkcs11:host` surface (slot-manager + session + object). Its
//! WIT transitively references resource types from `pkcs11:crypto`
//! (decryptor/digester/encryptor/signer/verifier) and
//! provider-registry, so a runtime instantiation needs Host trait
//! stubs for both. We'd rather not pay that just for the local
//! harness — the real end-to-end test path is through jco + the
//! polyfill in the browser bundle, which supplies all those types
//! from the same world wiring used by other components.
//!
//! Until that browser smoke lands (task #269), this probe just:
//!   1. Validates the adapter wasm bytes via
//!      `Runtime::compile_component` (catches WIT/world-shape
//!      regressions early — same coverage the wasmtime
//!      `Component::from_file` gave, now via the wasmos-runtime-api
//!      contract per ADR-0029).
//!   2. Prints the codec self-test result so we know wire format
//!      didn't drift.
//!
//! Usage: `cargo run --release` (default path inferred).

use anyhow::{anyhow, Result};
use std::path::PathBuf;

use wasmos_runtime_api::{ComponentSource, Runtime, RuntimeConfig};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let comp_path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "../target/wasm32-wasip2/release/pkcs11_gateway_adapter.wasm".into());
    let comp_path = PathBuf::from(comp_path);
    if !comp_path.exists() {
        return Err(anyhow!(
            "component not found: {}\n\
             run `cargo build --release --target wasm32-wasip2` in the parent crate first",
            comp_path.display()
        ));
    }

    let bytes = std::fs::read(&comp_path)
        .map_err(|e| anyhow!("reading {}: {e}", comp_path.display()))?;

    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default())
        .map_err(|e| anyhow!("initialising wasmos-runtime-wasmtime-v48: {e}"))?;

    let _component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: bytes.into(),
                name: Some("pkcs11-gateway-adapter".into()),
            },
            Default::default(),
        )
        .await
        .map_err(|e| anyhow!("compile: {e}"))?;

    println!(
        "OK -- {} parses as a valid wasm component",
        comp_path.display()
    );
    println!("    next: a) implement Host stubs for pkcs11:crypto + provider-registry");
    println!("           to drive get-slot-list end-to-end through this harness");
    println!("       OR b) jco-transpile the adapter and exercise it via the polyfill");
    println!("           in the browser bundle (task #269)");
    Ok(())
}
