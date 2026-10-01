//! Async variant of the hwtpm-host smoke — same guest exports +
//! MockDevice DeviceHandler, but against the async `Runtime` trait
//! (`SelectedRuntime` from wasmos-runtime-select) instead of the `SyncRuntime`
//! sync-facade the library normally uses. Complements
//! `examples/smoke.rs`.
//!
//! Also validates the async path for a HOST IMPORT dispatch: the
//! guest calls `device.open` / `device.send` / `device.close`
//! through the same `#[host_iface(sync)]` DeviceHost that Slice 1
//! landed — proving that a sync host_iface impl runs correctly
//! under the async Runtime trait via the adapter's internal
//! bridging.
//!
//! Run with:
//!     cargo run --example smoke_async [-- <component-path>]

use std::path::PathBuf;

use hwtpm_host::{wasmos_install::DeviceHost, DeviceHandler};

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
const COMMANDS: &str = "tegmentum:tpm/commands@0.1.0";

struct MockDevice;
impl DeviceHandler for MockDevice {
    fn open(&mut self) -> Result<(), u32> {
        Ok(())
    }
    fn send(&mut self, command: &[u8]) -> Result<Vec<u8>, u32> {
        Ok(command.to_vec())
    }
    fn close(&mut self) {}
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let comp_path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let mut p = std::env::current_dir().expect("cwd");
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

    let bytes = std::fs::read(&comp_path)?;

    println!("[1] load {}", comp_path.display());
    let runtime =
        SelectedRuntime::new(RuntimeConfig::default()).map_err(|e| format!("runtime init: {e}"))?;
    let component = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: bytes.into(),
                name: Some("hwtpm-host-async".into()),
            },
            Default::default(),
        )
        .await
        .map_err(|e| format!("compile: {e}"))?;

    let env = WasiEnvironment::sandboxed().inherit_stderr();
    let imports = DeviceHost::new(Box::new(MockDevice)).install_on(HostImports::new());
    let mut instance = runtime
        .instantiate(
            &component,
            ExecutionContext::new()
                .with_wasi(env)
                .with_host_imports(imports),
        )
        .await
        .map_err(|e| format!("instantiate: {e}"))?;

    println!("[2] get-version() [async]");
    let v: u32 = instance
        .call_typed_export(&format!("{LIFECYCLE}#get-version"), ())
        .await
        .map_err(|e| format!("get-version: {e}"))?;
    println!("    version = 0x{:08X}", v);

    println!("[3] choose-version(TPM 2.0) [async]");
    let r: Result<(), u32> = instance
        .call_typed_export(&format!("{LIFECYCLE}#choose-version"), (TpmVersion::Tpm20,))
        .await
        .map_err(|e| format!("choose-version: {e}"))?;
    r.map_err(|c| format!("choose-version: TPM error 0x{:08X}", c))?;
    println!("    ok");

    println!("[4] init() — mock device.open() through the guest [async]");
    let r: Result<(), u32> = instance
        .call_typed_export(&format!("{LIFECYCLE}#init"), ())
        .await
        .map_err(|e| format!("init: {e}"))?;
    r.map_err(|c| format!("init: TPM error 0x{:08X}", c))?;
    println!("    ok");

    println!("[5] process(10-byte cmd) — echoes through mock device [async]");
    let cmd: Vec<u8> = vec![0x80, 0x01, 0x00, 0x00, 0x00, 0x0A, 0x00, 0x00, 0x01, 0x44];
    let r: Result<wasmos_runtime_api::Bytes, u32> = instance
        .call_typed_export(&format!("{COMMANDS}#process"), (cmd,))
        .await
        .map_err(|e| format!("process: {e}"))?;
    let resp = r.map_err(|c| format!("process: TPM error 0x{:08X}", c))?;
    println!("    response = {} bytes (echoed)", resp.len());

    println!(
        "\nOK -- hwtpm-host through the ASYNC wasmos-runtime-api path drives hwtpm-wasm + mock \
         device end-to-end."
    );
    Ok(())
}
