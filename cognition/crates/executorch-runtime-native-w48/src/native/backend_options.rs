//! Delegate → backend-options mapping.
//!
//! Translates the WIT `delegate` enum into an ExecuTorch
//! `LoadBackendOptionsMap` used at `Module::load` time.

use executorch::backend_options::{BackendOption, LoadBackendOptionsMap};

use super::runtime;

/// Translate the WIT `delegate` enum into a
/// `LoadBackendOptionsMap`. The map is passed to `Module::load`
/// as backend-load-time options. Important nuance: the map only
/// CONFIGURES backends that were already partitioned into the
/// `.pte` at export time — it does not enable a backend that
/// wasn't compiled in.
///
/// Backend ID strings verified 2026-09-27 against
/// pytorch/executorch @ `d6739303`:
/// * XNNPACK: `"XnnpackBackend"` —
///   `backends/xnnpack/runtime/XNNPACKBackend.h`.
/// * CoreML: `"CoreMLBackend"` —
///   `backends/apple/coreml/runtime/delegate/ETCoreMLStrings.mm`
///   (`delegateIdentifier` = `@"CoreMLBackend"`).
/// * Vulkan: `"VulkanBackend"` —
///   `backends/vulkan/runtime/VulkanBackend.cpp`.
/// * MPS: `"MPSBackend"` —
///   `backends/apple/mps/runtime/MPSBackend.mm`.
/// * Metal: `"MetalBackend"` —
///   `backends/apple/metal/runtime/metal_backend.cpp`.
///
/// Note: ExecuTorch's WebGPU backend
/// (`backends/webgpu/runtime/WebGPUBackend.cpp`) registers
/// itself under the `"VulkanBackend"` name — the two share one
/// registered ID and dispatch on availability.
///
/// Returns `None` if the caller passed no delegate or picked
/// `gpu-auto` / `cpu` (both of which we currently express by
/// letting the .pte's partitioning speak for itself — see the
/// per-arm comments below).
pub fn build_backend_options(
    delegate: Option<runtime::Delegate>,
) -> Result<Option<LoadBackendOptionsMap<'static>>, runtime::RuntimeError> {
    let Some(d) = delegate else {
        return Ok(None);
    };

    let backend_id: &str = match d {
        runtime::Delegate::Xnnpack => "XnnpackBackend",
        runtime::Delegate::Coreml => "CoreMLBackend",
        runtime::Delegate::Metal => "MetalBackend",
        runtime::Delegate::Mps => "MPSBackend",
        runtime::Delegate::Vulkan => "VulkanBackend",
        runtime::Delegate::GpuAuto => {
            // "any available GPU delegate." The .pte's partitioning
            // decides which one actually runs. No backend ID to
            // key an options map against.
            return Ok(None);
        }
        runtime::Delegate::Cpu => {
            // Force CPU. If the .pte was partitioned onto a GPU
            // backend that can't be replaced by portable kernels,
            // load will succeed but execute will surface the
            // failure via `execution-failed` (per WIT docstring).
            // No backend options to set at load time.
            return Ok(None);
        }
    };

    let mut map = LoadBackendOptionsMap::<'static>::new();
    // Empty options list — we're not overriding num_threads /
    // profiling / precision. Merely naming the backend is enough
    // to opt into the map's presence, which some backends read as
    // a "you're preferred" hint even without KV entries.
    //
    // `set_options` requires `&'a [BackendOption]` where 'a is the
    // map's lifetime; a `'static` empty array satisfies both.
    static EMPTY_OPTS: [BackendOption; 0] = [];
    map.set_options(backend_id, &EMPTY_OPTS).map_err(|e| {
        runtime::RuntimeError::InternalError(format!(
            "constructing backend-options for {backend_id}: {e:?}"
        ))
    })?;
    Ok(Some(map))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn single_entry(delegate: runtime::Delegate) -> (String, usize) {
        let map = build_backend_options(Some(delegate))
            .expect("build_backend_options must not fail on any documented delegate arm")
            .expect("delegate arm expected to produce Some(map)");
        assert_eq!(
            map.len(),
            1,
            "each delegate arm keys exactly one backend entry"
        );
        let (id, opts) = map.get(0).expect("single entry must be retrievable");
        assert!(
            opts.is_empty(),
            "empty options list is the documented shape — the arms opt into presence, not KV overrides"
        );
        (id.to_owned(), opts.len())
    }

    #[test]
    fn none_delegate_yields_none() {
        let out = build_backend_options(None).expect("None arm never errors");
        assert!(
            out.is_none(),
            "None delegate must map to None (let the .pte's partitioning speak for itself)"
        );
    }

    #[test]
    fn cpu_delegate_yields_none() {
        let out =
            build_backend_options(Some(runtime::Delegate::Cpu)).expect("Cpu arm never errors");
        assert!(
            out.is_none(),
            "Cpu is expressed as 'no backend-options map' — see backend_options.rs arm comment"
        );
    }

    #[test]
    fn gpu_auto_delegate_yields_none() {
        let out = build_backend_options(Some(runtime::Delegate::GpuAuto))
            .expect("GpuAuto arm never errors");
        assert!(
            out.is_none(),
            "GpuAuto has no backend ID to key against — expressed as None"
        );
    }

    #[test]
    fn xnnpack_maps_to_xnnpack_backend() {
        let (id, _) = single_entry(runtime::Delegate::Xnnpack);
        assert_eq!(id, "XnnpackBackend");
    }

    #[test]
    fn coreml_maps_to_coreml_backend() {
        let (id, _) = single_entry(runtime::Delegate::Coreml);
        assert_eq!(id, "CoreMLBackend");
    }

    #[test]
    fn metal_maps_to_metal_backend() {
        let (id, _) = single_entry(runtime::Delegate::Metal);
        assert_eq!(id, "MetalBackend");
    }

    #[test]
    fn mps_maps_to_mps_backend() {
        let (id, _) = single_entry(runtime::Delegate::Mps);
        assert_eq!(id, "MPSBackend");
    }

    #[test]
    fn vulkan_maps_to_vulkan_backend() {
        let (id, _) = single_entry(runtime::Delegate::Vulkan);
        assert_eq!(id, "VulkanBackend");
    }

    #[test]
    fn every_configured_arm_uses_a_distinct_backend_id() {
        // Guard against a copy-paste regression that maps two
        // arms to the same string — silently identical mappings
        // would be a real defect the compiler cannot catch.
        let arms = [
            runtime::Delegate::Xnnpack,
            runtime::Delegate::Coreml,
            runtime::Delegate::Metal,
            runtime::Delegate::Mps,
            runtime::Delegate::Vulkan,
        ];
        let mut ids: Vec<String> = arms
            .into_iter()
            .map(|d| single_entry(d).0)
            .collect();
        let n_before = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(
            ids.len(),
            n_before,
            "each configured delegate arm must key a distinct backend id (found dupes: {ids:?})"
        );
    }
}
