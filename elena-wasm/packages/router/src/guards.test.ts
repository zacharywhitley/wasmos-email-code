import { describe, expect, it } from "vitest";
import type { Principal } from "@wasmos/auth";
import type { AuthRuntime } from "@vela/auth-reactive";
import { VELA_ROLE_CLAIM_URI } from "@vela/auth-reactive/role-cell";
import { requireAuthenticated, requireRole } from "./guards.js";
import { Router } from "./router.js";
import type { RouteMatch, RouterEvent } from "./types.js";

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
    return () => this.listeners.delete(listener);
  }
  set(p: Principal | undefined): void {
    this.principal = p;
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
    issuer: "vela:router-guards-test",
    claims,
  };
}

function fakeMatch(url: string): RouteMatch {
  return { pattern: "/x", params: {}, query: {}, url };
}

describe("requireAuthenticated", () => {
  it("allows when a principal is present", () => {
    const runtime = new FakeRuntime(makePrincipal("alice"));
    const guard = requireAuthenticated(runtime);
    expect(guard(fakeMatch("/x"))).toEqual({ kind: "allow" });
  });

  it("redirects to /login by default when unauthenticated", () => {
    const runtime = new FakeRuntime();
    const guard = requireAuthenticated(runtime);
    const outcome = guard(fakeMatch("/dashboard/eng"));
    expect(outcome).toEqual({
      kind: "redirect",
      to: "/login?next=%2Fdashboard%2Feng",
    });
  });

  it("honors a custom redirectTo", () => {
    const runtime = new FakeRuntime();
    const guard = requireAuthenticated(runtime, "/sign-in");
    const outcome = guard(fakeMatch("/x"));
    expect(outcome).toEqual({
      kind: "redirect",
      to: "/sign-in?next=%2Fx",
    });
  });

  it("merges next= into a redirectTo that already has a query string", () => {
    const runtime = new FakeRuntime();
    const guard = requireAuthenticated(runtime, "/login?theme=dark");
    const outcome = guard(fakeMatch("/x"));
    expect(outcome).toEqual({
      kind: "redirect",
      to: "/login?theme=dark&next=%2Fx",
    });
  });

  it("composes with Router: unauthenticated navigate redirects", async () => {
    const runtime = new FakeRuntime();
    const r = new Router({
      routes: [
        {
          pattern: "/dashboard",
          guard: requireAuthenticated(runtime),
        },
        { pattern: "/login" },
      ],
    });
    const cell = r.currentRoute();
    const events: RouterEvent[] = [];
    r.subscribe((e) => events.push(e));

    await r.navigate("/dashboard");
    expect(cell.get()?.pattern).toBe("/login");
    const redirected = events.find((e) => e.type === "guard-redirected");
    expect(redirected).toBeDefined();
    cell.dispose();
  });
});

describe("requireRole", () => {
  it("allows when the principal carries the requested role", () => {
    const runtime = new FakeRuntime(
      makePrincipal("alice", [
        { uri: VELA_ROLE_CLAIM_URI, value: "admin" },
      ]),
    );
    const guard = requireRole(runtime, "admin");
    expect(guard(fakeMatch("/x"))).toEqual({ kind: "allow" });
  });

  it("first-wins on duplicate role claims", () => {
    const runtime = new FakeRuntime(
      makePrincipal("alice", [
        { uri: VELA_ROLE_CLAIM_URI, value: "admin" },
        { uri: VELA_ROLE_CLAIM_URI, value: "viewer" },
      ]),
    );
    // The FIRST role wins per @vela/auth-reactive's roleCell
    // convention; requireRole scans in order and stops at the first
    // MATCHING entry — asking for "viewer" here still hits the
    // second occurrence and allows. This test pins that behavior.
    expect(requireRole(runtime, "admin")(fakeMatch("/x")).kind).toBe("allow");
    expect(requireRole(runtime, "viewer")(fakeMatch("/x")).kind).toBe("allow");
  });

  it("redirects to /login when unauthenticated (no claims list to inspect)", () => {
    const runtime = new FakeRuntime();
    const guard = requireRole(runtime, "admin");
    const outcome = guard(fakeMatch("/x"));
    expect(outcome).toEqual({
      kind: "redirect",
      to: "/login?next=%2Fx",
    });
  });

  it("denies when the principal has no claims list", () => {
    const runtime = new FakeRuntime(makePrincipal("alice", undefined));
    const guard = requireRole(runtime, "admin");
    const outcome = guard(fakeMatch("/x"));
    expect(outcome.kind).toBe("deny");
    if (outcome.kind === "deny") {
      expect(outcome.reason).toMatch(/no claims list/);
    }
  });

  it("denies when the principal's role does not match", () => {
    const runtime = new FakeRuntime(
      makePrincipal("alice", [
        { uri: VELA_ROLE_CLAIM_URI, value: "viewer" },
      ]),
    );
    const guard = requireRole(runtime, "admin");
    const outcome = guard(fakeMatch("/x"));
    expect(outcome.kind).toBe("deny");
    if (outcome.kind === "deny") {
      expect(outcome.reason).toMatch(/does not carry role 'admin'/);
    }
  });

  it("composes with Router: wrong role denies, right role allows", async () => {
    const runtime = new FakeRuntime(
      makePrincipal("alice", [
        { uri: VELA_ROLE_CLAIM_URI, value: "viewer" },
      ]),
    );
    const r = new Router({
      routes: [
        {
          pattern: "/admin",
          guard: requireRole(runtime, "admin"),
        },
      ],
    });
    const cell = r.currentRoute();
    const events: RouterEvent[] = [];
    r.subscribe((e) => events.push(e));

    await r.navigate("/admin");
    expect(cell.get()).toBeNull(); // deny → no commit
    expect(events.find((e) => e.type === "guard-denied")).toBeDefined();

    // Now upgrade the principal and retry.
    runtime.set(
      makePrincipal("alice", [
        { uri: VELA_ROLE_CLAIM_URI, value: "admin" },
      ]),
    );
    await r.navigate("/admin");
    expect(cell.get()?.pattern).toBe("/admin");
    cell.dispose();
  });
});
