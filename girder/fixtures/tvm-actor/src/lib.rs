//! T1 fixture (spike S5 / DESIGN v0.9 §11): a Girder **turn-actor** that uses
//! the tvm-wasm memory substrate. Branches on message-type so one fixture
//! proves both properties:
//!
//! * `"m"` — self-contained round-trip: create region, write the payload,
//!   read it back, return it. Proves the substrate is wired into a real
//!   Girder actor under the runtime/scheduler/supervisor.
//! * `"write"` — create a region, write the payload, return the 12-byte
//!   handle `(region_id, generation, offset, len)` LE.
//! * `"read"` — parse a 12-byte handle from the payload and return the bytes
//!   read from it. Combined with a *different* actor doing `"write"`, this
//!   proves cross-actor sharing: both actors share the runtime's one
//!   `SharedTvmHost`, so a region written by one is readable by another
//!   (the whole point of integrating tvm-wasm — the §19.2 data plane).
#[allow(warnings)]
mod bindings;

use bindings::girder::actor::types::{ActorError, Message};
use bindings::tvm::memory::bytes;
use bindings::tvm::memory::manager;
use bindings::tvm::memory::types::{Handle, RegionKind, TvmError};
use bindings::Guest;

struct Component;

/// T1 phase 3 (spike S5): map a typed `tvm-error` to a **clean message in
/// Girder §8.4 vocabulary**, not the nested `{:?}` Debug. The guest is the
/// only party that sees the typed error (it flows through its `result`), so
/// the taxonomy lives here by necessity (host-side enforcement for
/// *untrusted* tvm actors is a deeper deferred item — IMPLEMENTATION.md).
///
/// All tvm faults are surfaced **gracefully** (the actor survives): a tvm
/// fault is never incarnation-fatal because `SharedTvmHost` outlives the
/// incarnation — a restart cannot remediate it (contrast §13.2 linear
/// memory, which *is* fatal because killing the actor frees it). So a
/// region-full / spilled / bad-handle condition becomes a clean
/// caller-visible error, not a pointless crash-loop.
fn tvm_msg(op: &str, e: TvmError) -> String {
    let kind = match e {
        TvmError::RegionNotFound(id) => format!("invalid-op: region-not-found ({id})"),
        TvmError::StaleHandle => "invalid-op: stale-handle".into(),
        TvmError::OutOfBounds => "invalid-op: out-of-bounds".into(),
        TvmError::NotResident => "not-resident: region spilled, load it first".into(),
        TvmError::AllocationFailed => "resource-exhausted: allocation-failed".into(),
        TvmError::BackingStore(s) => format!("backing-store: {s}"),
        TvmError::Pinned => "invalid-op: region pinned".into(),
    };
    format!("tvm {kind} (during {op})")
}

fn err(op: &str) -> impl Fn(TvmError) -> ActorError + '_ {
    move |e| ActorError::Internal(tvm_msg(op, e))
}

/// Create a fresh region and write `data`; return its `(Handle, len)`.
fn write_region(data: &[u8], kind: RegionKind) -> Result<(Handle, u32), ActorError> {
    let size = data.len().max(1) as u32;
    let region = manager::create_region(kind, size.saturating_add(4096))
        .map_err(err("create-region"))?;
    let h = manager::alloc(region, size).map_err(err("alloc"))?;
    bytes::write(h, data).map_err(err("write"))?;
    Ok((h, size))
}

/// Create a fresh region and reserve `size` bytes — **no write**. The bytes
/// arrive via a region-to-region copy, never through guest linear memory.
fn alloc_region(kind: RegionKind, size: u32) -> Result<Handle, ActorError> {
    let region =
        manager::create_region(kind, size.saturating_add(4096)).map_err(err("create-region"))?;
    manager::alloc(region, size).map_err(err("alloc"))
}

fn pack(h: Handle, len: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity(12);
    v.extend_from_slice(&h.region_id.to_le_bytes());
    v.extend_from_slice(&h.generation.to_le_bytes());
    v.extend_from_slice(&h.offset.to_le_bytes());
    v.extend_from_slice(&len.to_le_bytes());
    v
}

fn unpack(b: &[u8]) -> Result<(Handle, u32), ActorError> {
    if b.len() != 12 {
        return Err(ActorError::InvalidMessage(format!("handle len {}", b.len())));
    }
    Ok((
        Handle {
            region_id: u16::from_le_bytes([b[0], b[1]]),
            generation: u16::from_le_bytes([b[2], b[3]]),
            offset: u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
        },
        u32::from_le_bytes([b[8], b[9], b[10], b[11]]),
    ))
}

impl Guest for Component {
    fn init(_args: Vec<u8>) -> Result<(), ActorError> {
        Ok(())
    }

    fn handle(msg: Message) -> Result<Vec<u8>, ActorError> {
        match msg.message_type.as_str() {
            "write" => {
                let (h, len) = write_region(&msg.payload, RegionKind::HotHeap)?;
                Ok(pack(h, len))
            }
            // T1 phase 2: a *spillable* region (HotHeap is policy-pinned —
            // tvm-core policy: HotHeap/CodeCache/DeviceState are not
            // spillable; BlobArena/ObjectArena/PageStore are).
            "write-spillable" => {
                let (h, len) = write_region(&msg.payload, RegionKind::BlobArena)?;
                Ok(pack(h, len))
            }
            "read" => {
                let (h, len) = unpack(&msg.payload)?;
                bytes::read(h, len).map_err(err("read"))
            }
            // T1 phase 4 (spike S6 D1): the §19.2 bulk-movement path.
            // Move the payload region A -> region B with `copy-region`,
            // which goes region -> host scratch -> region and **never
            // touches guest linear memory** (fast-paths.md). The only
            // guest<->region copies here are the setup write and the
            // verification read; the A->B move itself is host-side.
            "copy" => {
                let (a, len) = write_region(&msg.payload, RegionKind::HotHeap)?;
                let b = alloc_region(RegionKind::HotHeap, len)?;
                bytes::copy_region(a.region_id, a.offset, b.region_id, b.offset, len)
                    .map_err(err("copy-region"))?;
                bytes::read(b, len).map_err(err("read-b"))
            }
            // T1 phase 2: lifecycle. Spill the region behind a handle to the
            // host's backing store (frees memory), or load it back. The
            // region id is the handle's first field.
            "spill" => {
                let (h, _) = unpack(&msg.payload)?;
                manager::spill_region(h.region_id).map_err(err("spill-region"))?;
                Ok(b"spilled".to_vec())
            }
            "load" => {
                let (h, _) = unpack(&msg.payload)?;
                manager::load_region(h.region_id).map_err(err("load-region"))?;
                Ok(b"loaded".to_vec())
            }
            // default ("m"): self-contained round-trip through a region.
            _ => {
                let (h, len) = write_region(&msg.payload, RegionKind::HotHeap)?;
                bytes::read(h, len).map_err(err("read"))
            }
        }
    }
}

bindings::export!(Component with_types_in bindings);
