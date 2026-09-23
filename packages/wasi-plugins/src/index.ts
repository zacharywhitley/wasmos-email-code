/**
 * `@wasmos/wasi-plugins`
 *
 * In-repo WASI Preview 2 plugin implementations for the vela-wasm
 * runtime-guest bridge. Ported verbatim from `@tegmentum/wasi-polyfill`
 * (MIT) — see `ATTRIBUTION.md` for provenance.
 *
 * # Public API
 *
 * This module exposes two layers:
 *
 * 1. **Plugin factories** (added one-per-commit as the port lands):
 *    `createCliPlugin`, `createClocksPlugin`, `createIoPlugin`,
 *    `createFilesystemPlugin`, `createRandomPlugin` each return a
 *    {@link PluginBundle} — a list of `WasiPlugin` objects (one per
 *    WIT interface) plus an optional {@link PolicyConfig} fragment
 *    carrying the option shape's per-interface configuration
 *    (preopens / mkdirs / env). The runtime-guest bridge's
 *    `createStandardPolyfill` composes bundles into a `Polyfill` by
 *    registering all `plugins` and merging every bundle's
 *    `policyConfig` into a single {@link ConfigurablePolicy}.
 *
 * 2. **Polyfill shell.** `Polyfill`, `createPolyfill`, `createPolicy`,
 *    `createSafePolicy`, `createCliPolicy`, plus the underlying
 *    `WasiPlugin` / `WasiInterface` / `PluginInstance` types. Callers
 *    with non-standard needs (extra plugins, custom policy, custom
 *    resource context) build their own polyfill by hand instead of
 *    going through the standard-bundle factories.
 *
 * Both layers speak the same `PluginInstance.getImports()` protocol
 * that the runtime-guest bridge's `buildWasiImpls` walker consumes —
 * a flat `Record<string, Function>` keyed by canonical-ABI WIT names
 * (`get-environment`, `[method]descriptor.read-via-stream`, etc.).
 * See `packages/runtime-guest-bridge/src/wasi-provider.ts` for the
 * consuming code.
 */

import type { WasiPlugin } from './core/types.js'
import type { PolicyConfig } from './core/policy.js'
import { cliPlugins } from './plugins/cli/index.js'
import { clocksPlugins } from './plugins/clocks/index.js'
import { filesystemPlugins } from './plugins/filesystem/index.js'
import { ioPlugins } from './plugins/io/index.js'
import { randomPlugins } from './plugins/random/index.js'
import { webauthnBridgePlugins } from './plugins/webauthn-bridge/index.js'

// ---------------------------------------------------------------------------
// Public core / shell exports — mirrors the surface `@tegmentum/wasi-polyfill`
// exposed at `/wasip2` for the bits the runtime-guest bridge actually uses.
// ---------------------------------------------------------------------------

// Types
export type {
  WasiInterface,
  WasiPlugin,
  PluginConfig,
  PluginInstance,
  Implementation,
  ImplementationFactory,
  Policy,
  PluginOverride,
  PolyfillConfig,
} from './core/types.js'

export {
  parseInterfaceString,
  formatInterfaceString,
  interfaceKey,
  interfaceMatches,
} from './core/types.js'

// Plugin Registry
export {
  PluginRegistry,
  globalRegistry,
  registerPlugin,
  registerLazyPlugin,
} from './core/plugin-registry.js'

// Resource Context (per-polyfill plugin state isolation)
export {
  ResourceContext,
  globalResourceContext,
  contextFromConfig,
} from './core/resource-context.js'

// Policy
export type { PolicyConfig } from './core/policy.js'
export {
  DenyAllPolicy,
  AllowAllPolicy,
  ConfigurablePolicy,
  createPolicy,
  createSafePolicy,
  createCliPolicy,
  mergePolicies,
} from './core/policy.js'

// Polyfill
export type { GetImportsOptions, ImportResult } from './core/polyfill.js'
export { Polyfill, createPolyfill } from './core/polyfill.js'

// Errors
export {
  WasiErrorCode,
  WasiError,
  PluginNotFoundError,
  PolicyDeniedError,
  ImplementationNotFoundError,
  ManifestError,
} from './shared/errors.js'

// Handle registry — the shared primitive plugin backends (impl-memory) build
// on. Re-exported so downstream code that wants to build a custom backend
// against the same primitive doesn't have to reach into a subpath.
export { HandleRegistry, WeakHandleRegistry } from './shared/registry.js'

// ---------------------------------------------------------------------------
// Plugin-family factories — the standard-bundle surface the runtime-guest
// bridge composes via its `createStandardPolyfill`. Each factory is added
// alongside its plugin family in a follow-up commit.
// ---------------------------------------------------------------------------

/**
 * A bundle returned by a `createXxxPlugin` factory: an array of
 * `WasiPlugin`s (one per WIT interface the family covers) plus an
 * optional `PolicyConfig` fragment carrying the factory's option shape
 * translated into the per-interface configuration a
 * {@link ConfigurablePolicy} understands.
 *
 * The runtime-guest bridge composes bundles by concatenating every
 * `plugins` array and shallow-merging every `policyConfig` fragment
 * into a single `ConfigurablePolicy(mergedConfig)`. Interface allow-
 * lists are additive; `preopens`, `mkdirs`, and `env` are taken from
 * whichever bundle supplied them.
 */
export interface PluginBundle {
  /** Plugins to register on the polyfill. */
  plugins: WasiPlugin[]
  /**
   * PolicyConfig fragment to merge into the assembled polyfill's
   * policy. Optional — a bundle with no per-interface config (io,
   * clocks, random) omits this.
   */
  policyConfig?: PolicyConfig
}

/**
 * Build the wasi:io plugin family (poll, streams, error). Zero-option —
 * the default implementations use in-memory registries backed by the
 * per-polyfill `ResourceContext`.
 *
 * `wasi:io` is the foundational family the cli / filesystem / clocks
 * families depend on for pollables + streams — assemble it first when
 * composing a polyfill by hand.
 */
export function createIoPlugin(): PluginBundle {
  return { plugins: ioPlugins }
}

/**
 * Options for {@link createCliPlugin}.
 */
export interface CreateCliPluginOptions {
  /**
   * Environment variables to expose through `wasi:cli/environment`.
   * Empty when omitted; a caller that wants to inherit `process.env`
   * (Node) or `undefined` (browser) still passes an explicit map.
   */
  environment?: Record<string, string>
}

/**
 * Build the wasi:cli plugin family (environment, stdin/stdout/stderr,
 * exit, terminal-*).
 *
 * The returned bundle's `policyConfig` maps `options.environment` into
 * `PolicyConfig.env` so `ConfigurablePolicy.configure` threads it into
 * the environment plugin's per-instance config at
 * `getOrCreateInstance` time.
 *
 * Depends on the io plugin family — the stdio implementations consume
 * `MemoryInputStream` + `WasiInputStreamWrapper` from
 * `plugins/io/streams.ts` and register pollables against
 * `plugins/io/pollable.ts`.
 */
export function createCliPlugin(
  options?: CreateCliPluginOptions,
): PluginBundle {
  return {
    plugins: cliPlugins,
    policyConfig:
      options?.environment !== undefined
        ? { env: options.environment }
        : undefined,
  }
}

/**
 * Build the wasi:clocks plugin family (monotonic-clock, wall-clock).
 * Zero-option — the default `performance` + `date` implementations
 * are backed by `performance.now()` and `Date.now()` respectively.
 *
 * The `virtual` implementations (for deterministic testing) are also
 * ported and live under `plugins/clocks/impl-virtual.ts`; opt into
 * them by building the polyfill by hand and passing a `PluginOverride`
 * with `implementation: "virtual"` on the corresponding interface.
 */
export function createClocksPlugin(): PluginBundle {
  return { plugins: clocksPlugins }
}

/**
 * Options for {@link createFilesystemPlugin}.
 */
export interface CreateFilesystemPluginOptions {
  /**
   * Directories to preopen (surface as `wasi:filesystem/preopens`
   * entries the guest can access). Typically `[{ path: "/" }]` for an
   * in-memory root. When omitted the preopens plugin defaults to the
   * `empty` implementation and the guest sees no preopened dirs.
   */
  preopens?: Array<{ path: string }>
  /**
   * Directories to pre-create in the in-memory filesystem at startup.
   * Useful for guests whose `mkdir` is non-recursive and expect a
   * parent dir to exist (e.g. DuckDB creating `~/.duckdb/extension_data`
   * on extension LOAD).
   */
  mkdirs?: string[]
}

/**
 * Build the wasi:filesystem plugin family (types, preopens) with an
 * in-memory backend.
 *
 * The bundle's `policyConfig.preopens` + `policyConfig.mkdirs` flow
 * through `ConfigurablePolicy.configure` into the filesystem-types +
 * filesystem-preopens plugins' per-instance configs.
 *
 * NOTE: OPFS, IndexedDB, and overlay backends from the upstream
 * `@tegmentum/wasi-polyfill` are intentionally not ported into this
 * package — see `plugins/filesystem/index.ts` for the rationale.
 */
export function createFilesystemPlugin(
  options?: CreateFilesystemPluginOptions,
): PluginBundle {
  const policyConfig: PolicyConfig = {}
  if (options?.preopens !== undefined) policyConfig.preopens = options.preopens
  if (options?.mkdirs !== undefined) policyConfig.mkdirs = options.mkdirs
  // When the caller supplies preopens, override the preopens plugin to
  // the `memory` implementation — the plugin's compiled-in default is
  // `empty` (returns no directories) for security, and the caller
  // asking for preopens is unambiguously opting out of that default.
  if (options?.preopens !== undefined) {
    policyConfig.overrides = [
      {
        interface: {
          package: 'wasi:filesystem',
          name: 'preopens',
          version: '0.2.0',
        },
        implementation: 'memory',
      },
    ]
  }
  return {
    plugins: filesystemPlugins,
    policyConfig:
      Object.keys(policyConfig).length > 0 ? policyConfig : undefined,
  }
}

/**
 * Build the wasi:random plugin family (random, insecure,
 * insecure-seed). Zero-option — the default `crypto` implementation
 * is backed by the Web Crypto API, present in Node 20+ and every
 * modern browser.
 *
 * The `seeded` implementations (deterministic xorshift128+ backed by
 * `SeededRandom` in `runtime/provider.ts`) are also ported and can be
 * opted into by building the polyfill by hand and passing a matching
 * `PluginOverride`.
 */
export function createRandomPlugin(): PluginBundle {
  return { plugins: randomPlugins }
}

/**
 * Options for {@link createWebauthnBridgePlugin}.
 */
export interface CreateWebauthnBridgePluginOptions {
  /**
   * Relying-party id passed to `navigator.credentials.create/get`.
   * Defaults to `window.location.hostname` inside the browser and
   * `"localhost"` in non-browser contexts. Override this for
   * cross-origin scenarios.
   */
  rpId?: string
}

/**
 * Build the `tegmentum:webauthn-bridge` plugin family (single
 * interface, browser-only). Pair with the `pkcs11-webauthn-adapter`
 * wasm component (see `@vela/identity-passkeys/pkcs11-mode`).
 *
 * The bundle's `policyConfig.options` carries `rpId` into
 * `ConfigurablePolicy.configure` so a `WebauthnBridgeInstance`
 * constructed at `getOrCreateInstance` time picks it up. Consumers
 * that don't build through `ConfigurablePolicy` can construct the
 * plugin directly and pass `{ options: { rpId } }` to `create()`.
 *
 * IndexedDB availability: the plugin persists the credential roster
 * across page reloads through IndexedDB — pointless in a worker
 * context, so this plugin is intended for the top-level document.
 */
export function createWebauthnBridgePlugin(
  options?: CreateWebauthnBridgePluginOptions,
): PluginBundle {
  const policyConfig: PolicyConfig | undefined =
    options?.rpId !== undefined
      ? {
          overrides: [
            {
              interface: {
                package: 'tegmentum:webauthn-bridge',
                name: 'bridge',
                version: '0.1.0',
              },
              options: { rpId: options.rpId },
            },
          ],
        }
      : undefined
  return {
    plugins: webauthnBridgePlugins,
    policyConfig,
  }
}
