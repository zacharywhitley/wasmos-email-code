//! Executable reference for the wasm-machine follow-on doc's
//! § D "composition recipe": compose `zerofs-wasm/guest` (a
//! wasi:filesystem provider backed by an imported `object-store`
//! interface) with a wasi:filesystem consumer via wasmos-compose;
//! register a `MemoryObjectStore` HostCall on wasmos-runtime-api;
//! instantiate through wasmos-runtime-wasmtime-v48.
//!
//! Split into a lib so `tests/live_compose.rs` can reach the
//! two building blocks (`compose_zerofs_with_consumer`,
//! `run_composed_component`) as well as `main.rs`.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Context, Result};
use bytes::Bytes;
use sha2::{Digest as _, Sha256};
use wasmos_compose::{
    compose,
    plan::{ComponentSpec, ImportBinding},
    ComponentId, DeterminismMode, LinkageMode, PlanV1, Policy, ResourceLimits,
};
use wasmos_object_store_memory::MemoryObjectStore;
use wasmos_runtime_api::{
    CompileOptions, ComponentSource, ExecutionContext, HostCall, HostImports, Runtime,
    WasiEnvironment,
};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

/// Component id for zerofs-wasm/guest inside our composition plan.
const ZEROFS_GUEST_ID: &str = "zerofs";
/// Component id for the wasi:filesystem consumer inside our plan.
const CONSUMER_ID: &str = "consumer";

/// Compose `zerofs_guest_wasm` with `consumer_wasm` so the
/// consumer's `wasi:filesystem` imports resolve to zerofs-guest's
/// exports. Returns the composed component bytes.
///
/// The plan wires the consumer as the root and binds three
/// interfaces the consumer imports from zerofs's exports:
///
/// - `wasi:filesystem/types@0.2.12`
/// - `wasi:filesystem/preopens@0.2.12`
/// - `wasi:io/streams@0.2.12` (so the stream resource identity
///   the WIT `use X.T` chain enforces holds)
///
/// The composed component's remaining outward import is
/// `zerofs:component/object-store@0.1.0`, which the runtime
/// satisfies at instantiate time via
/// [`run_composed_component`].
pub fn compose_zerofs_with_consumer(
    zerofs_guest_wasm: &[u8],
    consumer_wasm: &[u8],
) -> Result<Vec<u8>> {
    let zerofs_digest = sha256(zerofs_guest_wasm);
    let consumer_digest = sha256(consumer_wasm);

    let plan = PlanV1 {
        version: PlanV1::VERSION.to_string(),
        root: ComponentId::from(CONSUMER_ID),
        components: vec![
            ComponentSpec {
                id: ComponentId::from(CONSUMER_ID),
                digest: consumer_digest.clone(),
                source: None,
            },
            ComponentSpec {
                id: ComponentId::from(ZEROFS_GUEST_ID),
                digest: zerofs_digest.clone(),
                source: None,
            },
        ],
        bindings: vec![
            binding("wasi:filesystem/types@0.2.12"),
            binding("wasi:filesystem/preopens@0.2.12"),
            binding("wasi:io/streams@0.2.12"),
        ],
        secrets: Vec::new(),
        policy: Policy {
            determinism: DeterminismMode::Strict,
            capabilities: Vec::new(),
            tenant: None,
            limits: ResourceLimits::default(),
        },
        linkage: LinkageMode::Static,
        explicit_exports: Vec::new(),
    };

    let mut blobs: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
    blobs.insert(consumer_digest.clone(), consumer_wasm.to_vec());
    blobs.insert(zerofs_digest.clone(), zerofs_guest_wasm.to_vec());

    let result = compose(&plan, &blobs).context("wasmos_compose::compose failed")?;
    Ok(result.bytes)
}

fn binding(iface: &str) -> ImportBinding {
    ImportBinding {
        consumer_id: Some(ComponentId::from(CONSUMER_ID)),
        import_name: iface.to_string(),
        provider_id: ComponentId::from(ZEROFS_GUEST_ID),
        export_name: iface.to_string(),
        rename: None,
    }
}

fn sha256(bytes: &[u8]) -> Vec<u8> {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().to_vec()
}

/// Instantiate `composed_wasm` through
/// wasmos-runtime-wasmtime-v48 with a fresh `MemoryObjectStore`
/// wired as the `zerofs:component/object-store@0.1.0` import.
/// Returns the guest's exit code (0 = Ok, 1 = Err) plus the
/// store so the caller can inspect what got written.
pub async fn run_composed_component(
    composed_wasm: Vec<u8>,
) -> Result<(i32, Arc<MemoryObjectStore>)> {
    let rt: Arc<dyn Runtime> = Arc::new(
        WasmtimeV48Runtime::new(Default::default())
            .map_err(|e| anyhow::anyhow!("build wasmos runtime: {e}"))?,
    );
    let component = rt
        .compile_component(
            ComponentSource::Bytes {
                bytes: Bytes::from(composed_wasm),
                name: Some("v86-with-zerofs-composed".into()),
            },
            CompileOptions::default(),
        )
        .await
        .context("compile composed component")?;

    let store = MemoryObjectStore::new();
    let imports = Arc::clone(&store).install_on(HostImports::new());
    // Grant the guest the standard sandboxed WASI environment.
    // The composed guest exports wasi:filesystem via zerofs so the
    // consumer doesn't need host preopens for its filesystem
    // imports; wasi:cli / wasi:clocks / wasi:random come from
    // wasmos-runtime-wasmtime-v48's default WASI install.
    let env = WasiEnvironment::sandboxed().with_args(["v86-with-zerofs"]);
    let ctx = ExecutionContext::new()
        .with_wasi(env)
        .with_host_imports(imports);

    let mut instance = rt
        .instantiate(&component, ctx)
        .await
        .context("instantiate composed component")?;

    let exit = match instance.call_wasi_command().await {
        Ok(Ok(())) => 0,
        Ok(Err(())) => 1,
        Err(e) => return Err(anyhow::anyhow!("call_wasi_command: {e}")),
    };
    Ok((exit, store))
}

// The `HostCall` supertrait bound is implicit; assert it here so
// a future rearrangement of MemoryObjectStore's trait impls
// surfaces as a compile-time failure in the example rather than
// as a mysterious downcast panic at runtime.
#[allow(dead_code)]
fn _proves_object_store_is_a_hostcall(s: Arc<MemoryObjectStore>) -> Arc<dyn HostCall> {
    s
}
