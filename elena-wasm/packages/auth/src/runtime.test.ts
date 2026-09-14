import { afterEach, describe, expect, it } from "vitest";
import {
  __resetForTests,
  getPrincipal,
  getProvider,
  installAuth,
  require as requireCap,
  subscribe,
  updatePrincipal,
  useAuth,
} from "./runtime.js";
import type {
  AuthorizationProvider,
  IdentityProvider,
} from "./provider.js";
import type {
  AuthorizationDecision,
  AuthorizationRequest,
  Principal,
} from "./types.js";

function makePrincipal(id: string): Principal {
  return {
    id,
    kind: { tag: "human-user" },
    issuer: "vela:test",
    claims: undefined,
  };
}

class FakeIdentity implements IdentityProvider {
  constructor(private p: Principal | undefined) {}
  async authenticate() {
    return { tag: "ok" as const, val: this.p! };
  }
  currentPrincipal() {
    return this.p;
  }
  async refresh() {
    return { tag: "ok" as const, val: this.p! };
  }
  async logout() {
    this.p = undefined;
    return { tag: "ok" as const };
  }
}

class FakeAuthz implements AuthorizationProvider {
  constructor(
    private rule: (
      req: AuthorizationRequest,
    ) => "allow" | "deny" = () => "allow",
  ) {}
  async authorize(req: AuthorizationRequest) {
    const effect = this.rule(req);
    const decision: AuthorizationDecision = {
      effect,
      policy: "fake",
      reason: effect === "allow" ? "fake allow" : "fake deny",
      obligations: [],
      grant: undefined,
    };
    return { tag: "ok" as const, val: decision };
  }
  async derive() {
    return {
      tag: "err" as const,
      val: { tag: "internal" as const, val: "not supported by FakeAuthz" },
    };
  }
}

afterEach(() => __resetForTests());

describe("installAuth", () => {
  it("registers the provider bundle + seeds the principal", () => {
    const p = makePrincipal("alice");
    installAuth({
      provider: {
        identity: new FakeIdentity(p),
        authorization: new FakeAuthz(),
      },
    });
    expect(getPrincipal()).toEqual(p);
    expect(getProvider()).not.toBeNull();
  });

  it("second call replaces the registered bundle (vela dev --as swap)", () => {
    installAuth({
      provider: {
        identity: new FakeIdentity(makePrincipal("alice")),
        authorization: new FakeAuthz(),
      },
    });
    expect(getPrincipal()?.id).toBe("alice");

    installAuth({
      provider: {
        identity: new FakeIdentity(makePrincipal("bob")),
        authorization: new FakeAuthz(),
      },
    });
    expect(getPrincipal()?.id).toBe("bob");
  });

  it("no identity provider is fine — accessor returns undefined", () => {
    installAuth({ provider: { authorization: new FakeAuthz() } });
    expect(getPrincipal()).toBeUndefined();
  });
});

describe("subscribe", () => {
  it("fires on installAuth", () => {
    let n = 0;
    subscribe(() => n++);
    installAuth({
      provider: {
        identity: new FakeIdentity(makePrincipal("alice")),
        authorization: new FakeAuthz(),
      },
    });
    expect(n).toBe(1);
  });

  it("fires on updatePrincipal", () => {
    installAuth({
      provider: {
        identity: new FakeIdentity(makePrincipal("alice")),
        authorization: new FakeAuthz(),
      },
    });
    let n = 0;
    subscribe(() => n++);
    updatePrincipal(makePrincipal("carol"));
    expect(n).toBe(1);
    expect(getPrincipal()?.id).toBe("carol");
  });

  it("unsubscribe stops notifications", () => {
    let n = 0;
    const off = subscribe(() => n++);
    off();
    updatePrincipal(makePrincipal("alice"));
    expect(n).toBe(0);
  });
});

describe("useAuth().authorize", () => {
  it("dispatches to the installed provider", async () => {
    installAuth({
      provider: {
        identity: new FakeIdentity(makePrincipal("alice")),
        authorization: new FakeAuthz(() => "allow"),
      },
    });
    const outcome = await useAuth().authorize("document.read", "doc-1");
    expect(outcome.allow).toBe(true);
    expect(outcome.decision?.policy).toBe("fake");
  });

  it("returns allow=false + error when no provider is installed", async () => {
    const outcome = await useAuth().authorize("document.read", "doc-1");
    expect(outcome.allow).toBe(false);
    expect(outcome.error).toContain("no auth provider");
  });

  it("returns allow=false + error when no principal is present", async () => {
    installAuth({ provider: { authorization: new FakeAuthz() } });
    const outcome = await useAuth().authorize("document.read", "doc-1");
    expect(outcome.allow).toBe(false);
    expect(outcome.error).toContain("no authenticated principal");
  });
});

describe("require (presentational-only gate)", () => {
  it("starts fail-closed, becomes allowed on settle", async () => {
    installAuth({
      provider: {
        identity: new FakeIdentity(makePrincipal("alice")),
        authorization: new FakeAuthz(() => "allow"),
      },
    });
    const d = requireCap("document.read", "doc-1");
    expect(d.allowed).toBe(false); // fail-closed until settle
    await d.settled;
    expect(d.allowed).toBe(true);
    expect(d.reason).toBe("fake allow");
  });

  it("stays fail-closed on deny", async () => {
    installAuth({
      provider: {
        identity: new FakeIdentity(makePrincipal("alice")),
        authorization: new FakeAuthz(() => "deny"),
      },
    });
    const d = requireCap("document.write", "doc-1");
    await d.settled;
    expect(d.allowed).toBe(false);
    expect(d.reason).toBe("fake deny");
  });
});
