//! Async variant of the vtpm-wasm smoke — same guest exports, but
//! against the async `Runtime` trait (`SelectedRuntime` from
//! wasmos-runtime-select) instead of the `SyncRuntime` sync-facade
//! the library normally uses.
//!
//! Validates the async wasmos-runtime-api path end-to-end against a
//! real libtpms component — complements the sync smoke in
//! `examples/smoke.rs`.
//!
//! Run with:
//!     cargo run --example smoke_async [-- <component-path>]

use std::path::PathBuf;

use wasmos_runtime_api::{
    impl_typed_host_for_wit_bridge, ComponentSource, ExecutionContext, HostImports, Runtime,
    RuntimeConfig, WasiEnvironment, WitEnum,
};
use wasmos_runtime_select::SelectedRuntime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
#[allow(dead_code)]
enum TpmVersion {
    Tpm12,
    Tpm20,
}
impl_typed_host_for_wit_bridge!(TpmVersion);

const LIFECYCLE: &str = "tegmentum:tpm/lifecycle@0.1.0";

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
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
             build with: cd ~/git/libtpms-wasm && make all",
            comp_path.display()
        )
        .into());
    }

    let bytes = std::fs::read(&comp_path)?;

    println!("[1] load {}", comp_path.display());
    let runtime = SelectedRuntime::new(RuntimeConfig::default())
        .map_err(|e| format!("runtime init: {e}"))?;
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: bytes.into(),
                name: Some("vtpm-wasm-async".into()),
            },
            Default::default(),
        )
        .await
        .map_err(|e| format!("compile: {e}"))?;

    let env = WasiEnvironment::sandboxed().inherit_stderr();
    let mut instance = runtime
        .instantiate(
            &component,
            ExecutionContext::new()
                .with_wasi(env)
                .with_host_imports(HostImports::new()),
        )
        .await
        .map_err(|e| format!("instantiate: {e}"))?;

    println!("[2] get-version() [async call_typed_export]");
    let v: u32 = instance
        .call_typed_export(&format!("{LIFECYCLE}#get-version"), ())
        .await
        .map_err(|e| format!("get-version: {e}"))?;
    println!(
        "    version = 0x{:08X} ({}.{}.{})",
        v,
        (v >> 16) & 0xFF,
        (v >> 8) & 0xFF,
        v & 0xFF
    );

    println!("[3] was-manufactured() [async call_typed_export]");
    let m: bool = instance
        .call_typed_export(&format!("{LIFECYCLE}#was-manufactured"), ())
        .await
        .map_err(|e| format!("was-manufactured: {e}"))?;
    println!("    manufactured = {m}");

    println!(
        "\nOK -- vtpm-wasm through the ASYNC wasmos-runtime-api path drives the ephemeral-tpm \
         component end-to-end."
    );
    Ok(())
}
