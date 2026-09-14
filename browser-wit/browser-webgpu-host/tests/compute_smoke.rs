//! Compute-path smoke test. Exercises the same wgpu API surface the
//! browser-webgpu-host M18.5 tier-1 impls call into, end-to-end:
//! `Instance → Adapter → Device → ShaderModule → BindGroupLayout →
//! Buffer → BindGroup → ComputePipeline → CommandEncoder → ComputePass
//! → submit → map-async → readback`.
//!
//! This is a **host-side** integration test, not a wasm-component test
//! (those land in M18.9 against cognition's regression corpus). Its
//! purpose is to fail loudly if the wgpu API drifts under us or if
//! any tier-1 code path is broken at the wgpu boundary.
//!
//! Skipped when no GPU adapter is available (headless CI). Prints the
//! adapter picked so failures are easier to triage.

use std::sync::mpsc;

fn have_adapter(instance: &wgpu::Instance) -> Option<wgpu::Adapter> {
    let opts = wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None,
    };
    pollster::block_on(instance.request_adapter(&opts)).ok()
}

#[test]
fn compute_doubles_all_elements() {
    // Trivial compute kernel: read 8 u32s from a storage buffer, double
    // each, write back. Uses the same wgpu shapes as the host impls.
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
    let Some(adapter) = have_adapter(&instance) else {
        eprintln!("compute_smoke: no wgpu adapter available — skipping");
        return;
    };
    let info = adapter.get_info();
    eprintln!(
        "compute_smoke: adapter={} backend={:?} vendor={:#x}",
        info.name, info.backend, info.vendor
    );

    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("compute_smoke device"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::default(),
        memory_hints: wgpu::MemoryHints::default(),
        trace: wgpu::Trace::Off,
    }))
    .expect("request_device");

    const WGSL: &str = r#"
@group(0) @binding(0) var<storage, read_write> data : array<u32>;

@compute @workgroup_size(8)
fn main(@builtin(global_invocation_id) gid : vec3<u32>) {
    let i = gid.x;
    if (i < arrayLength(&data)) {
        data[i] = data[i] * 2u;
    }
}
"#;

    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("double kernel"),
        source: wgpu::ShaderSource::Wgsl(WGSL.into()),
    });

    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("bgl"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    });

    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("pl"),
        bind_group_layouts: &[&bgl],
        push_constant_ranges: &[],
    });

    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("double"),
        layout: Some(&pipeline_layout),
        module: &module,
        entry_point: Some("main"),
        compilation_options: wgpu::PipelineCompilationOptions::default(),
        cache: None,
    });

    let input: Vec<u32> = (1..=8).collect();
    let bytes = bytemuck::cast_slice(&input);
    let storage = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("storage"),
        size: bytes.len() as u64,
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_SRC
            | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&storage, 0, bytes);

    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: bytes.len() as u64,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("bg"),
        layout: &bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &storage,
                offset: 0,
                size: None,
            }),
        }],
    });

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("enc"),
    });
    {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("pass"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&storage, 0, &readback, 0, Some(bytes.len() as u64));
    queue.submit(std::iter::once(encoder.finish()));

    // Map + block for readback via the same channel + poll pattern the
    // host's `buffer.map_async` uses.
    let (tx, rx) = mpsc::channel();
    readback.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    let _ = instance.poll_all(true);
    rx.recv().expect("map channel").expect("map ok");

    let view = readback.slice(..).get_mapped_range();
    let out: Vec<u32> = bytemuck::cast_slice(&view).to_vec();
    drop(view);
    readback.unmap();

    let expected: Vec<u32> = input.iter().map(|x| x * 2).collect();
    assert_eq!(out, expected, "compute doubled result mismatch");
}
