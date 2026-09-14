import { describe, expect, it } from "vitest";
import { createLocalProvider, passwordRequest } from "./index.js";
import type { Principal } from "@wasmos/auth";

/** Build a stub `fetch` that returns pre-canned responses per URL. */
function stubFetch(
  handler: (url: string, init?: RequestInit) => Response,
): typeof fetch {
  return async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === "string"
      ? input
      : input instanceof URL
        ? input.href
        : (input as Request).url;
    return handler(url, init);
  };
}

function alice(): Principal {
  return {
    id: "alice",
    kind: { tag: "human-user" },
    issuer: "vela:local",
    claims: undefined,
  };
}

function principalEnvelope(p: Principal): Response {
  return new Response(JSON.stringify({ principal: p }), {
    status: 200,
    headers: { "content-type": "application/json" },
  });
}

describe("authenticate", () => {
  it("posts to /identity/local/login and returns the principal on 200", async () => {
    let sawUrl: string | undefined;
    let sawBody: string | undefined;
    const provider = createLocalProvider({
      fetchFn: stubFetch((url, init) => {
        sawUrl = url;
        sawBody = init?.body as string | undefined;
        return principalEnvelope(alice());
      }),
    });
    const r = await provider.authenticate(
      passwordRequest("alice", "sekret"),
    );
    expect(sawUrl).toBe("/identity/local/login");
    expect(sawBody).toContain(`"username":"alice"`);
    expect(sawBody).toContain(`"password":"sekret"`);
    expect(r.tag).toBe("ok");
    if (r.tag === "ok") expect(r.val.id).toBe("alice");
    expect(provider.currentPrincipal()?.id).toBe("alice");
  });

  it("maps 401 to invalid-credentials", async () => {
    const provider = createLocalProvider({
      fetchFn: stubFetch(() => new Response("", { status: 401 })),
    });
    const r = await provider.authenticate(
      passwordRequest("alice", "nope"),
    );
    expect(r.tag).toBe("err");
    if (r.tag === "err") expect(r.val.tag).toBe("invalid-credentials");
  });

  it("maps 500 to internal", async () => {
    const provider = createLocalProvider({
      fetchFn: stubFetch(() => new Response("", { status: 500 })),
    });
    const r = await provider.authenticate(
      passwordRequest("alice", "sekret"),
    );
    expect(r.tag).toBe("err");
    if (r.tag === "err") expect(r.val.tag).toBe("internal");
  });

  it("maps fetch throw to provider-unavailable", async () => {
    const provider = createLocalProvider({
      fetchFn: (async () => {
        throw new Error("network down");
      }) as unknown as typeof fetch,
    });
    const r = await provider.authenticate(
      passwordRequest("alice", "sekret"),
    );
    expect(r.tag).toBe("err");
    if (r.tag === "err") expect(r.val.tag).toBe("provider-unavailable");
  });

  it("rejects non-password methods with unsupported-method", async () => {
    const provider = createLocalProvider({
      fetchFn: stubFetch(() => new Response("", { status: 200 })),
    });
    const r = await provider.authenticate({
      method: "passkey",
      payload: [],
    });
    expect(r.tag).toBe("err");
    if (r.tag === "err") expect(r.val.tag).toBe("unsupported-method");
  });

  it("rejects a malformed payload with invalid-credentials", async () => {
    const provider = createLocalProvider({
      fetchFn: stubFetch(() => new Response("", { status: 200 })),
    });
    const r = await provider.authenticate({
      method: "password",
      payload: Array.from(new TextEncoder().encode("not-json")),
    });
    expect(r.tag).toBe("err");
    if (r.tag === "err") expect(r.val.tag).toBe("invalid-credentials");
  });
});

describe("currentPrincipal + hydrate", () => {
  it("currentPrincipal is undefined until hydrate", async () => {
    const provider = createLocalProvider({
      fetchFn: stubFetch(() => principalEnvelope(alice())),
    });
    expect(provider.currentPrincipal()).toBeUndefined();
    const p = await provider.hydrate();
    expect(p?.id).toBe("alice");
    expect(provider.currentPrincipal()?.id).toBe("alice");
  });

  it("hydrate caches undefined on 204", async () => {
    const provider = createLocalProvider({
      fetchFn: stubFetch(() => new Response(null, { status: 204 })),
    });
    const p = await provider.hydrate();
    expect(p).toBeUndefined();
    expect(provider.currentPrincipal()).toBeUndefined();
  });

  it("hydrate swallows a network throw and returns undefined", async () => {
    const provider = createLocalProvider({
      fetchFn: (async () => {
        throw new Error("offline");
      }) as unknown as typeof fetch,
    });
    const p = await provider.hydrate();
    expect(p).toBeUndefined();
  });

  it("authenticate seeds the cache without a separate hydrate", async () => {
    const provider = createLocalProvider({
      fetchFn: stubFetch((url) => {
        if (url.endsWith("/login")) return principalEnvelope(alice());
        return new Response("", { status: 404 });
      }),
    });
    expect(provider.currentPrincipal()).toBeUndefined();
    const r = await provider.authenticate(
      passwordRequest("alice", "sekret"),
    );
    expect(r.tag).toBe("ok");
    expect(provider.currentPrincipal()?.id).toBe("alice");
  });
});

describe("refresh", () => {
  it("refreshes the cache from /current on 200", async () => {
    let hits = 0;
    const provider = createLocalProvider({
      fetchFn: stubFetch(() => {
        hits++;
        return principalEnvelope(alice());
      }),
    });
    const r = await provider.refresh();
    expect(r.tag).toBe("ok");
    if (r.tag === "ok") expect(r.val.id).toBe("alice");
    expect(hits).toBe(1);
  });

  it("returns not-authenticated on 204", async () => {
    const provider = createLocalProvider({
      fetchFn: stubFetch(() => new Response(null, { status: 204 })),
    });
    // Seed something so we can prove refresh clears the cache.
    await provider.hydrate();
    const r = await provider.refresh();
    expect(r.tag).toBe("err");
    if (r.tag === "err") expect(r.val.tag).toBe("not-authenticated");
    expect(provider.currentPrincipal()).toBeUndefined();
  });
});

describe("logout", () => {
  it("posts to /identity/local/logout and clears the cache", async () => {
    let sawUrl: string | undefined;
    const provider = createLocalProvider({
      fetchFn: stubFetch((url) => {
        sawUrl = url;
        return new Response(null, { status: 204 });
      }),
    });
    // Seed cache via authenticate.
    const seeded = createLocalProvider({
      fetchFn: stubFetch(() => principalEnvelope(alice())),
    });
    await seeded.authenticate(passwordRequest("alice", "sekret"));
    expect(seeded.currentPrincipal()?.id).toBe("alice");

    const r = await provider.logout();
    expect(sawUrl).toBe("/identity/local/logout");
    expect(r.tag).toBe("ok");
    expect(provider.currentPrincipal()).toBeUndefined();
  });

  it("is idempotent — non-2xx returns ok", async () => {
    const provider = createLocalProvider({
      fetchFn: stubFetch(() => new Response("", { status: 500 })),
    });
    const r = await provider.logout();
    expect(r.tag).toBe("ok");
    expect(provider.currentPrincipal()).toBeUndefined();
  });
});

describe("baseUrl prefixing", () => {
  it("prefixes routes with the configured baseUrl", async () => {
    let sawUrl: string | undefined;
    const provider = createLocalProvider({
      baseUrl: "http://api.example.test",
      fetchFn: stubFetch((url) => {
        sawUrl = url;
        return principalEnvelope(alice());
      }),
    });
    await provider.hydrate();
    expect(sawUrl).toBe("http://api.example.test/identity/local/current");
  });
});
