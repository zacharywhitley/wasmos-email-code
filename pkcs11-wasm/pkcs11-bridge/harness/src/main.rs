//! Phase 4.6 verification: drive `tegmentum:key-backend.key.sign`
//! through the full Layer-3 stack (pkcs11-bridge + pkcs11-provider +
//! softhsm2.component) and verify the returned signature against the
//! returned SPKI using openssl-rs or ed25519-dalek.
//!
//! Usage:
//!
//!   bash harness/run.sh
//!
//! Or directly:
//!
//!   TOKENS_DIR=/tmp/pkcs11-shared-tokens cargo run --release -- \
//!     /tmp/pkcs11-bridge-stack.wasm \
//!     softhsm2-wasi.conf \
//!     pkcs11:slot-id=0\;slot-any=true\;object=attest\;pin-value=1234
//!
//! Prep: a SoftHSM token with a private key at `object=<LABEL>` — the
//! easiest bootstrap is softhsm-wasm's keystore-pkcs11 harness with
//! `TOKENS_DIR` set to the same directory this harness reads.
//!
//! ADR-0029 Slice 2b migrated + Priority-3 typed_export refactor;
//! shared library at `src/lib.rs` — this main.rs drives the sync
//! path; `examples/smoke_async.rs` drives the same flow via the
//! async `Runtime` trait.

use anyhow::{anyhow, bail, Result};
use std::path::PathBuf;

use pkcs11_bridge_harness::{
    build_mech, drain_stderr, prep_wasi_mounts, resolve_dirs, verify_signature, BackendError,
    HostPinHost, KeyAlgorithm, KEY_BACKEND_IFACE,
};
use wasmos_runtime_api::{
    Bytes, ComponentSource, ExecutionContext, HostImports, Preopen, RuntimeConfig, Value,
    WasiEnvironment,
};
use wasmos_runtime_select::SelectedSyncRuntime as SyncRuntime;

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let component_path = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp/full-pkcs11-stack.wasm"));
    let conf_path = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("harness/softhsm2-wasi.conf"));
    let uri = args
        .next()
        .unwrap_or_else(|| "pkcs11:slot-id=0;object=demo-rsa;pin-value=1234".to_string());

    let (cfg_dir, data_dir) = resolve_dirs();
    prep_wasi_mounts(&cfg_dir, &data_dir, &conf_path)?;

    let component_bytes = std::fs::read(&component_path)
        .map_err(|e| anyhow!("reading {}: {e}", component_path.display()))?;

    let runtime = SyncRuntime::new(RuntimeConfig::default())
        .map_err(|e| anyhow!("initialising SelectedSyncRuntime: {e}"))?;
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: component_bytes.into(),
                name: Some("pkcs11-bridge-harness".into()),
            },
            Default::default(),
        )
        .map_err(|e| anyhow!("compile: {e}"))?;

    let (env, stderr_buf) = WasiEnvironment::sandboxed()
        .with_env("SOFTHSM2_CONF", "/config/softhsm2-wasi.conf")
        .with_preopen(Preopen::read_only(&cfg_dir, "/config"))
        .with_preopen(Preopen::read_write(&data_dir, "/data"))
        .with_stderr_capture();

    let imports = HostPinHost.install_on(HostImports::new());

    let mut instance = runtime
        .instantiate(
            &component,
            ExecutionContext::new()
                .with_wasi(env)
                .with_host_imports(imports),
        )
        .map_err(|e| anyhow!("instantiate: {e}"))?;

    let mut run_smoke = || -> Result<()> {
        println!("[1] key.new({uri:?})");
        let handle: Value = instance
            .call_typed_export::<_, Value>(
                &format!("{KEY_BACKEND_IFACE}#[constructor]key"),
                (uri.clone(),),
            )
            .map_err(|e| anyhow!("key.new: {e}"))?;
        if !matches!(handle, Value::Resource { .. }) {
            bail!("key.new: expected resource, got {}", handle.kind());
        }

        println!("[2] key.algorithm()");
        let algo: KeyAlgorithm = instance
            .call_typed_export::<_, KeyAlgorithm>(
                &format!("{KEY_BACKEND_IFACE}#[method]key.algorithm"),
                (handle.clone(),),
            )
            .map_err(|e| anyhow!("key.algorithm: {e}"))?;
        println!("    algorithm = {algo:?}");

        println!("[3] key.public-key-info()");
        let spki_bytes: Result<Bytes, BackendError> = instance
            .call_typed_export(
                &format!("{KEY_BACKEND_IFACE}#[method]key.public-key-info"),
                (handle.clone(),),
            )
            .map_err(|e| anyhow!("key.public-key-info: {e}"))?;
        let spki: Vec<u8> = spki_bytes
            .map(|b| b.to_vec())
            .map_err(|e| anyhow!("key.public-key-info: {e}"))?;
        println!("    SPKI = {} bytes", spki.len());

        let mech = build_mech(&algo)
            .ok_or_else(|| anyhow!("unsupported algorithm for this harness: {algo:?}"))?;
        println!("[4] key.sign(message, {mech:?})");
        let message = b"phase-4 pkcs11-bridge end-to-end smoke".to_vec();
        let sig_bytes: Result<Bytes, BackendError> = instance
            .call_typed_export(
                &format!("{KEY_BACKEND_IFACE}#[method]key.sign"),
                (handle.clone(), message.clone(), mech),
            )
            .map_err(|e| anyhow!("key.sign: {e}"))?;
        let signature: Vec<u8> = sig_bytes
            .map(|b| b.to_vec())
            .map_err(|e| anyhow!("key.sign: {e}"))?;
        println!("    signature = {} bytes", signature.len());

        println!("[5] verify against the returned SPKI");
        verify_signature(&algo, &spki, &message, &signature)?;
        println!(
            "\nOK -- pkcs11-bridge signed via SoftHSM in-sandbox; signature verifies natively."
        );
        Ok(())
    };

    let result = run_smoke();

    let logs = drain_stderr(&stderr_buf);
    if !logs.is_empty() {
        eprintln!("\n--- guest stderr ---");
        eprint!("{}", String::from_utf8_lossy(&logs));
        eprintln!("--- end guest stderr ---");
    }
    result
}
