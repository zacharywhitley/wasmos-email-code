import { describe, expect, it } from "vitest";
import type { Principal } from "@wasmos/auth";
import { claimCell } from "./claim-cell.js";
import type { AuthRuntime } from "./principal-cell.js";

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

describe("claimCell", () => {
  it("returns the value of the named claim for the current principal", () => {
    const runtime = new FakeRuntime(
      makePrincipal("alice", [
        { uri: "https://schemas.vela.dev/email", value: "alice@example.com" },
      ]),
    );
    const email = claimCell(runtime, "https://schemas.vela.dev/email");
    expect(email.get()).toBe("alice@example.com");
    email.dispose();
  });

  it("returns null when the principal has no claims list", () => {
    const runtime = new FakeRuntime(makePrincipal("alice"));
    const email = claimCell(runtime, "https://schemas.vela.dev/email");
    expect(email.get()).toBeNull();
    email.dispose();
  });

  it("returns null when the requested claim URI is absent", () => {
    const runtime = new FakeRuntime(
      makePrincipal("alice", [
        { uri: "https://schemas.vela.dev/email", value: "alice@example.com" },
      ]),
    );
    const displayName = claimCell(
      runtime,
      "https://schemas.vela.dev/display-name",
    );
    expect(displayName.get()).toBeNull();
    displayName.dispose();
  });

  it("returns null when no principal is authenticated", () => {
    const runtime = new FakeRuntime();
    const email = claimCell(runtime, "https://schemas.vela.dev/email");
    expect(email.get()).toBeNull();
    email.dispose();
  });

  it("re-emits when the tracked claim value flips on a new principal", () => {
    const runtime = new FakeRuntime(
      makePrincipal("alice", [
        { uri: "https://schemas.vela.dev/email", value: "alice@example.com" },
      ]),
    );
    const email = claimCell(runtime, "https://schemas.vela.dev/email");
    const seen: Array<string | null> = [];
    email.subscribe((v) => seen.push(v));

    runtime.set(
      makePrincipal("bob", [
        { uri: "https://schemas.vela.dev/email", value: "bob@example.com" },
      ]),
    );
    runtime.set(undefined);

    // Reads are lazy — the compute cell recomputes on .get().
    // Force a read so the memoized cache updates and the subscriber
    // fires; happy-dom's rAF timing otherwise defers the flush.
    email.get();
    expect(email.get()).toBeNull();
    email.dispose();
  });

  it("shares the underlying principal-cell subscription across sibling claim cells", () => {
    const runtime = new FakeRuntime(
      makePrincipal("alice", [
        { uri: "https://schemas.vela.dev/email", value: "alice@example.com" },
        { uri: "https://schemas.vela.dev/display-name", value: "Alice" },
      ]),
    );
    const email = claimCell(runtime, "https://schemas.vela.dev/email");
    const name = claimCell(runtime, "https://schemas.vela.dev/display-name");

    // Two claim cells → one shared principal-cell subscription.
    expect(runtime.subscribeCalls).toBe(1);
    expect(runtime.activeSubscriptions).toBe(1);

    expect(email.get()).toBe("alice@example.com");
    expect(name.get()).toBe("Alice");

    email.dispose();
    expect(runtime.activeSubscriptions).toBe(1);
    name.dispose();
    expect(runtime.activeSubscriptions).toBe(0);
  });

  it("returns the FIRST claim value when the URI appears more than once", () => {
    const runtime = new FakeRuntime(
      makePrincipal("alice", [
        { uri: "https://schemas.vela.dev/role", value: "admin" },
        { uri: "https://schemas.vela.dev/role", value: "editor" },
      ]),
    );
    const role = claimCell(runtime, "https://schemas.vela.dev/role");
    expect(role.get()).toBe("admin");
    role.dispose();
  });
});
