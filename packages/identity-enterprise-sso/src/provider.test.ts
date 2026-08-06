import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createSamlProvider } from "./provider.js";

// happy-dom's `window.location.assign` triggers a real navigation
// which vitest can't roll back; we stub it before each test.
let assignedUrls: string[] = [];

beforeEach(() => {
  assignedUrls = [];
  const stub = vi.fn((url: string) => {
    assignedUrls.push(url);
  });
  // Replace `assign` on location without redefining `href` — happy-dom
  // permits `assign` to be a plain method.
  Object.defineProperty(window.location, "assign", {
    configurable: true,
    writable: true,
    value: stub,
  });
});

afterEach(() => {
  vi.restoreAllMocks();
  document.body.innerHTML = "";
  // Remove any principal-seeding tag the tests added.
  const el = document.getElementById("__vela_principal__");
  if (el) el.remove();
  const custom = document.getElementById("__vela_principal_custom__");
  if (custom) custom.remove();
});

function encodePayload(payload: { provider: string }): number[] {
  return Array.from(new TextEncoder().encode(JSON.stringify(payload)));
}

describe("authenticate — SAML redirect flow", () => {
  it("navigates to /identity/saml/{provider}/login on success", async () => {
    const p = createSamlProvider();
    await p.authenticate({
      method: "saml",
      payload: encodePayload({ provider: "okta" }),
    });
    expect(assignedUrls).toEqual(["/identity/saml/okta/login"]);
  });

  it("honors a custom baseUrl", async () => {
    const p = createSamlProvider({ baseUrl: "/app/identity/saml" });
    await p.authenticate({
      method: "saml",
      payload: encodePayload({ provider: "azure-corp" }),
    });
    expect(assignedUrls).toEqual([
      "/app/identity/saml/azure-corp/login",
    ]);
  });

  it("URL-encodes the provider name so a bad tag can't smuggle a path", async () => {
    const p = createSamlProvider();
    await p.authenticate({
      method: "saml",
      payload: encodePayload({ provider: "okta/../admin" }),
    });
    expect(assignedUrls[0]).toBe("/identity/saml/okta%2F..%2Fadmin/login");
  });

  it("returns unsupported-method for non-saml requests", async () => {
    const p = createSamlProvider();
    const r = await p.authenticate({
      method: "passkey",
      payload: [],
    });
    expect(r.tag).toBe("err");
    if (r.tag === "err") expect(r.val.tag).toBe("unsupported-method");
    expect(assignedUrls).toEqual([]);
  });

  it("returns invalid-credentials on malformed payload", async () => {
    const p = createSamlProvider();
    const r = await p.authenticate({
      method: "saml",
      payload: Array.from(new TextEncoder().encode("not-json")),
    });
    expect(r.tag).toBe("err");
    if (r.tag === "err") expect(r.val.tag).toBe("invalid-credentials");
    expect(assignedUrls).toEqual([]);
  });

  it("rejects payloads missing `provider`", async () => {
    const p = createSamlProvider();
    const r = await p.authenticate({
      method: "saml",
      payload: Array.from(new TextEncoder().encode("{}")),
    });
    expect(r.tag).toBe("err");
    if (r.tag === "err") expect(r.val.tag).toBe("invalid-credentials");
    expect(assignedUrls).toEqual([]);
  });
});

describe("currentPrincipal — reads seeded state", () => {
  it("returns undefined when no principal tag is present", () => {
    const p = createSamlProvider();
    expect(p.currentPrincipal()).toBeUndefined();
  });

  it("parses the JSON payload from the default tag id", () => {
    const el = document.createElement("script");
    el.type = "application/json";
    el.id = "__vela_principal__";
    el.textContent = JSON.stringify({
      id: "alice@example.com",
      kind: { tag: "human-user" },
      issuer: "saml:https://idp.example.com/metadata",
      claims: [
        { uri: "https://schemas.vela.dev/email", value: "alice@example.com" },
      ],
    });
    document.body.appendChild(el);

    const p = createSamlProvider();
    const principal = p.currentPrincipal();
    expect(principal).toBeDefined();
    expect(principal?.id).toBe("alice@example.com");
    expect(principal?.issuer).toBe("saml:https://idp.example.com/metadata");
  });

  it("honors a custom tag id", () => {
    const el = document.createElement("script");
    el.type = "application/json";
    el.id = "__vela_principal_custom__";
    el.textContent = JSON.stringify({
      id: "bob",
      kind: { tag: "human-user" },
      issuer: "saml:x",
      claims: undefined,
    });
    document.body.appendChild(el);

    const p = createSamlProvider({
      principalTagId: "__vela_principal_custom__",
    });
    expect(p.currentPrincipal()?.id).toBe("bob");
  });

  it("returns undefined on malformed JSON (fail-closed)", () => {
    const el = document.createElement("script");
    el.type = "application/json";
    el.id = "__vela_principal__";
    el.textContent = "{ this is not json";
    document.body.appendChild(el);

    const p = createSamlProvider();
    expect(p.currentPrincipal()).toBeUndefined();
  });

  it("returns undefined on empty tag body", () => {
    const el = document.createElement("script");
    el.type = "application/json";
    el.id = "__vela_principal__";
    el.textContent = "";
    document.body.appendChild(el);

    const p = createSamlProvider();
    expect(p.currentPrincipal()).toBeUndefined();
  });
});

describe("refresh", () => {
  it("returns the seeded principal when authenticated", async () => {
    const el = document.createElement("script");
    el.type = "application/json";
    el.id = "__vela_principal__";
    el.textContent = JSON.stringify({
      id: "alice",
      kind: { tag: "human-user" },
      issuer: "saml:x",
      claims: undefined,
    });
    document.body.appendChild(el);
    const p = createSamlProvider();
    const r = await p.refresh();
    expect(r.tag).toBe("ok");
    if (r.tag === "ok") expect(r.val.id).toBe("alice");
  });

  it("returns not-authenticated when no principal is seeded", async () => {
    const p = createSamlProvider();
    const r = await p.refresh();
    expect(r.tag).toBe("err");
    if (r.tag === "err") expect(r.val.tag).toBe("not-authenticated");
  });
});

describe("logout", () => {
  it("POSTs to /identity/saml/logout with credentials included", async () => {
    const fetchMock = vi.fn(async () => new Response(null, { status: 204 }));
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (globalThis as any).fetch = fetchMock;

    const p = createSamlProvider();
    const r = await p.logout();
    expect(r.tag).toBe("ok");
    expect(fetchMock).toHaveBeenCalledOnce();
    const [url, init] = fetchMock.mock.calls[0]!;
    expect(url).toBe("/identity/saml/logout");
    expect((init as RequestInit).method).toBe("POST");
    expect((init as RequestInit).credentials).toBe("include");
  });

  it("returns provider-unavailable on network failure", async () => {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (globalThis as any).fetch = vi.fn(async () => {
      throw new Error("boom");
    });
    const p = createSamlProvider();
    const r = await p.logout();
    expect(r.tag).toBe("err");
    if (r.tag === "err") expect(r.val.tag).toBe("provider-unavailable");
  });

  it("returns internal on non-2xx status", async () => {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (globalThis as any).fetch = vi.fn(
      async () => new Response("bad", { status: 500 }),
    );
    const p = createSamlProvider();
    const r = await p.logout();
    expect(r.tag).toBe("err");
    if (r.tag === "err") expect(r.val.tag).toBe("internal");
  });
});
