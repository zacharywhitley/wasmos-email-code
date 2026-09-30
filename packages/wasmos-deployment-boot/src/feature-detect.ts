/**
 * Feature detection for the delivery layer. Reports what the
 * environment supports so higher-level code can pick the right
 * paths (streaming compile vs. bytes-then-compile, Cache API vs.
 * in-memory, Service Worker vs. no-SW fallback).
 *
 * All checks are pure reads of `globalThis`; nothing observes
 * network state or storage quota (those failures surface at use
 * time as {@link ShimError}s).
 */

export interface HostFeatures {
  readonly webassembly: boolean;
  readonly streamingCompile: boolean;
  readonly cacheStorage: boolean;
  readonly serviceWorker: boolean;
  readonly crossOriginIsolated: boolean;
  readonly subtleCrypto: boolean;
}

export function detectFeatures(): HostFeatures {
  const g = globalThis as unknown as {
    WebAssembly?: {
      instantiateStreaming?: unknown;
      compileStreaming?: unknown;
    };
    caches?: unknown;
    navigator?: { serviceWorker?: unknown };
    crossOriginIsolated?: boolean;
    crypto?: { subtle?: unknown };
  };

  const webassembly = typeof g.WebAssembly !== "undefined";
  const streamingCompile =
    webassembly && typeof g.WebAssembly?.instantiateStreaming === "function";
  const cacheStorage = typeof g.caches !== "undefined";
  const serviceWorker =
    typeof g.navigator?.serviceWorker !== "undefined";
  const crossOriginIsolated = g.crossOriginIsolated === true;
  const subtleCrypto = typeof g.crypto?.subtle !== "undefined";

  return {
    webassembly,
    streamingCompile,
    cacheStorage,
    serviceWorker,
    crossOriginIsolated,
    subtleCrypto,
  };
}
