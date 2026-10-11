//! Phase B smoke test — verify the CPU-side trace collector
//! wires through an actual dispatch + flush without panics.
//!
//! Runs only under `dispatch-runtime`.  Sets
//! `LITERT_WGPU_TRACE=1` in-process before the very first
//! call to any trace API, so the OnceLock caches "enabled"
//! for the rest of the test binary.
//!
//! Assertions are shape-only: dispatch + trace flush must
//! not panic and must not return errors.  Actual `BENCH:`
//! output goes to stderr; the developer visually inspects
//! it via `cargo test -- --nocapture`.

#![cfg(feature = "dispatch-runtime")]

use std::ffi::CString;

use litert_webgpu_delegate::wgpu_bridge::{
    litert_wgpu_create_bind_group, litert_wgpu_create_buffer,
    litert_wgpu_create_pipeline, litert_wgpu_dispatch, litert_wgpu_drop_bind_group,
    litert_wgpu_drop_buffer, litert_wgpu_drop_device, litert_wgpu_drop_pipeline,
    litert_wgpu_init, litert_wgpu_write_buffer,
};
use litert_webgpu_delegate::trace;

const ADD_WGSL: &str = "\
@group(0) @binding(0) var<storage, read>       a:   array<f32>;
@group(0) @binding(1) var<storage, read>       b:   array<f32>;
@group(0) @binding(2) var<storage, read_write> o:   array<f32>;
@compute @workgroup_size(64, 1, 1)
fn main_function(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i < arrayLength(&o)) { o[i] = a[i] + b[i]; }
}
";

#[test]
fn trace_records_and_flushes_around_a_real_dispatch() {
    // Enable before any trace API call — the OnceLock in
    // trace::is_enabled reads the env once and caches.
    // The test binary owns the env for its lifetime.
    std::env::set_var("LITERT_WGPU_TRACE", "1");
    assert!(trace::is_enabled(), "LITERT_WGPU_TRACE=1 must enable");

    unsafe {
        let device = litert_wgpu_init();
        if device.is_null() {
            eprintln!("SKIP: no wgpu adapter available");
            return;
        }

        let wgsl = CString::new(ADD_WGSL).unwrap();
        let entry = CString::new("main_function").unwrap();
        let pipeline = litert_wgpu_create_pipeline(device, wgsl.as_ptr(), entry.as_ptr());
        assert!(!pipeline.is_null());

        // Two 64-element f32 inputs + one 64-element output.
        // STORAGE | COPY_SRC | COPY_DST = 0x80 | 0x04 | 0x08 = 0x8C.
        let bytes = (64 * 4) as u64;
        let usage: u32 = 0x8C;
        let a = litert_wgpu_create_buffer(device, bytes, usage);
        let b = litert_wgpu_create_buffer(device, bytes, usage);
        let o = litert_wgpu_create_buffer(device, bytes, usage);
        assert!(!a.is_null() && !b.is_null() && !o.is_null());

        // Fill inputs with 1.0s and 2.0s so o[] = 3.0.
        let ones: Vec<f32> = vec![1.0; 64];
        let twos: Vec<f32> = vec![2.0; 64];
        litert_wgpu_write_buffer(device, a, 0, ones.as_ptr() as *const u8, bytes);
        litert_wgpu_write_buffer(device, b, 0, twos.as_ptr() as *const u8, bytes);

        let bufs: [*mut _; 3] = [a, b, o];
        let bg = litert_wgpu_create_bind_group(
            device,
            pipeline,
            bufs.as_ptr() as *const _,
            3,
        );
        assert!(!bg.is_null());

        // Run a few dispatches so the trace has count > 1.
        for _ in 0..3 {
            litert_wgpu_dispatch(device, pipeline, bg, 1, 1, 1);
        }

        // Flush the trace — BENCH: lines go to stderr.  A
        // successful call is the assertion; no panic + no
        // return-code contract to check.
        trace::flush();

        litert_wgpu_drop_bind_group(bg);
        litert_wgpu_drop_buffer(a);
        litert_wgpu_drop_buffer(b);
        litert_wgpu_drop_buffer(o);
        litert_wgpu_drop_pipeline(pipeline);
        litert_wgpu_drop_device(device);
    }
}
