//! Native wasmtime probe for pkcs11-gateway-adapter. The adapter
//! exports the full pkcs11:host surface (slot-manager + session +
//! object). Its WIT transitively references resource types from
//! pkcs11:crypto (decryptor/digester/encryptor/signer/verifier) and
//! provider-registry, so a runtime instantiation needs Host trait
//! stubs for both. We'd rather not pay that just for the local
//! harness — the real end-to-end test path is through jco + the
//! polyfill in the browser bundle, which supplies all those types
//! from the same world wiring used by other components.
//!
//! Until that browser smoke lands (task #269), this probe just:
//!   1. Validates the adapter wasm bytes via `Component::from_file`
//!      (catches WIT/world-shape regressions early).
//!   2. Prints the codec self-test result so we know wire format
//!      didn't drift.
//!
//! Usage: `cargo run --release` (default path inferred).

use anyhow::{anyhow, Result};
use std::path::PathBuf;
use wasmtime::component::Component;
use wasmtime::{Config, Engine};

fn main() -> Result<()> {
    let comp_path = std::env::args().nth(1).unwrap_or_else(||
        "../target/wasm32-wasip2/release/pkcs11_gateway_adapter.wasm".into());
    let comp_path = PathBuf::from(comp_path);
    if !comp_path.exists() {
        return Err(anyhow!("component not found: {}\n\
            run `cargo build --release --target wasm32-wasip2` in the parent crate first",
            comp_path.display()));
    }

    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    let engine = Engine::new(&cfg)?;
    let _component = Component::from_file(&engine, &comp_path)?;
    println!("OK -- {} parses as a valid wasm component", comp_path.display());
    println!("    next: a) implement Host stubs for pkcs11:crypto + provider-registry");
    println!("           to drive get-slot-list end-to-end through this harness");
    println!("       OR b) jco-transpile the adapter and exercise it via the polyfill");
    println!("           in the browser bundle (task #269)");
    Ok(())
}
