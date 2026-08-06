import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  __resetForTests,
  installAuth,
  updatePrincipal,
} from "@wasmos/auth";
import type { Principal } from "@wasmos/auth";
import {
  buildAuthorizeUrl,
  createOidcProvider,
  encodePayload,
} from "./index.js";

function samplePrincipal(): Principal {
  return {
    id: "sub-1",
    kind: { tag: "human-user" },
    issuer: "oidc:https://accounts.google.com",
    claims: [
      { uri: "https://schemas.vela.dev/email", value: "u@example.com" },
    ],
  };
}

beforeEach(() => {
  __resetForTests();
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("buildAuthorizeUrl", () => {
  it("assembles /identity/oidc/{provider}/authorize", () => {
    expect(buildAuthorizeUrl("/identity/oidc", { provider: "google" })).toBe(
      "/identity/oidc/google/authorize",
    );
  });

  it("url-encodes return_to", () => {
    const url = buildAuthorizeUrl("/identity/oidc", {
      provider: "auth0",
      returnTo: "/app?next=1&x=y",
    });
    expect(url).toBe(
      "/identity/oidc/auth0/authorize?return_to=%2Fapp%3Fnext%3D1%26x%3Dy",
    );
  });

  it("normalizes a trailing-slash baseUrl", () => {
    expect(buildAuthorizeUrl("/identity/oidc/", { provider: "google" })).toBe(
      "/identity/oidc/google/authorize",
    );
  });
});

describe("authenticate", () => {
  it("navigates the browser to the OP authorize route", async () => {
    const navigate = vi.fn();
    const p = createOidcProvider({ navigate });
    // Fire and don't await (would hang on a real navigate).
    void p.authenticate({
      method: "oidc",
      payload: encodePayload({ provider: "google" }),
    });
    // Navigate was called synchronously by authenticate → loginWith.
    await new Promise((r) => setTimeout(r, 0));
    expect(navigate).toHaveBeenCalledOnce();
    expect(navigate.mock.calls[0]?.[0]).toBe(
      "/identity/oidc/google/authorize",
    );
  });

  it("propagates return_to on the authorize URL", async () => {
    const navigate = vi.fn();
    const p = createOidcProvider({ navigate });
    void p.authenticate({
      method: "oidc",
      payload: encodePayload({ provider: "auth0", returnTo: "/app" }),
    });
    await new Promise((r) => setTimeout(r, 0));
    expect(navigate).toHaveBeenCalledOnce();
    expect(navigate.mock.calls[0]?.[0]).toBe(
      "/identity/oidc/auth0/authorize?return_to=%2Fapp",
    );
  });

  it("refuses an unsupported method", async () => {
    const navigate = vi.fn();
    const p = createOidcProvider({ navigate });
    const r = await p.authenticate({
      method: "saml",
      payload: encodePayload({ provider: "google" }),
    });
    expect(navigate).not.toHaveBeenCalled();
    expect(r.tag).toBe("err");
    if (r.tag === "err") {
      expect(r.val.tag).toBe("unsupported-method");
    }
  });

  it("refuses a malformed payload", async () => {
    const navigate = vi.fn();
    const p = createOidcProvider({ navigate });
    const r = await p.authenticate({
      method: "oidc",
      payload: Array.from(new TextEncoder().encode("not-json")),
    });
    expect(navigate).not.toHaveBeenCalled();
    expect(r.tag).toBe("err");
  });
});

describe("currentPrincipal", () => {
  it("returns the value seeded via @wasmos/auth", () => {
    const p = createOidcProvider();
    // Seed via installAuth (mirroring the app-boot flow the
    // Rust callback sets up when it 302s back into the SPA).
    installAuth({
      provider: {
        identity: {
          authenticate: async () => ({ tag: "err", val: { tag: "not-authenticated" } }),
          currentPrincipal: samplePrincipal,
          refresh: async () => ({ tag: "err", val: { tag: "not-authenticated" } }),
          logout: async () => ({ tag: "ok" }),
        },
        authorization: {
          authorize: async () => ({
            tag: "ok",
            val: {
              effect: "allow",
              policy: "test",
              reason: "test",
              obligations: [],
              grant: undefined,
            },
          }),
          derive: async () => ({ tag: "err", val: { tag: "delegation-refused", val: "no" } }),
        },
      },
    });
    expect(p.currentPrincipal()).toEqual(samplePrincipal());
  });

  it("returns undefined when the runtime has no principal seeded", () => {
    const p = createOidcProvider();
    expect(p.currentPrincipal()).toBeUndefined();
  });
});

describe("refresh", () => {
  it("without principalUrl returns the cached principal", async () => {
    updatePrincipal(samplePrincipal());
    const p = createOidcProvider();
    const r = await p.refresh();
    expect(r.tag).toBe("ok");
    if (r.tag === "ok") {
      expect(r.val.id).toBe("sub-1");
    }
  });

  it("without principalUrl and no seed returns not-authenticated", async () => {
    const p = createOidcProvider();
    const r = await p.refresh();
    expect(r.tag).toBe("err");
    if (r.tag === "err") {
      expect(r.val.tag).toBe("not-authenticated");
    }
  });

  it("with principalUrl re-fetches on demand and updates the cache", async () => {
    const fetchImpl = vi.fn().mockResolvedValue(
      new Response(JSON.stringify(samplePrincipal()), { status: 200 }),
    );
    const p = createOidcProvider({
      principalUrl: "/api/me",
      fetchImpl: fetchImpl as unknown as typeof fetch,
    });
    const r = await p.refresh();
    expect(fetchImpl).toHaveBeenCalledWith("/api/me", { credentials: "same-origin" });
    expect(r.tag).toBe("ok");
    if (r.tag === "ok") {
      expect(r.val.id).toBe("sub-1");
    }
  });

  it("with principalUrl and 401 clears the cache", async () => {
    updatePrincipal(samplePrincipal());
    const fetchImpl = vi.fn().mockResolvedValue(new Response("", { status: 401 }));
    const p = createOidcProvider({
      principalUrl: "/api/me",
      fetchImpl: fetchImpl as unknown as typeof fetch,
    });
    const r = await p.refresh();
    expect(r.tag).toBe("err");
    if (r.tag === "err") {
      expect(r.val.tag).toBe("not-authenticated");
    }
  });
});

describe("logout", () => {
  it("POSTs /identity/oidc/logout and clears the cache", async () => {
    updatePrincipal(samplePrincipal());
    const fetchImpl = vi.fn().mockResolvedValue(new Response("", { status: 204 }));
    const p = createOidcProvider({
      fetchImpl: fetchImpl as unknown as typeof fetch,
    });
    const r = await p.logout();
    expect(fetchImpl).toHaveBeenCalledWith("/identity/oidc/logout", {
      method: "POST",
      credentials: "same-origin",
    });
    expect(r.tag).toBe("ok");
  });

  it("clears the local cache even when the network request fails", async () => {
    updatePrincipal(samplePrincipal());
    const fetchImpl = vi.fn().mockRejectedValue(new Error("network down"));
    const p = createOidcProvider({
      fetchImpl: fetchImpl as unknown as typeof fetch,
    });
    const r = await p.logout();
    expect(r.tag).toBe("err");
    // Client should now see itself as signed out — the intent-was-logout
    // pattern.
    const cp = p.currentPrincipal();
    expect(cp).toBeUndefined();
  });
});

describe("encodePayload", () => {
  it("round-trips through JSON UTF-8", () => {
    const bytes = encodePayload({ provider: "google", returnTo: "/app" });
    const text = new TextDecoder().decode(new Uint8Array(bytes));
    expect(JSON.parse(text)).toEqual({ provider: "google", returnTo: "/app" });
  });
});
