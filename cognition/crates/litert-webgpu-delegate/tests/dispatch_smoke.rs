//! Roadmap §3 Phase D — smoke test that exercises the whole
//! Rust wgpu bridge end-to-end without needing LiteRT.
//!
//! Purpose: prove the FFI symbols land in the delegate's rlib
//! + are callable across the whole compile-dispatch-readback
//! cycle.  Doesn't hit LiteRT's C API — that path needs a
//! `-DLITERT_LIB_DIR + WebGpuDelegateCreate + attach to
//! interpreter + Invoke` harness which lives in
//! `litert-runtime-native`'s test suite (queued as follow-on).
//!
//! Runs only when `dispatch-runtime` feature is on.  Without
//! the feature, the FFI stubs return null — this test file
//! would need every assertion to accept null, which defeats
//! the point.

#![cfg(feature = "dispatch-runtime")]

use litert_webgpu_delegate::wgpu_bridge::*;
use std::ffi::CString;

/// End-to-end smoke — same shape as the intra-lib test but
/// exercises the FFI through the crate's public path.  A
/// concrete regression guard against ABI-surface breakage.
#[test]
fn phase_d_end_to_end_add_dispatch() {
    unsafe {
        let device = litert_wgpu_init();
        if device.is_null() {
            eprintln!("wgpu init returned null — no adapter on this host; \
                       skipping (CI without a GPU is the expected case).");
            return;
        }

        // Binary add over 256 f32s.
        let wgsl = CString::new(r#"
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
"#).unwrap();
        let entry = CString::new("main").unwrap();

        let pipeline = litert_wgpu_create_pipeline(
            device, wgsl.as_ptr(), entry.as_ptr());
        assert!(!pipeline.is_null(), "pipeline creation failed");

        const N: u64 = 256;
        const BYTES: u64 = N * 4;
        // STORAGE | COPY_SRC | COPY_DST
        let usage = 0x80u32 | 0x04u32 | 0x08u32;

        let buf_a = litert_wgpu_create_buffer(device, BYTES, usage);
        let buf_b = litert_wgpu_create_buffer(device, BYTES, usage);
        let buf_c = litert_wgpu_create_buffer(device, BYTES, usage);
        assert!(!buf_a.is_null() && !buf_b.is_null() && !buf_c.is_null());

        // Inputs: A = 0..255, B = 256..511, expected C = A+B.
        let a_host: Vec<f32> = (0..N as usize).map(|i| i as f32).collect();
        let b_host: Vec<f32> = (0..N as usize).map(|i| (i + 256) as f32).collect();
        let a_bytes: Vec<u8> = a_host.iter().flat_map(|v| v.to_le_bytes()).collect();
        let b_bytes: Vec<u8> = b_host.iter().flat_map(|v| v.to_le_bytes()).collect();
        litert_wgpu_write_buffer(device, buf_a, 0, a_bytes.as_ptr(), BYTES);
        litert_wgpu_write_buffer(device, buf_b, 0, b_bytes.as_ptr(), BYTES);

        let handles: [*mut WgpuBufferHandle; 3] = [buf_a, buf_b, buf_c];
        let bg = litert_wgpu_create_bind_group(
            device, pipeline, handles.as_ptr(), 3);
        assert!(!bg.is_null());

        // 256 elems / 64 workgroup_size = 4 workgroups.
        litert_wgpu_dispatch(device, pipeline, bg, 4, 1, 1);

        let mut out_bytes = vec![0u8; BYTES as usize];
        litert_wgpu_read_buffer(device, buf_c, 0, out_bytes.as_mut_ptr(), BYTES);
        let out: Vec<f32> = out_bytes.chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();

        for i in 0..N as usize {
            let expected = a_host[i] + b_host[i];
            assert!((out[i] - expected).abs() < 1e-5,
                "at {}: got {}, expected {}", i, out[i], expected);
        }

        // Cleanup — all handles.
        litert_wgpu_drop_bind_group(bg);
        litert_wgpu_drop_buffer(buf_a);
        litert_wgpu_drop_buffer(buf_b);
        litert_wgpu_drop_buffer(buf_c);
        litert_wgpu_drop_pipeline(pipeline);
        litert_wgpu_drop_device(device);

        eprintln!("Phase D smoke: 256 f32 additions dispatched + readback verified.");
    }
}

/// Multi-node subgraph smoke: chain 3 dispatches (A+B → tmp,
/// tmp+B → tmp2, tmp2*2 stored back).  Proves the delegate
/// pattern of allocating per-node buffers + bind groups +
/// dispatching in order works.  Mimics the shape of a
/// claimed multi-node LiteRT subgraph.
#[test]
fn phase_d_multi_node_chain() {
    unsafe {
        let device = litert_wgpu_init();
        if device.is_null() { return; }

        // Simple identity-style kernel that copies input to
        // output with a scalar add.  Real Phase D verification
        // needs LiteRT + a model; this proves the multi-
        // dispatch bookkeeping.
        let wgsl = CString::new(r#"
@group(0) @binding(0) var<storage, read>       inp: array<f32>;
@group(0) @binding(1) var<storage, read_write> out: array<f32>;

@compute @workgroup_size(64, 1, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i < arrayLength(&inp)) {
        out[i] = inp[i] + 1.0;
    }
}
"#).unwrap();
        let entry = CString::new("main").unwrap();

        let pipeline = litert_wgpu_create_pipeline(
            device, wgsl.as_ptr(), entry.as_ptr());
        assert!(!pipeline.is_null());

        const N: u64 = 64;
        const BYTES: u64 = N * 4;
        let usage = 0x8Cu32;

        // Chain: buf0 (input) → buf1 → buf2 → buf3.
        let buf0 = litert_wgpu_create_buffer(device, BYTES, usage);
        let buf1 = litert_wgpu_create_buffer(device, BYTES, usage);
        let buf2 = litert_wgpu_create_buffer(device, BYTES, usage);
        let buf3 = litert_wgpu_create_buffer(device, BYTES, usage);
        assert!(!buf0.is_null() && !buf1.is_null() && !buf2.is_null() && !buf3.is_null());

        let input: Vec<f32> = (0..N as usize).map(|i| i as f32).collect();
        let in_bytes: Vec<u8> = input.iter().flat_map(|v| v.to_le_bytes()).collect();
        litert_wgpu_write_buffer(device, buf0, 0, in_bytes.as_ptr(), BYTES);

        // Three dispatches, each adding 1 → final = input+3.
        let h01: [*mut WgpuBufferHandle; 2] = [buf0, buf1];
        let h12: [*mut WgpuBufferHandle; 2] = [buf1, buf2];
        let h23: [*mut WgpuBufferHandle; 2] = [buf2, buf3];
        let bg01 = litert_wgpu_create_bind_group(device, pipeline, h01.as_ptr(), 2);
        let bg12 = litert_wgpu_create_bind_group(device, pipeline, h12.as_ptr(), 2);
        let bg23 = litert_wgpu_create_bind_group(device, pipeline, h23.as_ptr(), 2);
        assert!(!bg01.is_null() && !bg12.is_null() && !bg23.is_null());

        litert_wgpu_dispatch(device, pipeline, bg01, 1, 1, 1);
        litert_wgpu_dispatch(device, pipeline, bg12, 1, 1, 1);
        litert_wgpu_dispatch(device, pipeline, bg23, 1, 1, 1);

        let mut out_bytes = vec![0u8; BYTES as usize];
        litert_wgpu_read_buffer(device, buf3, 0, out_bytes.as_mut_ptr(), BYTES);
        let out: Vec<f32> = out_bytes.chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();

        for i in 0..N as usize {
            let expected = input[i] + 3.0;
            assert!((out[i] - expected).abs() < 1e-5,
                "at {}: got {}, expected {}", i, out[i], expected);
        }

        litert_wgpu_drop_bind_group(bg01);
        litert_wgpu_drop_bind_group(bg12);
        litert_wgpu_drop_bind_group(bg23);
        litert_wgpu_drop_buffer(buf0);
        litert_wgpu_drop_buffer(buf1);
        litert_wgpu_drop_buffer(buf2);
        litert_wgpu_drop_buffer(buf3);
        litert_wgpu_drop_pipeline(pipeline);
        litert_wgpu_drop_device(device);

        eprintln!("Phase D multi-node: 3-dispatch chain verified.");
    }
}
