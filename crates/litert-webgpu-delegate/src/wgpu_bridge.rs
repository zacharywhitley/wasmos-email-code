//! Roadmap §3 Phase B — WebGPU device / pipeline / buffer /
//! dispatch bridge, C-ABI exports the sibling
//! `csrc/webgpu_delegate.cc` calls into for the E.6 dispatch
//! path.
//!
//! ## Two build modes
//!
//! * Default (Phase B.1 posture, `--features dispatch-
//!   runtime` OFF) — every FFI stub returns null / no-op;
//!   the delegate compiles but never dispatches, so LiteRT
//!   falls back to CPU kernels.  Suitable for consumers that
//!   only need the WGSL codegen half.
//! * `dispatch-runtime` feature ON (Phase B.2, this file's
//!   real impl) — pulls the Rust `wgpu` crate + `pollster`;
//!   the FFI bodies drive a real WebGPU device on the
//!   platform's native backend (Metal on macOS, Vulkan on
//!   Linux, D3D12 on Windows).
//!
//! Design: DISPATCH-DESIGN.md §10a Option 3.  Rust FFI bridge
//! keeps the C++ delegate ignorant of platform-specific
//! WebGPU details.  Async operations wrap through
//! `pollster::block_on` so the C ABI stays synchronous.
//!
//! ## C ABI surface (unchanged across build modes)
//!
//! Every function is `#[no_mangle] pub unsafe extern "C"`.
//! Signatures do NOT change between Phase B.1 and B.2; only
//! the bodies.  The C++ side keeps calling
//! `litert_wgpu_init` / `_dispatch` / etc. without knowing
//! whether it hit a real WebGPU device or a stub.

use core::ffi::c_char;

/// Opaque device handle.  Lifetime: created by
/// `litert_wgpu_init`, released by `litert_wgpu_drop_device`.
///
/// In `dispatch-runtime` mode this holds an `Arc` to a
/// process-shared [`DeviceInner`] (Roadmap §3 Phase E.j —
/// session-cold wgpu init is paid once per process rather
/// than once per delegate creation).  In stub mode it's
/// zero-sized.
///
/// # Why Arc + OnceLock instead of one-and-done
///
/// Every field on the C ABI stays the same.  Each session
/// that calls [`litert_wgpu_init`] gets a fresh `Box`
/// wrapping an `Arc::clone` of the shared inner; a session
/// that calls [`litert_wgpu_drop_device`] drops that clone.
/// The shared `DeviceInner` sticks around until process
/// exit (or until every session has dropped its handle,
/// whichever comes first — an `Arc::strong_count` of 1
/// left in the `OnceLock` triggers no work; a re-init after
/// full drop would rebuild via the same `OnceLock::get_or_init`
/// path).
///
/// This keeps the wgpu:: `Instance` / `Adapter` / `Device`
/// / `Queue` quartet alive across delegate sessions — Apple
/// Silicon's Metal driver especially benefits, since
/// `pollster::block_on(request_adapter)` alone runs ~5-10 ms
/// on a cold call.
#[repr(C)]
pub struct WgpuDeviceHandle {
    #[cfg(feature = "dispatch-runtime")]
    pub(crate) inner: std::sync::Arc<DeviceInner>,
    #[cfg(not(feature = "dispatch-runtime"))]
    _phase_b1_marker: [u8; 0],
}

#[cfg(feature = "dispatch-runtime")]
impl WgpuDeviceHandle {
    /// Crate-internal accessor for the shared inner.
    /// Used by the MPS probe (perf sequence C) to reach
    /// the `wgpu::Device` for `as_hal`.
    pub(crate) fn inner(&self) -> &DeviceInner {
        &self.inner
    }
}


/// Opaque compute pipeline handle.  Retained per node in the
/// delegated subgraph.  Freed alongside the device.
#[repr(C)]
pub struct WgpuPipelineHandle {
    #[cfg(feature = "dispatch-runtime")]
    inner: wgpu::ComputePipeline,
    #[cfg(not(feature = "dispatch-runtime"))]
    _phase_b1_marker: [u8; 0],
}

/// Opaque bind-group handle.  Retained per node.  Phase B.2
/// stores the wgpu::BindGroup; Phase B.1 zero-sized.
#[repr(C)]
pub struct WgpuBindGroupHandle {
    #[cfg(feature = "dispatch-runtime")]
    inner: wgpu::BindGroup,
    #[cfg(not(feature = "dispatch-runtime"))]
    _phase_b1_marker: [u8; 0],
}

/// Opaque buffer handle.  Retained per tensor across the
/// subgraph's lifetime.
#[repr(C)]
pub struct WgpuBufferHandle {
    #[cfg(feature = "dispatch-runtime")]
    inner: wgpu::Buffer,
    #[cfg(not(feature = "dispatch-runtime"))]
    _phase_b1_marker: [u8; 0],
}

#[cfg(feature = "dispatch-runtime")]
pub(crate) struct DeviceInner {
    _instance: wgpu::Instance,
    _adapter: wgpu::Adapter,
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
}

// SAFETY: wgpu 22's `Instance`, `Adapter`, `Device`, and
// `Queue` are all internally reference-counted (`Arc`
// around the raw platform handles) and documented Send +
// Sync.  Wrapping in a shared `Arc` is safe.  A `_` prefix
// on `_instance` / `_adapter` marks them dead-code-wise as
// keep-alive owners; they're required for `Device` / `Queue`
// lifetime and mustn't be dropped early.

/// Process-wide shared `DeviceInner` — created lazily on
/// the first successful `litert_wgpu_init`, reused by every
/// subsequent call.
///
/// A failed init (adapter or device request denied) does
/// NOT poison this cell — the next call gets a fresh
/// attempt via a second `OnceLock` set race.  In practice
/// that failure is either "no wgpu backend at all" (fatal
/// and stable across calls) or a transient hiccup where
/// retry might succeed.
#[cfg(feature = "dispatch-runtime")]
static SHARED_DEVICE: std::sync::OnceLock<std::sync::Arc<DeviceInner>> =
    std::sync::OnceLock::new();

/// Build the shared inner from scratch.  Returns `None` on
/// any wgpu-side failure — matches the prior contract of
/// `litert_wgpu_init` returning null.
#[cfg(feature = "dispatch-runtime")]
fn build_device_inner() -> Option<DeviceInner> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::default());
    let adapter = pollster::block_on(instance.request_adapter(
        &wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        },
    ))?;
    let (device, queue) = pollster::block_on(adapter.request_device(
        &wgpu::DeviceDescriptor {
            label: Some("litert-webgpu-delegate"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            memory_hints: wgpu::MemoryHints::Performance,
        },
        None,
    ))
    .ok()?;
    Some(DeviceInner {
        _instance: instance,
        _adapter: adapter,
        device,
        queue,
    })
}

/// Initialize a WebGPU device.
///
/// § Phase E.j — reuses a **process-shared** `DeviceInner`
/// after the first successful call.  Blocks only on the
/// initial init; subsequent calls just clone an `Arc`
/// (~nanoseconds).  Returns null on failure — no adapter
/// available, no device grantable.
///
/// # Safety
///
/// The returned pointer, if non-null, MUST be released via
/// `litert_wgpu_drop_device` exactly once.  Passing to any
/// bridge function beyond `_drop_device` after release is UB.
#[no_mangle]
pub unsafe extern "C" fn litert_wgpu_init() -> *mut WgpuDeviceHandle {
    #[cfg(feature = "dispatch-runtime")]
    {
        // Fast path: the shared cell already holds a device.
        // `get()` is a wait-free atomic load on the happy path
        // and a plain arc-clone thereafter.
        if let Some(inner) = SHARED_DEVICE.get() {
            return Box::into_raw(Box::new(WgpuDeviceHandle {
                inner: std::sync::Arc::clone(inner),
            }));
        }
        // Slow path: build a fresh inner and race to install
        // it.  `set` races cooperatively — the loser drops
        // its own inner and reads the winner's.  If we can't
        // build one at all, propagate the null-return contract.
        let fresh = match build_device_inner() {
            Some(d) => std::sync::Arc::new(d),
            None => return core::ptr::null_mut(),
        };
        // Ignore the Err (someone else won); either way,
        // `SHARED_DEVICE.get()` now returns the winner.
        let _ = SHARED_DEVICE.set(std::sync::Arc::clone(&fresh));
        let winner = SHARED_DEVICE
            .get()
            .cloned()
            .unwrap_or(fresh);
        Box::into_raw(Box::new(WgpuDeviceHandle { inner: winner }))
    }
    #[cfg(not(feature = "dispatch-runtime"))]
    {
        core::ptr::null_mut()
    }
}

/// Release the device.  Idempotent on a null pointer.
///
/// § Phase E.j — this drops the per-session `Arc` clone
/// held in the handle.  The shared `DeviceInner` in
/// [`SHARED_DEVICE`] stays alive across calls, so the next
/// `litert_wgpu_init` reuses the same wgpu Instance +
/// Adapter + Device + Queue quartet without paying the
/// ~5-10 ms `block_on(request_adapter)` cost again.
///
/// # Safety
///
/// `device` MUST be a value previously returned by
/// `litert_wgpu_init`, OR null.
#[no_mangle]
pub unsafe extern "C" fn litert_wgpu_drop_device(device: *mut WgpuDeviceHandle) {
    if device.is_null() {
        return;
    }
    #[cfg(feature = "dispatch-runtime")]
    {
        drop(Box::from_raw(device));
    }
    #[cfg(not(feature = "dispatch-runtime"))]
    {
        let _ = device;
    }
}

/// Create a compute pipeline from WGSL source.
///
/// # Safety
///
/// `device` MUST be a live handle from `litert_wgpu_init`
/// (non-null when `dispatch-runtime` is active).
/// `wgsl_source` MUST be a valid null-terminated UTF-8 C
/// string.  `entry_point` MUST be a valid null-terminated
/// C string naming an `@compute` entry point in the WGSL.
///
/// Returns null on failure.
#[no_mangle]
pub unsafe extern "C" fn litert_wgpu_create_pipeline(
    device: *mut WgpuDeviceHandle,
    wgsl_source: *const c_char,
    entry_point: *const c_char,
) -> *mut WgpuPipelineHandle {
    #[cfg(feature = "dispatch-runtime")]
    {
        if device.is_null() || wgsl_source.is_null() || entry_point.is_null() {
            return core::ptr::null_mut();
        }
        let dev = &(*device).inner;
        let source = match core::ffi::CStr::from_ptr(wgsl_source).to_str() {
            Ok(s) => s,
            Err(_) => return core::ptr::null_mut(),
        };
        let entry = match core::ffi::CStr::from_ptr(entry_point).to_str() {
            Ok(s) => s,
            Err(_) => return core::ptr::null_mut(),
        };
        let module = dev.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("litert-webgpu-delegate-kernel"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipeline = dev.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("litert-webgpu-delegate-pipeline"),
            layout: None,
            module: &module,
            entry_point: entry,
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });
        Box::into_raw(Box::new(WgpuPipelineHandle { inner: pipeline }))
    }
    #[cfg(not(feature = "dispatch-runtime"))]
    {
        let _ = (device, wgsl_source, entry_point);
        core::ptr::null_mut()
    }
}

/// Release a pipeline handle.  Idempotent on null.
///
/// # Safety
///
/// `pipeline` MUST be a value from
/// `litert_wgpu_create_pipeline`, or null.
#[no_mangle]
pub unsafe extern "C" fn litert_wgpu_drop_pipeline(pipeline: *mut WgpuPipelineHandle) {
    if pipeline.is_null() {
        return;
    }
    #[cfg(feature = "dispatch-runtime")]
    {
        drop(Box::from_raw(pipeline));
    }
    #[cfg(not(feature = "dispatch-runtime"))]
    {
        let _ = pipeline;
    }
}

/// Create a WebGPU buffer.  `usage` is a bitmask matching
/// `wgpu::BufferUsages`.  For the elementwise family:
///   STORAGE (0x80) | COPY_SRC (0x04) | COPY_DST (0x08) = 0x8C.
///
/// # Safety
///
/// `device` MUST be a live handle.  Returns null on allocation
/// failure.
#[no_mangle]
pub unsafe extern "C" fn litert_wgpu_create_buffer(
    device: *mut WgpuDeviceHandle,
    size_bytes: u64,
    usage: u32,
) -> *mut WgpuBufferHandle {
    #[cfg(feature = "dispatch-runtime")]
    {
        if device.is_null() {
            return core::ptr::null_mut();
        }
        let dev = &(*device).inner;
        let usage_flags = wgpu::BufferUsages::from_bits_truncate(usage);
        let buffer = dev.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("litert-webgpu-delegate-buffer"),
            size: size_bytes,
            usage: usage_flags,
            mapped_at_creation: false,
        });
        Box::into_raw(Box::new(WgpuBufferHandle { inner: buffer }))
    }
    #[cfg(not(feature = "dispatch-runtime"))]
    {
        let _ = (device, size_bytes, usage);
        core::ptr::null_mut()
    }
}

/// Create a bind group binding `buffer_handles` at binding
/// slots 0..N of the pipeline's bind-group-layout-index-0.
///
/// Phase B.2's `create_pipeline` uses `layout: None` (auto
/// layout inferred from the WGSL), so the layout is queryable
/// via `pipeline.get_bind_group_layout(0)`.
///
/// `buffer_handles` MUST have `count` valid `WgpuBufferHandle*`
/// entries.  Each is bound at the corresponding binding slot
/// (element 0 → binding 0, element 1 → binding 1, ...).
///
/// # Safety
///
/// `device` + `pipeline` + every entry in `buffer_handles`
/// MUST be live.  `buffer_handles` MUST be a valid pointer to
/// `count` `*mut WgpuBufferHandle` values.
///
/// Returns null on failure.
#[no_mangle]
pub unsafe extern "C" fn litert_wgpu_create_bind_group(
    device: *mut WgpuDeviceHandle,
    pipeline: *mut WgpuPipelineHandle,
    buffer_handles: *const *mut WgpuBufferHandle,
    count: u32,
) -> *mut WgpuBindGroupHandle {
    #[cfg(feature = "dispatch-runtime")]
    {
        if device.is_null() || pipeline.is_null() {
            return core::ptr::null_mut();
        }
        if count > 0 && buffer_handles.is_null() {
            return core::ptr::null_mut();
        }
        let dev = &(*device).inner;
        let pipe = &(*pipeline).inner;
        let layout = pipe.get_bind_group_layout(0);
        let bufs = core::slice::from_raw_parts(buffer_handles, count as usize);
        let mut entries = Vec::with_capacity(count as usize);
        for (i, &bh) in bufs.iter().enumerate() {
            if bh.is_null() {
                return core::ptr::null_mut();
            }
            let buf = &(*bh).inner;
            entries.push(wgpu::BindGroupEntry {
                binding: i as u32,
                resource: buf.as_entire_binding(),
            });
        }
        let bg = dev.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("litert-webgpu-delegate-bind-group"),
            layout: &layout,
            entries: &entries,
        });
        Box::into_raw(Box::new(WgpuBindGroupHandle { inner: bg }))
    }
    #[cfg(not(feature = "dispatch-runtime"))]
    {
        let _ = (device, pipeline, buffer_handles, count);
        core::ptr::null_mut()
    }
}

/// Release a bind group.  Idempotent on null.
///
/// # Safety
///
/// `bind_group` MUST be a value from
/// `litert_wgpu_create_bind_group`, or null.
#[no_mangle]
pub unsafe extern "C" fn litert_wgpu_drop_bind_group(bind_group: *mut WgpuBindGroupHandle) {
    if bind_group.is_null() {
        return;
    }
    #[cfg(feature = "dispatch-runtime")]
    {
        drop(Box::from_raw(bind_group));
    }
    #[cfg(not(feature = "dispatch-runtime"))]
    {
        let _ = bind_group;
    }
}

/// Release a buffer.
///
/// # Safety
///
/// `buffer` MUST be a value from `litert_wgpu_create_buffer`,
/// or null.
#[no_mangle]
pub unsafe extern "C" fn litert_wgpu_drop_buffer(buffer: *mut WgpuBufferHandle) {
    if buffer.is_null() {
        return;
    }
    #[cfg(feature = "dispatch-runtime")]
    {
        drop(Box::from_raw(buffer));
    }
    #[cfg(not(feature = "dispatch-runtime"))]
    {
        let _ = buffer;
    }
}

/// Copy `data_len` bytes from a host pointer into `buffer` at
/// `offset`.  Fire-and-forget; errors surface at the next
/// dispatch or readback.
///
/// # Safety
///
/// `device` + `buffer` MUST be live.  `data` MUST point to at
/// least `data_len` valid bytes.  `offset + data_len` MUST
/// fit within the buffer.
#[no_mangle]
pub unsafe extern "C" fn litert_wgpu_write_buffer(
    device: *mut WgpuDeviceHandle,
    buffer: *mut WgpuBufferHandle,
    offset: u64,
    data: *const u8,
    data_len: u64,
) {
    #[cfg(feature = "dispatch-runtime")]
    {
        if device.is_null() || buffer.is_null() || data.is_null() {
            return;
        }
        let dev = &(*device).inner;
        let buf = &(*buffer).inner;
        let slice = core::slice::from_raw_parts(data, data_len as usize);
        dev.queue.write_buffer(buf, offset, slice);
    }
    #[cfg(not(feature = "dispatch-runtime"))]
    {
        let _ = (device, buffer, offset, data, data_len);
    }
}

/// Dispatch a single compute pipeline with the given bind
/// group and workgroup counts.  Submits + blocks on
/// completion before returning.
///
/// # Safety
///
/// All handles MUST be live.  Workgroup counts MUST be
/// within the device's limits.
#[no_mangle]
pub unsafe extern "C" fn litert_wgpu_dispatch(
    device: *mut WgpuDeviceHandle,
    pipeline: *mut WgpuPipelineHandle,
    bind_group: *mut WgpuBindGroupHandle,
    x: u32,
    y: u32,
    z: u32,
) {
    #[cfg(feature = "dispatch-runtime")]
    {
        if device.is_null() || pipeline.is_null() || bind_group.is_null() {
            return;
        }
        let dev = &(*device).inner;
        let pipe = &(*pipeline).inner;
        let bg = &(*bind_group).inner;
        // Phase B / §3 Phase E.m — trace the three phases of a
        // single dispatch separately so a caller can see
        // whether time lives on encode, submit, or poll.  Zero
        // cost when LITERT_WGPU_TRACE is unset.
        let encoder = crate::trace::record("dispatch-encode", || {
            let mut e = dev.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("litert-webgpu-delegate-encoder"),
            });
            {
                let mut pass = e.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("litert-webgpu-delegate-pass"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(pipe);
                pass.set_bind_group(0, bg, &[]);
                pass.dispatch_workgroups(x, y, z);
            }
            e
        });
        let cb = encoder.finish();
        crate::trace::record("dispatch-submit", || {
            dev.queue.submit(std::iter::once(cb));
        });
        // Block until GPU work completes so downstream readback
        // sees the results.
        crate::trace::record("dispatch-poll", || {
            dev.device.poll(wgpu::Maintain::Wait);
        });
    }
    #[cfg(not(feature = "dispatch-runtime"))]
    {
        let _ = (device, pipeline, bind_group, x, y, z);
    }
}

/// Roadmap §3 Phase E.c — dispatch-configured fused verb.
///
/// Fuses N (pipeline, bind_group, workgroup_count) triples
/// into a single command encoder + single compute pass +
/// single queue submit + single device.poll(Wait).  Replaces
/// the per-node `litert_wgpu_dispatch` loop pattern where
/// each node paid a full GPU fence round-trip.
///
/// Precedent:
///   * ORT fork native — 5× win via
///     `browser:webgpu@0.9 device.dispatch-compute-one`
///     (memory: `ort_fork_fused_dispatch_verb`).
///   * ExecuTorch native — 9-13% win via
///     `compute-pass-encoder.dispatch-configured`
///     (memory: `dispatch_configured_perf_lever_wip`).
///
/// This is the native counterpart — same pattern, no
/// browser JSPI hop to save because we're already native,
/// but the wgpu-native `submit()` still has per-call
/// overhead (~1-2 ms fence) that fuses well.
///
/// # Safety
///
/// - `device` MUST be live.
/// - The `pipelines` and `bind_groups` arrays MUST each have
///   at least `count` elements, and every non-null entry MUST
///   be a live handle.  Null entries in either array skip the
///   corresponding dispatch (correctness fallback for the
///   delegate's own error path).
/// - `xs`, `ys`, `zs` MUST each have at least `count`
///   elements.
#[no_mangle]
pub unsafe extern "C" fn litert_wgpu_dispatch_batch(
    device: *mut WgpuDeviceHandle,
    pipelines: *const *const WgpuPipelineHandle,
    bind_groups: *const *const WgpuBindGroupHandle,
    xs: *const u32,
    ys: *const u32,
    zs: *const u32,
    count: u32,
) {
    #[cfg(feature = "dispatch-runtime")]
    {
        if device.is_null() || count == 0 {
            return;
        }
        if pipelines.is_null() || bind_groups.is_null()
            || xs.is_null() || ys.is_null() || zs.is_null() {
            return;
        }
        let dev = &(*device).inner;
        let pipes = core::slice::from_raw_parts(pipelines, count as usize);
        let bgs = core::slice::from_raw_parts(bind_groups, count as usize);
        let xs = core::slice::from_raw_parts(xs, count as usize);
        let ys = core::slice::from_raw_parts(ys, count as usize);
        let zs = core::slice::from_raw_parts(zs, count as usize);

        // Phase B — same encode/submit/poll trace as the single-
        // dispatch verb, so a caller comparing individual vs
        // batched dispatch sees where the batching saved cost.
        let encoder = crate::trace::record("dispatch-batch-encode", || {
            let mut e = dev.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("litert-webgpu-delegate-batch-encoder"),
            });
            {
                let mut pass = e.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("litert-webgpu-delegate-batch-pass"),
                    timestamp_writes: None,
                });
                for i in 0..count as usize {
                    let p = pipes[i];
                    let b = bgs[i];
                    if p.is_null() || b.is_null() {
                        continue;
                    }
                    let pipe = &(*p).inner;
                    let bg = &(*b).inner;
                    pass.set_pipeline(pipe);
                    pass.set_bind_group(0, bg, &[]);
                    pass.dispatch_workgroups(xs[i], ys[i], zs[i]);
                }
            }
            e
        });
        let cb = encoder.finish();
        crate::trace::record("dispatch-batch-submit", || {
            dev.queue.submit(std::iter::once(cb));
        });
        // ONE poll for the whole batch, not one per node.
        crate::trace::record("dispatch-batch-poll", || {
            dev.device.poll(wgpu::Maintain::Wait);
        });
    }
    #[cfg(not(feature = "dispatch-runtime"))]
    {
        let _ = (device, pipelines, bind_groups, xs, ys, zs, count);
    }
}

/// Read `out_len` bytes from `buffer` at `offset` into a host
/// pointer.  Blocks until GPU work completes + readback maps.
///
/// # Safety
///
/// `device` + `buffer` MUST be live.  `out` MUST point to at
/// least `out_len` writable bytes.  `offset + out_len` MUST
/// fit within the buffer.  The buffer MUST have been created
/// with `COPY_SRC` in its usage flags.
#[no_mangle]
pub unsafe extern "C" fn litert_wgpu_read_buffer(
    device: *mut WgpuDeviceHandle,
    buffer: *mut WgpuBufferHandle,
    offset: u64,
    out: *mut u8,
    out_len: u64,
) {
    #[cfg(feature = "dispatch-runtime")]
    {
        if device.is_null() || buffer.is_null() || out.is_null() {
            return;
        }
        let dev = &(*device).inner;
        let src_buf = &(*buffer).inner;
        // Stage through a MAP_READ buffer.  wgpu doesn't let
        // us map non-MAP_READ buffers directly, so allocate a
        // temporary readback buffer, copy_buffer_to_buffer,
        // then map + memcpy.
        let readback = dev.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("litert-webgpu-delegate-readback"),
            size: out_len,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = dev.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("litert-webgpu-delegate-readback-encoder"),
        });
        encoder.copy_buffer_to_buffer(src_buf, offset, &readback, 0, out_len);
        dev.queue.submit(std::iter::once(encoder.finish()));
        // Map + wait.
        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        dev.device.poll(wgpu::Maintain::Wait);
        // Ignore Result; a failure just leaves the out buffer
        // unchanged (the C++ side's caller sees stale bytes,
        // which for a Phase B correctness gate would be caught
        // by argmax mismatch).
        let _ = rx.recv();
        let mapped = slice.get_mapped_range();
        let dst = core::slice::from_raw_parts_mut(out, out_len as usize);
        dst.copy_from_slice(&mapped);
        drop(mapped);
        readback.unmap();
    }
    #[cfg(not(feature = "dispatch-runtime"))]
    {
        let _ = (device, buffer, offset, out, out_len);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Phase B.1 baseline — with `dispatch-runtime` OFF, init
    /// MUST return null so LiteRT falls back to CPU kernels.
    #[cfg(not(feature = "dispatch-runtime"))]
    #[test]
    fn init_returns_null_in_phase_b1() {
        unsafe {
            let device = litert_wgpu_init();
            assert!(device.is_null(), "Phase B.1 must return null from litert_wgpu_init");
        }
    }

    /// Phase B.2 baseline — with `dispatch-runtime` ON, init
    /// SHOULD return a live device on any macOS/Linux/Windows
    /// host with wgpu-compatible drivers.  A failure here on
    /// CI without a GPU is expected and non-fatal — Phase D
    /// covers gated harness setup.
    #[cfg(feature = "dispatch-runtime")]
    #[test]
    fn init_and_drop_roundtrip_when_runtime_active() {
        unsafe {
            let device = litert_wgpu_init();
            if !device.is_null() {
                litert_wgpu_drop_device(device);
            } else {
                eprintln!("wgpu init returned null — likely no adapter on this host; \
                           skipping runtime test (Phase D covers gating).");
            }
        }
    }

    /// §3 Phase E.j — two sequential `litert_wgpu_init` calls
    /// must reuse the same underlying `DeviceInner`.  The
    /// public C ABI can't observe Arc identity, so we check
    /// pointer equality of the wgpu::Device global id
    /// (`device.global_id()` is a `Copy` id derived from the
    /// underlying handle).  Fresh session ⇒ same device ⇒
    /// same id.
    #[cfg(feature = "dispatch-runtime")]
    #[test]
    fn phase_ej_shared_device_across_two_init_calls() {
        unsafe {
            let a = litert_wgpu_init();
            if a.is_null() {
                eprintln!("wgpu init returned null — skipping E.j sharing test.");
                return;
            }
            let b = litert_wgpu_init();
            assert!(!b.is_null(), "second init returned null after successful first init");

            // wgpu::Device exposes global_id() -> a Copy id.
            // Same shared underlying wgpu::Device ⇒ same id.
            // The parenthesized `(&(*_).inner)` pattern avoids
            // taking a reference through a raw-pointer deref,
            // which Miri and the borrow checker refuse.
            let inner_a = &(&*a).inner;
            let inner_b = &(&*b).inner;
            let id_a = inner_a.device.global_id();
            let id_b = inner_b.device.global_id();
            assert_eq!(
                id_a, id_b,
                "Phase E.j: expected shared wgpu Device across sessions"
            );
            let q_a = inner_a.queue.global_id();
            let q_b = inner_b.queue.global_id();
            assert_eq!(
                q_a, q_b,
                "Phase E.j: expected shared wgpu Queue across sessions"
            );
            // Arc's strong count must be at least 3: the two
            // sessions plus the SHARED_DEVICE OnceLock.
            let strong = std::sync::Arc::strong_count(inner_a);
            assert!(
                strong >= 3,
                "Phase E.j: expected shared Arc, strong_count={strong}",
            );

            litert_wgpu_drop_device(a);
            litert_wgpu_drop_device(b);
        }
    }

    #[test]
    fn drop_device_accepts_null() {
        unsafe { litert_wgpu_drop_device(core::ptr::null_mut()); }
    }

    #[test]
    fn drop_pipeline_accepts_null() {
        unsafe { litert_wgpu_drop_pipeline(core::ptr::null_mut()); }
    }

    #[test]
    fn drop_buffer_accepts_null() {
        unsafe { litert_wgpu_drop_buffer(core::ptr::null_mut()); }
    }

    #[test]
    fn drop_bind_group_accepts_null() {
        unsafe { litert_wgpu_drop_bind_group(core::ptr::null_mut()); }
    }

    /// Phase B.2 end-to-end smoke: real Add kernel through
    /// the whole FFI chain — init, create_pipeline (with a
    /// minimal 2-input-1-output binary-add WGSL), create three
    /// buffers, create bind group, write inputs, dispatch,
    /// read output, verify correctness.
    ///
    /// Runs only under `dispatch-runtime`.  A missing wgpu
    /// adapter (headless CI without a GPU) is treated as
    /// non-fatal skip.
    #[cfg(feature = "dispatch-runtime")]
    #[test]
    fn end_to_end_add_kernel_roundtrip() {
        use std::ffi::CString;

        unsafe {
            let device = litert_wgpu_init();
            if device.is_null() {
                eprintln!("wgpu init returned null — no adapter; skipping");
                return;
            }

            // Minimal binary-add WGSL: 4 f32s per thread.
            // Simplified from the delegate's DSL bank —
            // hand-written here so the test doesn't depend on
            // litert-wgsl-codegen.
            let wgsl = r#"
@group(0) @binding(0) var<storage, read>       a: array<f32>;
@group(0) @binding(1) var<storage, read>       b: array<f32>;
@group(0) @binding(2) var<storage, read_write> c: array<f32>;

@compute @workgroup_size(64, 1, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i < arrayLength(&a)) {
        c[i] = a[i] + b[i];
    }
}
"#;

            let wgsl_c = CString::new(wgsl).unwrap();
            let entry_c = CString::new("main").unwrap();
            let pipeline = litert_wgpu_create_pipeline(
                device, wgsl_c.as_ptr(), entry_c.as_ptr());
            assert!(!pipeline.is_null(), "pipeline creation failed");

            const N: u64 = 128;
            const BYTES: u64 = N * 4;
            // STORAGE | COPY_SRC | COPY_DST = 0x80 | 0x04 | 0x08 = 0x8C.
            let usage = 0x8Cu32;
            let buf_a = litert_wgpu_create_buffer(device, BYTES, usage);
            let buf_b = litert_wgpu_create_buffer(device, BYTES, usage);
            let buf_c = litert_wgpu_create_buffer(device, BYTES, usage);
            assert!(!buf_a.is_null() && !buf_b.is_null() && !buf_c.is_null());

            let mut a_host: Vec<f32> = (0..N as usize).map(|i| i as f32).collect();
            let mut b_host: Vec<f32> = (0..N as usize).map(|i| (i as f32) * 2.0).collect();
            let a_bytes: Vec<u8> = a_host.iter()
                .flat_map(|v| v.to_le_bytes()).collect();
            let b_bytes: Vec<u8> = b_host.iter()
                .flat_map(|v| v.to_le_bytes()).collect();
            litert_wgpu_write_buffer(device, buf_a, 0, a_bytes.as_ptr(), BYTES);
            litert_wgpu_write_buffer(device, buf_b, 0, b_bytes.as_ptr(), BYTES);

            let handles: [*mut WgpuBufferHandle; 3] = [buf_a, buf_b, buf_c];
            let bg = litert_wgpu_create_bind_group(device, pipeline, handles.as_ptr(), 3);
            assert!(!bg.is_null(), "bind group creation failed");

            // dispatch 128 / 64 = 2 workgroups
            litert_wgpu_dispatch(device, pipeline, bg, 2, 1, 1);

            let mut out_bytes = vec![0u8; BYTES as usize];
            litert_wgpu_read_buffer(device, buf_c, 0, out_bytes.as_mut_ptr(), BYTES);
            let out: Vec<f32> = out_bytes.chunks_exact(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect();

            for i in 0..N as usize {
                let expected = a_host[i] + b_host[i];
                assert!((out[i] - expected).abs() < 1e-5,
                    "mismatch at {}: got {}, expected {}", i, out[i], expected);
            }
            let _ = &mut a_host; let _ = &mut b_host;

            litert_wgpu_drop_bind_group(bg);
            litert_wgpu_drop_buffer(buf_a);
            litert_wgpu_drop_buffer(buf_b);
            litert_wgpu_drop_buffer(buf_c);
            litert_wgpu_drop_pipeline(pipeline);
            litert_wgpu_drop_device(device);
        }
    }
}
