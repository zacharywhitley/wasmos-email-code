import type { ComponentImplementation } from "./types.js";

/**
 * Structured failure for `HostComponentRegistry.register` when the
 * caller attempts to bind a second implementation to an interface
 * that already has one. Duplicate registration is almost always a
 * bug (two extensions racing for the same capability); the
 * registry surfaces it eagerly so the collision is visible at
 * registration time rather than as a mysterious "wrong provider"
 * downstream.
 *
 * Callers that legitimately want to replace an implementation
 * (a hot-reload dev flow, a marketplace override) call
 * `unregister(interfaceId)` first — the registry deliberately does
 * not implement silent last-write-wins semantics.
 */
export class DuplicateRegistrationError extends Error {
  public override readonly name = "DuplicateRegistrationError";
  public readonly interfaceId: string;

  public constructor(interfaceId: string) {
    super(
      `HostComponentRegistry: interface ${interfaceId} already has a registered implementation`,
    );
    this.interfaceId = interfaceId;
  }
}

/**
 * A registry lookup handle. Callers that want to unregister an
 * implementation (a shutdown / hot-reload flow) hold onto the
 * handle and call `.unregister()`; the interface identifier is
 * carried on the handle so a caller does not have to remember it
 * separately.
 */
export interface RegistryHandle {
  readonly interfaceId: string;
  readonly implementation: ComponentImplementation;
  unregister(): void;
}

/**
 * D-019 §Consequences: the polymorphic registry lives on the JS
 * side. Phase-1 is in-memory + single-realm; Phase-2 extends the
 * class to cross-worker resolution (the worker-isolation harness
 * gains its own registry that proxies lookups back to the parent
 * realm's `HostComponentRegistry`).
 *
 * Resolution keys on the fully-qualified WIT interface identifier
 * (`wasmos:log/log@0.1.0`), not the world or the extension name.
 * A world may declare multiple interfaces; the caller registers
 * each interface separately with the same implementation object
 * if the extension satisfies all of them.
 */
export class HostComponentRegistry {
  readonly #impls = new Map<string, ComponentImplementation>();

  /**
   * Bind an implementation to one or more interface identifiers.
   *
   * The `interfaceId` argument may be a single string
   * (`register(impl, 'wasmos:log/log@0.1.0')`) or an array
   * (`register(impl, ['wasmos:log/log@0.1.0', 'wasmos:other/x@0.1.0'])`)
   * so a component that implements multiple interfaces registers
   * in a single call. Every entry becomes its own `RegistryHandle`;
   * the returned handle is the FIRST entry (the common case is
   * one interface per component).
   *
   * If any interface already has a registered implementation, the
   * whole call rolls back — no partial registrations. That way a
   * multi-interface registration that collides on the second
   * interface leaves the registry exactly as it was.
   */
  public register(
    implementation: ComponentImplementation,
    interfaceId: string | readonly string[],
  ): RegistryHandle {
    const ids: readonly string[] =
      typeof interfaceId === "string" ? [interfaceId] : interfaceId;
    if (ids.length === 0) {
      throw new Error(
        "HostComponentRegistry.register: interfaceId must be non-empty",
      );
    }
    // Roll-back friendly: check every id first, then insert.
    for (const id of ids) {
      if (this.#impls.has(id)) {
        throw new DuplicateRegistrationError(id);
      }
    }
    for (const id of ids) {
      this.#impls.set(id, implementation);
    }
    const primary = ids[0]!;
    const registry = this;
    let unregistered = false;
    return Object.freeze({
      interfaceId: primary,
      implementation,
      unregister(): void {
        if (unregistered) return;
        unregistered = true;
        for (const id of ids) {
          const stored = registry.#impls.get(id);
          if (stored === implementation) {
            registry.#impls.delete(id);
          }
        }
      },
    });
  }

  /**
   * Look up the implementation registered for a WIT interface. A
   * consumer that requires `wasmos:log/log@0.1.0` does not know or
   * care which `ComponentImplementation` variant answers — that's
   * D-019 §Decision property 1's polymorphism in action.
   *
   * Returns `undefined` for an unregistered interface — the caller
   * is responsible for deciding whether "no implementation" is a
   * hard failure (a required capability) or a soft fallback (an
   * optional capability with a default provider).
   */
  public lookup(interfaceId: string): ComponentImplementation | undefined {
    return this.#impls.get(interfaceId);
  }

  /**
   * Remove an implementation by interface identifier. Returns
   * `true` if an implementation was removed, `false` if there was
   * nothing to remove. Prefer `RegistryHandle.unregister()` in
   * caller code — it captures the identity of the implementation
   * that was registered, so an out-of-band `unregister(id)` cannot
   * accidentally clobber a replacement registration.
   */
  public unregister(interfaceId: string): boolean {
    return this.#impls.delete(interfaceId);
  }

  /**
   * Enumerate every registered interface identifier. Snapshot of
   * the keys at call time — iteration order is insertion order per
   * `Map` semantics. Used by dev-tools + audit surfaces (a
   * marketplace loader that logs the full capability graph on
   * startup, an IDE tooltip that shows "which extensions handle
   * which interfaces").
   */
  public interfaces(): string[] {
    return [...this.#impls.keys()];
  }

  /**
   * Total registered implementation count. Cheap enough to expose
   * as a getter (backing `Map.size`) so tests can assert on
   * registry mutations without walking the interfaces list.
   */
  public get size(): number {
    return this.#impls.size;
  }
}
