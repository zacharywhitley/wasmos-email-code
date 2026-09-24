// Boot the browser-detector wasm component and run one detection pass.
//
// Flow:
//   1. Pre-compute the six environment probes (SharedArrayBuffer, JSPI,
//      JS String Builtins, streaming compilation, BigInt-i64, SAB-
//      transferable). Some are inherently async — the WIT declares them
//      as sync bool-returning funcs, so we cache the results before boot
//      and expose sync wrappers to the wasm imports.
//   2. Fresh-boot the wasm-cm runtime-guest interpreter from bytes the
//      caller supplies (@tegmentum/wasmos-browser's `wasmcm_runtime_guest.wasm`
//      is the canonical asset). The runtime-guest is what actually parses
//      + instantiates component-model wasm inside the page.
//   3. Register both host-provider bags on the runtime-guest driver: the
//      browser-probe bridge (dispatching to the ProbeRegistry) and the
//      environment bag (reading from the pre-computed cache).
//   4. Boot the browser-detector component ON TOP of the runtime-guest
//      bundle (reusing the interpreter — cheaper than re-booting).
//   5. Call `detectBrowser()` + `detectEnvironment()` on the typed export
//      surface and return both.

import {
  bootComponentGuest,
  bootRuntimeGuest,
  type RuntimeGuestBoot,
} from "@tegmentum/wasmos-browser";

import {
  bindRuntimeGuest,
  registerHostProviders,
} from "./generated/browser-detector.runtime-guest.mjs";
import type {
  CapabilityResult,
  EnvironmentSnapshot,
} from "./generated/browser-detector.runtime-guest.mjs";

import { makeBrowserProbeImpls } from "./probe-import.js";
import type { ProbeEnv, ProbeRegistry } from "./probe-registry.js";
import {
  makeEnvironmentImpls,
  runDefaultEnvironmentProbes,
  type EnvironmentSnapshotBooleans,
} from "./environment-probes.js";

/**
 * Interface names declared by the `browser-detector` world in
 * `feature-creature:engine@0.2.0`. Kept as constants so a WIT version
 * bump fails loudly here rather than silently in generated-binding
 * lookups at runtime.
 */
const BROWSER_PROBE_INTERFACE =
  "feature-creature:engine/browser-probe@0.2.0";
const BROWSER_REPORT_INTERFACE =
  "feature-creature:engine/browser-report@0.2.0";
const ENVIRONMENT_INTERFACE = "feature-creature:engine/environment@0.2.0";

export interface DetectBrowserOptions {
  /** The `browser-detector` wasm component (encoded, not a raw core module). */
  componentBytes: Uint8Array | ArrayBuffer;
  /**
   * The wasm-cm runtime-guest interpreter bytes. Ship this from
   * `@tegmentum/wasmos-browser/runtime-guest/wasmcm_runtime_guest.wasm`
   * or a precompiled module of the same.
   */
  runtimeGuestBytes: Uint8Array | ArrayBuffer | WebAssembly.Module;
  /** Probe registry keyed by browser:* WIT package identifier. */
  registry: ProbeRegistry;
  /**
   * Injected globals for every probe. Defaults to `{ navigator, document }`
   * from the ambient scope — sufficient for a normal browser page but
   * insufficient for workers / SSR, where the caller must inject the
   * relevant substitutes.
   */
  env?: ProbeEnv;
  /**
   * Pre-computed environment snapshot to feed into the WIT `environment`
   * import. If omitted, `runDefaultEnvironmentProbes(globalThis)` is
   * invoked before the wasm boot. Supply an explicit value when the
   * caller wants to inject a mock or share a cache across runs.
   */
  environment?: EnvironmentSnapshotBooleans;
}

/**
 * Combined result of one detection pass. `browser` is the tri-state
 * list mirroring the guest-side catalog; `environment` is the packed
 * six-field snapshot the guest returns via `detect-environment`.
 */
export interface DetectionResult {
  browser: CapabilityResult[];
  environment: EnvironmentSnapshot;
}

/**
 * Run one browser-detection pass and return the report. Report order
 * mirrors the guest-side catalog (alphabetical by package name), so a
 * diff between two runs on the same guest wasm is stable.
 */
export async function detectBrowser(
  options: DetectBrowserOptions,
): Promise<DetectionResult> {
  const {
    componentBytes,
    runtimeGuestBytes,
    registry,
    env = defaultEnv(),
  } = options;

  // The WIT declares each environment probe as a sync bool-returning
  // func, but the actual JS implementations for SAB-transferable, BigInt
  // integration, JSPI, and js-string-builtins are inherently async
  // (MessageChannel round-trip, live wasm instantiate). Pre-compute
  // before boot and hand sync wrappers to the wasm import bag.
  const environmentCache =
    options.environment ?? (await runDefaultEnvironmentProbes());

  // JSPI-off: every WIT import here is a plain sync func returning a
  // record or boolean. Forcing the sync driver keeps the type surface
  // narrow — `registerHostProviders` / `bindRuntimeGuest` are typed
  // against `RuntimeGuestDriver`, not the JSPI-widened union.
  const runtimeBoot: RuntimeGuestBoot = await bootRuntimeGuest(
    runtimeGuestBytes,
    { jspi: false },
  );

  // Every async probe registered with `registry` is pre-computed here
  // in parallel with the environment cache — by the time the wasm boots
  // both bags answer synchronously.
  const browserProbeBag = await makeBrowserProbeImpls(registry, env);
  const impls = {
    [BROWSER_PROBE_INTERFACE]: browserProbeBag,
    [ENVIRONMENT_INTERFACE]: makeEnvironmentImpls(environmentCache),
  };
  const providerHandles = registerHostProviders(runtimeBoot.driver, impls);
  const imports = Object.entries(providerHandles).map(
    ([interfaceName, providerHandle]) => ({ interfaceName, providerHandle }),
  );

  const componentBoot = await bootComponentGuest(componentBytes, {
    runtimeGuest: runtimeBoot,
    imports,
    jspi: false,
  });

  const exportsBag = bindRuntimeGuest(
    componentBoot.driver,
    componentBoot.instanceHandle,
  );
  const bag = exportsBag[BROWSER_REPORT_INTERFACE];
  // The runtime-guest .d.ts types both exports as `Promise<T>` even
  // under the sync driver (the widened JSPI-any typedef doesn't split
  // by driver mode). Under jspi:false the driver actually calls
  // synchronously, but the compile-time type is Promise-shaped so we
  // await both — a no-op on the sync path, still correct if the caller
  // ever flips to JSPI.
  const [browser, environment] = await Promise.all([
    bag.detectBrowser(),
    bag.detectEnvironment(),
  ]);
  return { browser, environment };
}

function defaultEnv(): ProbeEnv {
  return {
    navigator: typeof navigator !== "undefined" ? navigator : undefined,
    document: typeof document !== "undefined" ? document : undefined,
  };
}
