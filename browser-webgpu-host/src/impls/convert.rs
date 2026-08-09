//! WIT ↔ wgpu type-mapping helpers. Every conversion pattern
//! shared across the resource impls lands here so `gpu.rs`,
//! `resources.rs`, and their peers stay focused on control flow.
//!
//! Directional naming: `to_wgpu_*` lowers WIT → wgpu; `to_wit_*`
//! lifts wgpu → WIT. Failing conversions return a `GpuError`
//! (usually the `validation` arm) so callers can bubble them into
//! the WIT `result<_, gpu-error>` envelope.

use crate::bindings::browser::webgpu::gpu as wit;

// ---- Flag decoders ----------------------------------------------------

/// WIT `buffer-usage` → `wgpu::BufferUsages`. Per the WIT declaration
/// order, bit positions are: map-read=1<<0, map-write=1<<1, copy-src=1<<2,
/// copy-dst=1<<3, index=1<<4, vertex=1<<5, uniform=1<<6, storage=1<<7,
/// indirect=1<<8, query-resolve=1<<9.
pub fn to_wgpu_buffer_usage(u: wit::BufferUsage) -> wgpu::BufferUsages {
    let mut out = wgpu::BufferUsages::empty();
    if u.contains(wit::BufferUsage::MAP_READ) {
        out |= wgpu::BufferUsages::MAP_READ;
    }
    if u.contains(wit::BufferUsage::MAP_WRITE) {
        out |= wgpu::BufferUsages::MAP_WRITE;
    }
    if u.contains(wit::BufferUsage::COPY_SRC) {
        out |= wgpu::BufferUsages::COPY_SRC;
    }
    if u.contains(wit::BufferUsage::COPY_DST) {
        out |= wgpu::BufferUsages::COPY_DST;
    }
    if u.contains(wit::BufferUsage::INDEX) {
        out |= wgpu::BufferUsages::INDEX;
    }
    if u.contains(wit::BufferUsage::VERTEX) {
        out |= wgpu::BufferUsages::VERTEX;
    }
    if u.contains(wit::BufferUsage::UNIFORM) {
        out |= wgpu::BufferUsages::UNIFORM;
    }
    if u.contains(wit::BufferUsage::STORAGE) {
        out |= wgpu::BufferUsages::STORAGE;
    }
    if u.contains(wit::BufferUsage::INDIRECT) {
        out |= wgpu::BufferUsages::INDIRECT;
    }
    if u.contains(wit::BufferUsage::QUERY_RESOLVE) {
        out |= wgpu::BufferUsages::QUERY_RESOLVE;
    }
    out
}

/// `wgpu::BufferUsages` → WIT `buffer-usage`. Used by `buffer.usage()`.
pub fn to_wit_buffer_usage(u: wgpu::BufferUsages) -> wit::BufferUsage {
    let mut out = wit::BufferUsage::empty();
    if u.contains(wgpu::BufferUsages::MAP_READ) {
        out |= wit::BufferUsage::MAP_READ;
    }
    if u.contains(wgpu::BufferUsages::MAP_WRITE) {
        out |= wit::BufferUsage::MAP_WRITE;
    }
    if u.contains(wgpu::BufferUsages::COPY_SRC) {
        out |= wit::BufferUsage::COPY_SRC;
    }
    if u.contains(wgpu::BufferUsages::COPY_DST) {
        out |= wit::BufferUsage::COPY_DST;
    }
    if u.contains(wgpu::BufferUsages::INDEX) {
        out |= wit::BufferUsage::INDEX;
    }
    if u.contains(wgpu::BufferUsages::VERTEX) {
        out |= wit::BufferUsage::VERTEX;
    }
    if u.contains(wgpu::BufferUsages::UNIFORM) {
        out |= wit::BufferUsage::UNIFORM;
    }
    if u.contains(wgpu::BufferUsages::STORAGE) {
        out |= wit::BufferUsage::STORAGE;
    }
    if u.contains(wgpu::BufferUsages::INDIRECT) {
        out |= wit::BufferUsage::INDIRECT;
    }
    if u.contains(wgpu::BufferUsages::QUERY_RESOLVE) {
        out |= wit::BufferUsage::QUERY_RESOLVE;
    }
    out
}

pub fn to_wgpu_map_mode(m: wit::MapMode) -> wgpu::MapMode {
    // WebGPU spec forbids READ | WRITE in the same call; the WIT flags
    // shape can carry both bits, but wgpu's MapMode is an enum with two
    // arms. Prefer READ if set (read is the compute-readback path);
    // otherwise WRITE.
    if m.contains(wit::MapMode::READ) {
        wgpu::MapMode::Read
    } else {
        wgpu::MapMode::Write
    }
}

pub fn to_wgpu_shader_stages(s: wit::ShaderStage) -> wgpu::ShaderStages {
    let mut out = wgpu::ShaderStages::empty();
    if s.contains(wit::ShaderStage::VERTEX) {
        out |= wgpu::ShaderStages::VERTEX;
    }
    if s.contains(wit::ShaderStage::FRAGMENT) {
        out |= wgpu::ShaderStages::FRAGMENT;
    }
    if s.contains(wit::ShaderStage::COMPUTE) {
        out |= wgpu::ShaderStages::COMPUTE;
    }
    out
}

// ---- Enum mappings ----------------------------------------------------

pub fn to_wgpu_buffer_binding_type(t: wit::BufferBindingType) -> wgpu::BufferBindingType {
    match t {
        wit::BufferBindingType::Uniform => wgpu::BufferBindingType::Uniform,
        wit::BufferBindingType::Storage => wgpu::BufferBindingType::Storage { read_only: false },
        wit::BufferBindingType::ReadOnlyStorage => {
            wgpu::BufferBindingType::Storage { read_only: true }
        }
    }
}

// ---- Error mappings ---------------------------------------------------

/// Convert a `wgpu::RequestDeviceError` into the WIT `gpu-error`
/// envelope. wgpu's error is opaque so we fold it into `other(...)`.
pub fn request_device_err(e: wgpu::RequestDeviceError) -> wit::GpuError {
    wit::GpuError::Other(format!("request_device: {e}"))
}

/// Non-zero-sized helper: format any error into `gpu-error::validation`.
pub fn validation<E: std::fmt::Display>(msg: &str, e: E) -> wit::GpuError {
    wit::GpuError::Validation(format!("{msg}: {e}"))
}

/// Non-zero-sized helper: format any error into `gpu-error::other`.
pub fn other<E: std::fmt::Display>(msg: &str, e: E) -> wit::GpuError {
    wit::GpuError::Other(format!("{msg}: {e}"))
}
