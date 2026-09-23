// Boot the browser-detector wasm component and run one detection pass.
//
// Flow:
//   1. Fresh-boot the wasm-cm runtime-guest interpreter from bytes the
//      caller supplies (@tegmentum/wasmos-browser's `wasmcm_runtime_guest.wasm`
//      is the canonical asset). The runtime-guest is what actually parses
//      + instantiates component-model wasm inside the page.
//   2. Register the `browser-probe` import provider on the runtime-guest
//      driver, bridging feature-creature's WIT to the ProbeRegistry
//      via `makeBrowserProbeImpls`.
//   3. Boot the browser-detector component ON TOP of the runtime-guest
//      bundle (reusing the interpreter — cheaper than re-booting), passing
//      the provider handle as the sole import binding.
//   4. Call `detectBrowser()` on the typed export surface and return the
//      resulting `CapabilityResult[]`.

import {
  bootComponentGuest,
  bootRuntimeGuest,
  type RuntimeGuestBoot,
} from "@tegmentum/wasmos-browser";

import {
  bindRuntimeGuest,
  registerHostProviders,
} from "./generated/browser-detector.runtime-guest.mjs";
import type { CapabilityResult } from "./generated/browser-detector.runtime-guest.mjs";

import { makeBrowserProbeImpls } from "./probe-import.js";
import type { ProbeEnv, ProbeRegistry } from "./probe-registry.js";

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

export interface DetectBrowserOptions {
  /** The `browser-detector` wasm component (encoded, not a raw core module). */
  componentBytes: Uint8Array | ArrayBuffer;
  /**
   * The wasm-cm runtime-guest interpreter bytes. Ship this from
   * `@tegmentum/wasmos-browser/runtime-guest/wasmcm_runtime_guest.wasm`
   * or a precompiled module of the same. Passing a pre-booted
   * runtime-guest bundle for reuse across several detector runs is a
   * future optimisation — keep this API path simple for now.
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
}

/**
 * Run one browser-detection pass and return the report. Report order
 * mirrors the guest-side catalog (alphabetical by package name), so a
 * diff between two runs on the same guest wasm is stable.
 */
export async function detectBrowser(
  options: DetectBrowserOptions,
): Promise<CapabilityResult[]> {
  const {
    componentBytes,
    runtimeGuestBytes,
    registry,
    env = defaultEnv(),
  } = options;

  // JSPI-off: feature-creature's `browser-probe.probe` is declared as a
  // synchronous WIT `func`, and every registered per-package probe returns
  // a plain record. There is nothing to suspend on, and forcing the sync
  // driver keeps the type surface narrow — the generated
  // `registerHostProviders` / `bindRuntimeGuest` are typed against
  // `RuntimeGuestDriver`, not the JSPI-widened union.
  const runtimeBoot: RuntimeGuestBoot = await bootRuntimeGuest(
    runtimeGuestBytes,
    { jspi: false },
  );

  const impls = {
    [BROWSER_PROBE_INTERFACE]: makeBrowserProbeImpls(registry, env),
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
  return exportsBag[BROWSER_REPORT_INTERFACE].detectBrowser();
}

function defaultEnv(): ProbeEnv {
  return {
    navigator: typeof navigator !== "undefined" ? navigator : undefined,
    document: typeof document !== "undefined" ? document : undefined,
  };
}
