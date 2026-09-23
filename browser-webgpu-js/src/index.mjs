// Public entry point. The `webgpu.mjs` module is intentionally not
// re-exported wholesale so future submodules (per-browser hacks,
// mocks, benchmarks) can be added without collision.
export { makeWebgpuImpls } from './webgpu.mjs'

// Capability probe consumed by the feature-creature browser-detector.
// Reports which WIT progressive layers of browser:webgpu are backed by
// working browser APIs on the current platform; the `shim-missing`
// tri-state arm is added on the guest side by cross-referencing the
// probe response against the bundled catalog.
export { probe } from './probe.mjs'
