// Public entry point. The `webgpu.mjs` module is intentionally not
// re-exported wholesale so future submodules (per-browser hacks,
// mocks, benchmarks) can be added without collision.
export { makeWebgpuImpls } from './webgpu.mjs'
