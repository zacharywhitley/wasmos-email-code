import { describe, expect, it } from "vitest";
import type { Principal } from "@wasmos/auth";
import { VELA_ROLE_CLAIM_URI, roleCell } from "./role-cell.js";
import type { AuthRuntime } from "./principal-cell.js";

class FakeRuntime implements AuthRuntime {
  private principal: Principal | undefined;
  private listeners = new Set<() => void>();
  constructor(initial: Principal | undefined = undefined) {
    this.principal = initial;
  }
  getPrincipal(): Principal | undefined {
    return this.principal;
  }
  subscribe(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }
  set(next: Principal | undefined): void {
    this.principal = next;
    for (const l of this.listeners) l();
  }
}

function makePrincipal(
  id: string,
  claims?: Array<{ uri: string; value: string }>,
): Principal {
  return {
    id,
    kind: { tag: "human-user" },
    issuer: "vela:test",
    claims,
  };
}

describe("roleCell", () => {
  it("exposes the canonical Vela role claim URI as a public constant", () => {
    expect(VELA_ROLE_CLAIM_URI).toBe("https://schemas.vela.dev/role");
  });

  it("returns the primary role from the canonical URI", () => {
    const runtime = new FakeRuntime(
      makePrincipal("alice", [
        { uri: "https://schemas.vela.dev/role", value: "editor" },
      ]),
    );
    const role = roleCell(runtime);
    expect(role.get()).toBe("editor");
    role.dispose();
  });

  it("returns null when the principal has no role claim", () => {
    const runtime = new FakeRuntime(
      makePrincipal("alice", [
        { uri: "https://schemas.vela.dev/email", value: "alice@example.com" },
      ]),
    );
    const role = roleCell(runtime);
    expect(role.get()).toBeNull();
    role.dispose();
  });

  it("returns null when unauthenticated", () => {
    const runtime = new FakeRuntime();
    const role = roleCell(runtime);
    expect(role.get()).toBeNull();
    role.dispose();
  });

  it("updates when a login changes the principal's role", () => {
    const runtime = new FakeRuntime(
      makePrincipal("alice", [
        { uri: "https://schemas.vela.dev/role", value: "viewer" },
      ]),
    );
    const role = roleCell(runtime);
    expect(role.get()).toBe("viewer");

    runtime.set(
      makePrincipal("bob", [
        { uri: "https://schemas.vela.dev/role", value: "admin" },
      ]),
    );
    // Compute cells recompute lazily on .get() — pulling once here
    // exercises the memoized recompute path and confirms the value
    // reflects the new principal.
    expect(role.get()).toBe("admin");

    role.dispose();
  });
});
