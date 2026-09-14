import { afterEach, describe, expect, it } from "vitest";
import type { Principal } from "@wasmos/auth";
import type { AuthRuntime } from "./principal-cell.js";
import {
  __resetPrincipalCellCacheForTests,
  principalCell,
} from "./principal-cell.js";

/**
 * Minimal fake auth runtime — matches the `AuthRuntime` contract
 * the bridge consumes (getPrincipal + subscribe). `notify()` is a
 * test-side handle so a spec can push a principal change through
 * as if the underlying auth flow had fired.
 */
class FakeRuntime implements AuthRuntime {
  private principal: Principal | undefined;
  private listeners = new Set<() => void>();
  public subscribeCalls = 0;
  public activeSubscriptions = 0;

  constructor(initial: Principal | undefined = undefined) {
    this.principal = initial;
  }

  getPrincipal(): Principal | undefined {
    return this.principal;
  }

  subscribe(listener: () => void): () => void {
    this.subscribeCalls += 1;
    this.activeSubscriptions += 1;
    this.listeners.add(listener);
    return () => {
      if (!this.listeners.has(listener)) return;
      this.listeners.delete(listener);
      this.activeSubscriptions -= 1;
    };
  }

  set(next: Principal | undefined): void {
    this.principal = next;
    for (const l of this.listeners) l();
  }
}

function makePrincipal(id: string, claims?: Array<{ uri: string; value: string }>): Principal {
  return {
    id,
    kind: { tag: "human-user" },
    issuer: "vela:test",
    claims,
  };
}

// Every test uses a distinct runtime object, so the WeakMap cache
// naturally isolates. The reset helper is defensive — a test that
// forgets to dispose leaks the entry only for its own runtime.
afterEach(() => {
  // No-op; per-test runtime instances are unique so no cross-test
  // pollution. Kept as a reminder that the helper exists.
});

describe("principalCell", () => {
  it("returns the current principal as the cell's initial value", () => {
    const runtime = new FakeRuntime(makePrincipal("alice"));
    const cell = principalCell(runtime);
    expect(cell.get()?.id).toBe("alice");
    cell.dispose();
  });

  it("emits null when no principal is authenticated", () => {
    const runtime = new FakeRuntime();
    const cell = principalCell(runtime);
    expect(cell.get()).toBeNull();
    cell.dispose();
  });

  it("propagates a principal change via subscribe", () => {
    const runtime = new FakeRuntime(makePrincipal("alice"));
    const cell = principalCell(runtime);
    const seen: Array<string | null> = [];
    const unsub = cell.subscribe((p) => {
      seen.push(p?.id ?? null);
    });

    runtime.set(makePrincipal("bob"));
    runtime.set(undefined);
    runtime.set(makePrincipal("carol"));

    expect(seen).toEqual(["bob", null, "carol"]);
    unsub();
    cell.dispose();
  });

  it("does not re-emit when the principal reference is identical (Object.is guard)", () => {
    const alice = makePrincipal("alice");
    const runtime = new FakeRuntime(alice);
    const cell = principalCell(runtime);
    const seen: Array<string | null> = [];
    cell.subscribe((p) => seen.push(p?.id ?? null));

    // Setting the SAME principal object again should not notify.
    runtime.set(alice);
    expect(seen).toEqual([]);

    cell.dispose();
  });

  it("shares a single runtime subscription across multiple readers", () => {
    const runtime = new FakeRuntime(makePrincipal("alice"));
    const a = principalCell(runtime);
    const b = principalCell(runtime);
    const c = principalCell(runtime);

    expect(runtime.subscribeCalls).toBe(1);
    expect(runtime.activeSubscriptions).toBe(1);

    // All three read the same underlying value.
    expect(a.get()?.id).toBe("alice");
    expect(b.get()?.id).toBe("alice");
    expect(c.get()?.id).toBe("alice");

    a.dispose();
    b.dispose();
    c.dispose();
  });

  it("releases the runtime subscription only on the last dispose", () => {
    const runtime = new FakeRuntime(makePrincipal("alice"));
    const a = principalCell(runtime);
    const b = principalCell(runtime);

    expect(runtime.activeSubscriptions).toBe(1);
    a.dispose();
    expect(runtime.activeSubscriptions).toBe(1);
    b.dispose();
    expect(runtime.activeSubscriptions).toBe(0);
  });

  it("re-subscribes on the next principalCell call after the ref count drops to zero", () => {
    const runtime = new FakeRuntime(makePrincipal("alice"));
    const a = principalCell(runtime);
    a.dispose();
    expect(runtime.activeSubscriptions).toBe(0);

    const b = principalCell(runtime);
    expect(runtime.subscribeCalls).toBe(2);
    expect(runtime.activeSubscriptions).toBe(1);
    b.dispose();
  });

  it("dispose is idempotent — a second call does not double-decrement", () => {
    const runtime = new FakeRuntime(makePrincipal("alice"));
    const a = principalCell(runtime);
    const b = principalCell(runtime);

    a.dispose();
    a.dispose(); // second call: no effect
    expect(runtime.activeSubscriptions).toBe(1);

    b.dispose();
    expect(runtime.activeSubscriptions).toBe(0);
  });

  it("exposes the internal `.node` handle for reactive-graph integration", () => {
    const runtime = new FakeRuntime(makePrincipal("alice"));
    const cell = principalCell(runtime);
    // Duck-typed check the graph's dep resolver performs (see
    // packages/reactive/src/deps.ts::resolveOne). Passing the
    // handle as a `derive` dep would fail without this.
    expect((cell as unknown as { node: unknown }).node).toBeDefined();
    cell.dispose();
  });

  it("keeps the reset helper honest — clearing the cache orphans the entry", () => {
    const runtime = new FakeRuntime(makePrincipal("alice"));
    const cell = principalCell(runtime);
    expect(runtime.activeSubscriptions).toBe(1);

    __resetPrincipalCellCacheForTests(runtime);
    expect(runtime.activeSubscriptions).toBe(0);

    // Fresh call re-subscribes, proving the cache entry was dropped.
    const fresh = principalCell(runtime);
    expect(runtime.subscribeCalls).toBe(2);
    fresh.dispose();
    cell.dispose(); // idempotent + already invalidated
  });
});
