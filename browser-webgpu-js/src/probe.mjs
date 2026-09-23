// SPDX-License-Identifier: Apache-2.0
//
// Capability probe for browser:webgpu — the feature-creature side of this
// package. Reports, per the WIT progressive-layer taxonomy in
// `wit/deps/browser-webgpu/webgpu.wit` and the sibling
// `browser-subfeatures.toml` in `tegmentum/feature-creature`, whether the
// current browser exposes the underlying WebGPU API surface each layer
// needs. The `shim-missing` tri-state arm is synthesised on the
// feature-creature guest side by cross-referencing this response against
// the guest's bundled catalog — probes here never emit it.
//
// Env injection matches `makeWebgpuImpls`: pass `{ navigator }` so the
// probe composes inside workers, SSR harnesses, and mocks.

/**
 * Probe browser:webgpu capability on the current platform.
 *
 * @param {{ navigator?: Navigator }} env - injected globals
 * @returns {{
 *   state: 'available' | 'browser-missing',
 *   subfeatures?: Record<string, 'available' | 'browser-missing'>
 * }}
 */
export function probe(env = {}) {
  const nav = env.navigator ?? (typeof navigator !== 'undefined' ? navigator : undefined)
  const gpu = nav?.gpu

  if (!gpu || typeof gpu.requestAdapter !== 'function') {
    // Browser lacks the underlying API — every progressive layer of the
    // WIT is unreachable, so report each as browser-missing rather than
    // letting the guest synthesise them as shim-missing. The shim
    // itself covers these layers; what's absent is the API they wrap.
    return {
      state: 'browser-missing',
      subfeatures: {
        triangle: 'browser-missing',
        buffers: 'browser-missing',
        'bind-groups': 'browser-missing',
        'vertex-index': 'browser-missing',
        'textures-samplers': 'browser-missing',
        'depth-stencil-blend': 'browser-missing',
        'compute-bundles': 'browser-missing',
        polish: 'browser-missing',
        introspection: 'browser-missing',
      },
    }
  }

  // Everything WebGPU-related that has shipped in any browser to date came
  // in a handful of spec-aligned bundles. The subfeature slugs below match
  // the WIT-docstring progressive layers.
  const hasRenderBundleEncoder = typeof globalThis.GPURenderBundleEncoder !== 'undefined'
  const AdapterProto =
    typeof globalThis.GPUAdapter !== 'undefined' ? globalThis.GPUAdapter.prototype : null
  const DeviceProto =
    typeof globalThis.GPUDevice !== 'undefined' ? globalThis.GPUDevice.prototype : null
  const QueueProto =
    typeof globalThis.GPUQueue !== 'undefined' ? globalThis.GPUQueue.prototype : null

  // v0.8 polish batch: `adapter.info` getter (spec-side, distinct from the
  // deprecated `requestAdapterInfo()` fallback) plus `queue.onSubmittedWorkDone`.
  const hasPolish =
    !!AdapterProto &&
    Object.getOwnPropertyDescriptor(AdapterProto, 'info') !== undefined &&
    !!QueueProto &&
    typeof QueueProto.onSubmittedWorkDone === 'function'

  // v0.9 introspection batch: adapter.getInfo() / getFeatures() / getLimits(),
  // plus device.getLimits() returning the full 32-field record.
  const hasIntrospection =
    !!AdapterProto &&
    typeof AdapterProto.getInfo === 'function' &&
    typeof AdapterProto.getFeatures === 'function' &&
    typeof AdapterProto.getLimits === 'function' &&
    !!DeviceProto &&
    typeof DeviceProto.getLimits === 'function'

  // v0.1 – v0.6 shipped together in every browser that shipped WebGPU at
  // all. v0.7's compute pipelines are also universal (they were in the
  // origin trial); render bundles are the differentiator.
  const availableIfGpu = 'available'
  const state = (cond) => (cond ? 'available' : 'browser-missing')

  return {
    state: 'available',
    subfeatures: {
      triangle: availableIfGpu,
      buffers: availableIfGpu,
      'bind-groups': availableIfGpu,
      'vertex-index': availableIfGpu,
      'textures-samplers': availableIfGpu,
      'depth-stencil-blend': availableIfGpu,
      'compute-bundles': state(hasRenderBundleEncoder),
      polish: state(hasPolish),
      introspection: state(hasIntrospection),
    },
  }
}
