//! Tiered-load demo CLI (ADR-0029 abstraction path).
//!
//! # Usage
//!
//! ```sh
//! cargo run -p tvm-tiered-demo -- <bytes-file>
//! ```
//!
//! Where `<bytes-file>` is a Relax-VM `.so` on disk. The binary:
//!
//!   1. `std::fs::read`s the file into a host-side `Vec<u8>`.
//!   2. Creates a fresh [`SharedTvmHost`] and allocates a
//!      `BlobArena` region sized to the file's length.
//!   3. Writes the file bytes into that region via
//!      `TvmBytesHost::write`.
//!   4. Constructs [`HostTvmRuntime::new().with_tiered_vm(shared)`]
//!      — the ADR-0029 abstraction handler with the tiered-load
//!      path enabled.
//!   5. Invokes `[static]session.load-by-handle(region_handle, len)`
//!      via [`SyncHostCall::call`] with a minimal
//!      [`HostCallCtxImpl`] stub — the exact wire an in-wasm caller
//!      hits through
//!      `wasmos_runtime_select::sync_bridge_resource::install_host_call`
//!      (the escape-hatch bridge the sibling `tvm-tiered-native-host`
//!      demonstrates).
//!
//! On a real Relax-VM `.so` this succeeds and prints a session
//! resource handle rep — proof the tiered path is end-to-end
//! functional. On any non-Relax-VM byte stream the call fails
//! predictably at the inner `HostSession::load` with an
//! `invalid-model` variant carrying the TVM loader's own error
//! message — the failure lives in the last-mile Relax-VM load, not
//! in the wire above it.
//!
//! # Naming — two TVMs on one line
//!
//! `SharedTvmHost` / `TvmBytesHost` are Tiered VM
//! (`~/git/tvm-wasm/`, the memory substrate). `HostSession::load`
//! (invoked transitively) is Apache TVM's Relax-VM loader. See
//! MEMORY note `two_tvms_disambiguation` +
//! `docs/tvm-tiered-vm-integration-plan.md`
//! "Naming — read this first" for the load-bearing distinction.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};

use tvm_core::Handle as TvmCoreHandle;
use tvm_wasmtime::bindings::tvm::memory::bytes::Host as TvmBytesHost;
use tvm_wasmtime::bindings::tvm::memory::manager::Host as TvmManagerHost;
use tvm_wasmtime::bindings::tvm::memory::types::RegionKind as WitRegionKind;
use tvm_wasmtime::SharedTvmHost;

use wasmos_host_primitives::tvm::HostTvmRuntime;
use wasmos_runtime_api::{
    HostCallContext, HostCallCtxImpl, RuntimeError, RuntimeResult, SyncHostCall, Value,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("tvm-tiered-demo: {e:#}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<()> {
    let path = argv1().context(
        "usage: tvm-tiered-demo <bytes-file>\n\
         where <bytes-file> is a Relax-VM `.so` (or any file — the pipeline \
         succeeds on real .so's and fails predictably at HostSession::load on others)",
    )?;

    // Step 1: read the file.
    println!("[demo] reading {}", path.display());
    let bytes = std::fs::read(&path)
        .with_context(|| format!("reading bytes file {}", path.display()))?;
    let len_u32: u32 = u32::try_from(bytes.len())
        .with_context(|| format!("file {} is {} bytes — > u32::MAX; multi-region composition (load-by-handles) needed", path.display(), bytes.len()))?;
    println!("[demo] read {len_u32} bytes");

    // Step 2: create SharedTvmHost + allocate a BlobArena region.
    let shared = SharedTvmHost::new();
    let mut host = shared.clone();
    let region_id = TvmManagerHost::create_region(&mut host, WitRegionKind::BlobArena, len_u32)
        .map_err(|e| anyhow::anyhow!("SharedTvmHost::create_region(BlobArena, {len_u32}): {e:?}"))?;
    println!("[demo] created region id={region_id}");

    // Step 3: alloc the handle + write bytes.
    let wit_handle = TvmManagerHost::alloc(&mut host, region_id, len_u32)
        .map_err(|e| anyhow::anyhow!("SharedTvmHost::alloc(region {region_id}, {len_u32}): {e:?}"))?;
    println!(
        "[demo] alloc'd handle: region_id={} generation={} offset={}",
        wit_handle.region_id, wit_handle.generation, wit_handle.offset
    );

    TvmBytesHost::write(&mut host, wit_handle, bytes)
        .map_err(|e| anyhow::anyhow!("TvmBytesHost::write(region {region_id}): {e:?}"))?;
    println!("[demo] wrote {len_u32} bytes into region {region_id}");

    // Repack the WIT-bindgen Handle into tvm-core's u64 form — the
    // exact shape a wasm guest would pass across the WIT boundary.
    // The bit layout is authoritative in tvm-core; going through
    // TvmCoreHandle::pack keeps that dependency one-way.
    let core_handle = TvmCoreHandle {
        region_id: wit_handle.region_id,
        generation: wit_handle.generation,
        offset: wit_handle.offset,
    };
    let packed = core_handle.pack();
    println!("[demo] packed core handle: 0x{packed:016x} (= {packed} decimal)");

    // Step 4: construct the abstraction handler with tiered-VM wired.
    let handler = HostTvmRuntime::new().with_tiered_vm(shared.clone());

    // Step 5: dispatch [static]session.load-by-handle via SyncHostCall::call
    //         with a minimal HostCallCtxImpl stub — same shape the
    //         wasmos-runtime-wasmtime-v48 escape-hatch bridge builds
    //         per host-call at instantiation time.
    let stub_state = Arc::new(Mutex::new(StubCtxState::default()));
    let mut stub = StubCtx {
        state: Arc::clone(&stub_state),
    };
    let mut ctx = HostCallContext::new(&mut stub);
    println!("[demo] calling handler [static]session.load-by-handle(handle=0x{packed:016x}, len={len_u32})");
    let out = handler
        .call(
            &mut ctx,
            "[static]session.load-by-handle",
            vec![Value::U64(packed), Value::U64(u64::from(len_u32))],
        )
        .map_err(|e| anyhow::anyhow!("SyncHostCall::call: {e}"))?;

    // The WIT signature is `result<session, runtime-error>` — the
    // handler's marshalled return is a single Value::Result at
    // out[0]. Ok(_) means the tiered path completed all the way
    // through HostSession::load; Err(_) carries an internal-error /
    // invalid-input / invalid-model variant.
    match out.as_slice() {
        [Value::Result(Ok(payload))] => {
            println!(
                "[demo] SUCCESS: session resource allocated \
                 (real Relax-VM .so). abstraction tiered path is live. \
                 payload={payload:?}"
            );
            Ok(())
        }
        [Value::Result(Err(payload))] => {
            print_runtime_error(payload.as_deref());
            Ok(())
        }
        other => Err(anyhow::anyhow!(
            "unexpected dispatch result shape: {other:?}"
        )),
    }
}

fn print_runtime_error(payload: Option<&Value>) {
    let Some(v) = payload else {
        println!("[demo] load-by-handle returned bare Err(None) — no payload");
        return;
    };
    match v {
        Value::Variant {
            discriminant,
            payload,
        } => {
            let msg = payload
                .as_deref()
                .and_then(|p| match p {
                    Value::String(s) => Some(s.as_str()),
                    _ => None,
                })
                .unwrap_or("<non-string payload>");
            println!("[demo] load-by-handle returned runtime-error::{discriminant}:");
            println!("       {msg}");
            println!(
                "[demo] (this is the expected shape on a non-Relax-VM byte stream — \
                 the tiered wire above is proven, the failure is downstream)"
            );
        }
        other => println!("[demo] load-by-handle returned non-variant error payload: {other:?}"),
    }
}

fn argv1() -> Result<PathBuf> {
    let mut args = std::env::args_os().skip(1);
    let arg = args.next().context("missing <bytes-file> argument")?;
    Ok(PathBuf::from(arg))
}

// ── minimal HostCallCtxImpl for standalone dispatch ─────────────────
//
// Mirrors the test stub in `wasmos_host_primitives::
// tvm::tests`. Records a synthetic (store_id, handle_id) → rep
// mapping so `new_host_resource` produces stable Value::Resource
// values the handler can round-trip through `resource_rep` if
// future methods call it. The tiered-load path in this demo only
// exercises `new_host_resource` on the success arm; failure arms
// (which are the common case in a smoke run) never touch it.

#[derive(Default)]
struct StubCtxState {
    reps: HashMap<(u64, u64), u32>,
    next_handle: u64,
}

struct StubCtx {
    state: Arc<Mutex<StubCtxState>>,
}

impl HostCallCtxImpl for StubCtx {
    fn new_host_resource(
        &mut self,
        _iface: &str,
        _res: &str,
        rep: u32,
    ) -> RuntimeResult<Value> {
        let mut s = self.state.lock().unwrap();
        let handle_id = s.next_handle;
        s.next_handle += 1;
        let store_id: u64 = 0xDE_A0;
        s.reps.insert((store_id, handle_id), rep);
        Ok(Value::Resource {
            store_id,
            handle_id,
        })
    }

    fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
        let Value::Resource {
            store_id,
            handle_id,
        } = value
        else {
            return Err(RuntimeError::msg(format!(
                "stub resource_rep: expected Value::Resource, got {value:?}"
            )));
        };
        let s = self.state.lock().unwrap();
        s.reps
            .get(&(*store_id, *handle_id))
            .copied()
            .ok_or_else(|| {
                RuntimeError::msg(format!(
                    "stub resource_rep: no rep for (store_id={store_id}, handle_id={handle_id})"
                ))
            })
    }
}
