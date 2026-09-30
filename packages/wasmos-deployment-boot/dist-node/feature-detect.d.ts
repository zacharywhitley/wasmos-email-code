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
export declare function detectFeatures(): HostFeatures;
