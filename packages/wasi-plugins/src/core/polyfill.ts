/**
 * Main Polyfill orchestrator class
 *
 * This is the primary entry point for using the WASIP2 polyfill.
 * It manages plugin loading, policy enforcement, and import generation.
 *
 * Ported verbatim from @tegmentum/wasi-polyfill's
 * `src/wasip2/core/polyfill.ts`, trimmed to remove:
 *   - the jco-compat resource-class bridge (`jcoCompat: true` code path,
 *     `buildJcoImports`, `WASI_RETURN_WRAPS`, jco symbol wiring). The
 *     runtime-guest lane speaks the byte-frame provider protocol and
 *     never asks for jco-shaped imports.
 *   - the manifest-driven boot paths (`forManifest`, `forComponent`,
 *     import of `./manifest.js`). Callers pass an explicit interface
 *     list into `getImports` / `forInterfaces`.
 *   - `createDevPolyfill` / `createJcoPolyfill` convenience factories.
 *
 * See `ATTRIBUTION.md` for the upstream copyright and the exact
 * upstream-file/subtree provenance.
 */

import type {
  Policy,
  PluginInstance,
  PolyfillConfig,
  WasiInterface,
  WasiPlugin,
} from './types.js'
import { formatInterfaceString, parseInterfaceString, interfaceKey } from './types.js'
import { PluginRegistry, globalRegistry } from './plugin-registry.js'
import { ResourceContext } from './resource-context.js'
import { createSafePolicy } from './policy.js'
import { PluginNotFoundError, PolicyDeniedError } from '../shared/errors.js'

/**
 * Options for getting imports
 */
export interface GetImportsOptions {
  /** Whether to throw on missing plugins (default: true) */
  throwOnMissing?: boolean
  /** Whether to throw on policy denial (default: true) */
  throwOnDenied?: boolean
  /**
   * Ignored — retained only for source-compat with the upstream
   * wasi-polyfill signature. The runtime-guest lane never asks for
   * jco-shaped imports, so the jco bridge was removed when this file
   * was ported. Passing `true` is a caller bug and would silently do
   * nothing here.
   */
  jcoCompat?: boolean
}

/**
 * Result of getting imports for a component
 */
export interface ImportResult {
  /** The imports object for WebAssembly instantiation */
  imports: Record<string, Record<string, unknown>>
  /** Interfaces that were loaded */
  loaded: WasiInterface[]
  /** Interfaces that were denied by policy */
  denied: WasiInterface[]
  /** Interfaces that had no plugin available */
  missing: WasiInterface[]
}

/**
 * WASIP2 Polyfill orchestrator
 *
 * Usage:
 * ```typescript
 * const polyfill = new Polyfill({
 *   policy: createCliPolicy({ env: { FOO: 'bar' } })
 * })
 *
 * // Get imports for a list of interfaces
 * const { imports } = await polyfill.getImports([
 *   { package: 'wasi:random', name: 'random', version: '0.2.0' }
 * ])
 *
 * // Use imports with WebAssembly instantiation (via a caller-owned
 * // canonical-ABI bridge — this package does not ship one).
 * ```
 */
export class Polyfill {
  private readonly registry: PluginRegistry
  private readonly policy: Policy
  private readonly instances: Map<string, PluginInstance> = new Map()
  private readonly context: ResourceContext
  private destroyed = false

  constructor(config?: PolyfillConfig) {
    // Default to the shared global registry; an explicit registry enables
    // isolated setups (e.g. tests, multi-tenant) that don't share plugins.
    this.registry = config?.registry ?? globalRegistry
    this.policy = config?.policy ?? createSafePolicy()
    // Each polyfill owns its resource context by default, so per-context plugin
    // state (keyvalue/sql backing stores, …) is isolated between polyfills.
    this.context = config?.context ?? new ResourceContext()

    // Plugin overrides are handled by the policy
    // The policy.configure() method returns per-interface configuration
  }

  /**
   * Get imports for a list of required interfaces
   */
  async getImports(
    required: WasiInterface[],
    options?: GetImportsOptions
  ): Promise<ImportResult> {
    this.checkDestroyed()

    const throwOnMissing = options?.throwOnMissing ?? true
    const throwOnDenied = options?.throwOnDenied ?? true

    const imports: Record<string, Record<string, unknown>> = {}
    const loaded: WasiInterface[] = []
    const denied: WasiInterface[] = []
    const missing: WasiInterface[] = []

    for (const iface of required) {
      // Check policy
      if (!this.policy.allow(iface)) {
        denied.push(iface)
        if (throwOnDenied) {
          throw new PolicyDeniedError(formatInterfaceString(iface))
        }
        continue
      }

      // Get plugin
      const plugin = await this.registry.get(iface)
      if (!plugin) {
        missing.push(iface)
        if (throwOnMissing) {
          throw new PluginNotFoundError(formatInterfaceString(iface))
        }
        continue
      }

      // Get or create instance
      const instance = await this.getOrCreateInstance(iface, plugin)

      // Merge imports
      const pluginImports = instance.getImports()

      // Import key includes version — the runtime-guest bridge keys by
      // the same long form the wit-parser produces.
      const importKey = this.makeImportKey(iface, true)

      if (!imports[importKey]) {
        imports[importKey] = {}
      }
      Object.assign(imports[importKey], pluginImports)

      loaded.push(iface)
    }

    return { imports, loaded, denied, missing }
  }

  /**
   * Get imports for a list of interface strings
   */
  async forInterfaces(
    interfaces: string[],
    options?: GetImportsOptions
  ): Promise<ImportResult> {
    const parsed = interfaces.map(parseInterfaceString)
    return this.getImports(parsed, options)
  }

  /**
   * Check if an interface is allowed by the current policy
   */
  isAllowed(iface: WasiInterface | string): boolean {
    const parsed =
      typeof iface === 'string' ? parseInterfaceString(iface) : iface
    return this.policy.allow(parsed)
  }

  /**
   * Check if a plugin is available for an interface
   */
  hasPlugin(iface: WasiInterface | string): boolean {
    const parsed =
      typeof iface === 'string' ? parseInterfaceString(iface) : iface
    return this.registry.has(parsed)
  }

  /**
   * Register a plugin
   */
  registerPlugin(plugin: WasiPlugin): void {
    this.registry.register(plugin)
  }

  /**
   * Clean up all plugin instances
   */
  destroy(): void {
    if (this.destroyed) {
      return
    }

    for (const instance of this.instances.values()) {
      try {
        instance.destroy()
      } catch {
        // Ignore cleanup errors
      }
    }

    this.instances.clear()
    this.destroyed = true
  }

  /**
   * Get the current policy
   */
  getPolicy(): Policy {
    return this.policy
  }

  /**
   * Get the plugin registry
   */
  getRegistry(): PluginRegistry {
    return this.registry
  }

  private async getOrCreateInstance(
    iface: WasiInterface,
    plugin: WasiPlugin
  ): Promise<PluginInstance> {
    const key = interfaceKey(iface)

    let instance = this.instances.get(key)
    if (instance) {
      return instance
    }

    // Get configuration from policy, and inject this polyfill's resource
    // context so per-context plugin state is isolated to this polyfill.
    const config = { ...this.policy.configure(iface), context: this.context }

    // Create instance
    instance = plugin.create(config)
    this.instances.set(key, instance)

    return instance
  }

  private makeImportKey(iface: WasiInterface, includeVersion = true): string {
    // Format: "wasi:package/interface" or "wasi:package/interface@version"
    if (includeVersion) {
      return formatInterfaceString(iface)
    }
    return interfaceKey(iface)
  }

  private checkDestroyed(): void {
    if (this.destroyed) {
      throw new Error('Polyfill has been destroyed')
    }
  }
}

/**
 * Create a new Polyfill instance with default configuration
 */
export function createPolyfill(config?: PolyfillConfig): Polyfill {
  return new Polyfill(config)
}
