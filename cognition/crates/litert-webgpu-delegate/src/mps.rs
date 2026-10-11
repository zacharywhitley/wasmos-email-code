//! Roadmap perf sequence C probe — reach through wgpu's
//! HAL escape hatch to the raw `metal::Device`.
//!
//! **What this module IS**
//!
//! A single function [`probe_raw_device`] that, given a
//! shared `WgpuDeviceHandle` (post-E.j), returns a `String`
//! summary of the underlying `metal::Device` — its name and
//! registry id.  If we can read those, we've confirmed the
//! HAL escape hatch works on this wgpu version + this
//! host + our device build.  That's the load-bearing
//! precondition for any future MPS integration.
//!
//! **What this module is NOT**
//!
//! - Not an MPS integration.  There's no `MPSCNNConvolution`
//!   call site, no MPS graph, no kernel-routing decision
//!   logic.  Those are the future work this probe unblocks.
//! - Not a stable public surface.  The wgpu HAL API is
//!   unsafe by design and can move between wgpu minor
//!   versions; a real MPS integration will pin wgpu tight
//!   and re-verify the reach on every bump.
//!
//! # Why gate through the shared wgpu device
//!
//! Post-E.j we hold exactly one `wgpu::Instance` +
//! `Adapter` + `Device` + `Queue` per process.  Reaching the
//! raw MTLDevice through this quartet — rather than
//! creating a separate `MTLCreateSystemDefaultDevice`
//! handle — is the only way a future MPS kernel could
//! share memory with wgpu buffers on the same device.
//! Two MTLDevices from independent handles cannot share
//! `MTLBuffer`s cheaply.
//!
//! # Sketch of the routing plan (future work)
//!
//! The eventual MPS-conv path, if landed:
//!
//! 1. `WebGpuKernelPrepare` peephole recognizes Conv2D
//!    shapes MPS handles well (3x3 or 1x1, HIGH C_in/C_out).
//! 2. For those, allocate an `MPSCNNConvolution` at Prepare
//!    time.  Its weights come from the same wgpu buffer
//!    the WGSL kernel would use — no CPU-side copy.
//! 3. At Invoke, `MPSCNNConvolution::encode_batch_to_command_buffer`
//!    into a `MTLCommandBuffer` from the same command queue
//!    the wgpu backend uses (or an interop buffer).
//! 4. Wgpu-side dispatches for the remaining ops run as
//!    today — the trace collector from Phase B measures
//!    whether the MPS route wins on Apple Silicon.
//!
//! Blockers to unblock in order:
//! - Command-buffer interop between wgpu and MPS on the
//!   same MTLCommandQueue.  wgpu-hal 22 exposes the queue
//!   via a similar `as_hal` escape but the surface is
//!   `Mutex<metal::CommandQueue>`.
//! - MPS weight loading from an existing MTLBuffer without
//!   round-tripping through CPU.
//! - Falling back to WGSL when MPS refuses (unusual conv
//!   shape, unsupported activation, layout mismatch).

use wgpu::hal::metal::Api as MetalApi;

use crate::wgpu_bridge::WgpuDeviceHandle;

/// Return a short one-line summary of the raw MTLDevice
/// backing this wgpu handle, or `None` if the wgpu backend
/// is not Metal on this platform.
///
/// The summary format is deliberately loose — callers log
/// it for humans, not parse it.
///
/// # Safety
///
/// This function is `unsafe` because it reaches through
/// wgpu's HAL escape hatch (documented as unsafe by wgpu).
/// The returned `String` is fully owned and safe to move
/// across threads; no wgpu-owned pointer escapes.
pub unsafe fn probe_raw_device(handle: &WgpuDeviceHandle) -> Option<String> {
    // `WgpuDeviceHandle.inner: Arc<DeviceInner>`; the
    // Deref chain gives us access to `.device` for
    // `as_hal<MetalApi, _, _>`.  `Device::as_hal` itself
    // wraps the callback's return in one `Option` (None
    // iff this Device is not backed by the requested HAL);
    // our callback also returns `Option<String>` (None
    // iff the callback got a None handle, which shouldn't
    // happen post-`request_adapter` but we tolerate it).
    // Flatten the double-Option before returning.
    let summary: Option<Option<String>> = unsafe {
        handle
            .inner()
            .device
            .as_hal::<MetalApi, _, _>(|maybe_dev| {
                let dev = maybe_dev?;
                let raw_mutex = dev.raw_device();
                let raw = raw_mutex.lock();
                Some(format!(
                    "metal device: name={:?} registry_id={} \
                     supports_family_apple7={}",
                    raw.name(),
                    raw.registry_id(),
                    raw.supports_family(::metal::MTLGPUFamily::Apple7),
                ))
            })
    };
    summary.flatten()
}
