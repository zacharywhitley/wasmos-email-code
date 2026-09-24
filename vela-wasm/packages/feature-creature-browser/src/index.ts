// @wasmos/feature-creature-browser — browser-side host for the
// feature-creature browser-capability detector.
//
// Boots the `browser-detector` wasm component (built from
// `crates/browser-detector-component` in the feature-creature repo,
// implementing the `browser-detector` world in
// `wit/engine.wit@feature-creature:engine@0.2.0`) on top of
// `@tegmentum/wasmos-browser`'s runtime-guest interpreter, providing
// the `browser-probe` import through a caller-supplied ProbeRegistry
// that dispatches to per-package `@tegmentum/browser-*-js` probe()
// functions.
//
// The wasm guest holds the catalog (54 browser:* WIT packages plus the
// subfeature taxonomy for progressive-layer surfaces like browser:webgpu)
// and iterates it, calling `browser-probe.probe(pkg)` once per entry;
// this package answers those calls. Packages the registry doesn't know
// about become `shim-missing`, distinct from `browser-missing` (loader
// has a shim but the browser lacks the underlying API) — that
// distinction is what lets a loader decide whether to refuse, stub, or
// degrade a component whose imports name that package.
//
// End-to-end usage:
//
//     import { detectBrowser, ProbeRegistry } from "@wasmos/feature-creature-browser";
//     import { probe as webgpuProbe } from "@tegmentum/browser-webgpu-js";
//
//     const registry = new ProbeRegistry()
//       .register("browser:webgpu@0.9.0", webgpuProbe);
//
//     const results = await detectBrowser({
//       componentBytes: await fetch("/browser-detector.component.wasm").then(r => r.arrayBuffer()),
//       runtimeGuestBytes: await fetch("/wasmcm_runtime_guest.wasm").then(r => r.arrayBuffer()),
//       registry,
//     });
//
//     for (const r of results) {
//       console.log(r.package_, r.state, r.subfeatures);
//     }

export { detectBrowser } from "./detect.js";
export type { DetectBrowserOptions, DetectionResult } from "./detect.js";

export {
  makeEnvironmentImpls,
  runDefaultEnvironmentProbes,
} from "./environment-probes.js";
export type { EnvironmentSnapshotBooleans } from "./environment-probes.js";

export {
  BUILTIN_PROBES,
  registerBuiltinProbes,
  runAsyncSubfeatureProbes,
  makeSubfeatureProbes,
} from "./builtin-probes.js";
export type { AsyncSubfeatureCache } from "./builtin-probes.js";

export { ProbeRegistry } from "./probe-registry.js";
export type {
  ProbeEnv,
  ProbeFn,
  ProbeResult,
  SubfeatureState,
} from "./probe-registry.js";

export { makeBrowserProbeImpls } from "./probe-import.js";
export type {
  CapabilityResult,
  CapabilityState,
  SubfeatureResult,
} from "./probe-import.js";
