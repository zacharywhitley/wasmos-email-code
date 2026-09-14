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

describe("IdP-initiated SLO — client-side observation", () => {
  // The Rust `/slo` handler tears down the server session + expires
  // the vela.sid cookie; the browser is redirected back to the app
  // with a `?slo-initiated=1` marker on the URL. This suite covers
  // the JS-side behavior triggered by that marker:
  //
  // - `currentPrincipal()` returns undefined even if the seeded tag
  //   is still in the DOM (the tag is stale — the SP hasn't
  //   re-rendered the page yet).
  // - `refresh()` returns `not-authenticated` on the marker path.
  // - Once the marker's been seen, subsequent calls keep returning
  //   the not-authenticated shape until the provider instance is
  //   discarded (which happens on the next full page load).

  const originalSearch = window.location.search;

  afterEach(() => {
    // happy-dom lets us round-trip the query string via history.
    window.history.replaceState({}, "", `${window.location.pathname}`);
    // Restore the search to whatever it was at test start.
    if (originalSearch) {
      window.history.replaceState(
        {},
        "",
        `${window.location.pathname}${originalSearch}`,
      );
    }
  });

  function seedPrincipal(): void {
    const el = document.createElement("script");
    el.type = "application/json";
    el.id = "__vela_principal__";
    el.textContent = JSON.stringify({
      id: "alice@example.com",
      kind: { tag: "human-user" },
      issuer: "saml:https://idp.example.com/metadata",
      claims: [],
    });
    document.body.appendChild(el);
  }

  it("currentPrincipal returns undefined when ?slo-initiated=1 is on the URL", () => {
    window.history.replaceState({}, "", "/?slo-initiated=1");
    seedPrincipal();
    const p = createSamlProvider({ enableSlo: true });
    expect(p.currentPrincipal()).toBeUndefined();
  });

  it("ignores the marker when enableSlo is false (opt-in default)", () => {
    // The Rust-side SLO endpoint is off by default; the JS marker
    // check must also be off unless the caller opts in. Otherwise a
    // hostile query param could clear a session unexpectedly.
    window.history.replaceState({}, "", "/?slo-initiated=1");
    seedPrincipal();
    const p = createSamlProvider(); // enableSlo defaults to false
    const principal = p.currentPrincipal();
    expect(principal).toBeDefined();
    expect(principal?.id).toBe("alice@example.com");
  });

  it("honors a custom sloInitiatedQueryParam", () => {
    window.history.replaceState({}, "", "/?logged-out=1");
    seedPrincipal();
    const p = createSamlProvider({
      enableSlo: true,
      sloInitiatedQueryParam: "logged-out",
    });
    expect(p.currentPrincipal()).toBeUndefined();
  });

  it("refresh returns not-authenticated on the SLO-initiated URL", async () => {
    window.history.replaceState({}, "", "/?slo-initiated=1");
    seedPrincipal();
    const p = createSamlProvider({ enableSlo: true });
    const r = await p.refresh();
    expect(r.tag).toBe("err");
    if (r.tag === "err") expect(r.val.tag).toBe("not-authenticated");
  });

  it("keeps returning not-authenticated on subsequent calls once the marker was seen", () => {
    window.history.replaceState({}, "", "/?slo-initiated=1");
    seedPrincipal();
    const p = createSamlProvider({ enableSlo: true });
    // First call fires the check.
    expect(p.currentPrincipal()).toBeUndefined();
    // Now flip the URL back to the un-marked state (mimics an SPA
    // that stripped the query param after handling it). The provider
    // instance still remembers.
    window.history.replaceState({}, "", "/");
    expect(p.currentPrincipal()).toBeUndefined();
  });

  it("without the marker, currentPrincipal reads the seeded tag normally", () => {
    // Sanity check: enableSlo on + no marker = default behavior.
    window.history.replaceState({}, "", "/");
    seedPrincipal();
    const p = createSamlProvider({ enableSlo: true });
    const principal = p.currentPrincipal();
    expect(principal).toBeDefined();
    expect(principal?.id).toBe("alice@example.com");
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

describe("logout({ global: true }) — SP-initiated SLO", () => {
  // The 2026-08-08 landing: `logout()` gains an opt-in `{ global: true }`
  // mode that drives SP-initiated SLO. Requires `enableSlo: true` +
  // `samlProvider` set at construction. On success, the JS side POSTs
  // /slo/init, reads the JSON envelope, and hands the browser off to
  // the auto-submit form (which navigates to the IdP's SLO endpoint).
  // On failure of any kind, we FALL BACK to local-only logout so the
  // local session still ends — the user's intent was "sign out".

  // happy-dom lets us stub document.open/write/close via spies.
  let openSpy: ReturnType<typeof vi.fn>;
  let writeSpy: ReturnType<typeof vi.fn>;
  let closeSpy: ReturnType<typeof vi.fn>;
  beforeEach(() => {
    openSpy = vi.fn();
    writeSpy = vi.fn();
    closeSpy = vi.fn();
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (document as any).open = openSpy;
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (document as any).write = writeSpy;
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (document as any).close = closeSpy;
  });

  it("logout({ global: false }) preserves local-only behavior", async () => {
    const fetchMock = vi.fn(async () => new Response(null, { status: 204 }));
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (globalThis as any).fetch = fetchMock;

    const p = createSamlProvider({ enableSlo: true, samlProvider: "okta" });
    const r = await p.logout({ global: false });
    expect(r.tag).toBe("ok");
    // Local path was taken — POST to /logout, NOT /slo/init.
    expect(fetchMock).toHaveBeenCalledOnce();
    expect(fetchMock.mock.calls[0]![0]).toBe("/identity/saml/logout");
  });

  it("logout({ global: true }) POSTs /slo/init and writes the auto-submit HTML", async () => {
    const envelope = {
      binding: "post",
      action_url: "https://idp.example.com/slo",
      request_id: "_lr-abc123",
      form_fields: [
        { name: "SAMLRequest", value: "PHNhbWw=" },
      ],
      auto_submit_html:
        '<!DOCTYPE html><html><body onload="document.forms[0].submit()"><form action="https://idp.example.com/slo" method="POST"><input name="SAMLRequest" value="PHNhbWw="/></form></body></html>',
    };
    const fetchMock = vi.fn(
      async () => new Response(JSON.stringify(envelope), { status: 200 }),
    );
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (globalThis as any).fetch = fetchMock;

    const p = createSamlProvider({ enableSlo: true, samlProvider: "okta" });
    const r = await p.logout({ global: true });

    expect(r.tag).toBe("ok");
    // Correct route.
    expect(fetchMock.mock.calls[0]![0]).toBe(
      "/identity/saml/okta/slo/init",
    );
    // Auto-submit HTML was written into the current document.
    expect(openSpy).toHaveBeenCalledOnce();
    expect(writeSpy).toHaveBeenCalledOnce();
    expect(writeSpy.mock.calls[0]![0]).toBe(envelope.auto_submit_html);
    expect(closeSpy).toHaveBeenCalledOnce();
  });

  it("falls back to local-only logout when enableSlo is false", async () => {
    // A caller passing { global: true } on a provider that never
    // opted into SLO gets local-only teardown + a warning.
    const fetchMock = vi.fn(async () => new Response(null, { status: 204 }));
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (globalThis as any).fetch = fetchMock;

    const p = createSamlProvider({ /* enableSlo defaults false */ });
    const r = await p.logout({ global: true });
    expect(r.tag).toBe("err");
    if (r.tag === "err") {
      expect(r.val.tag).toBe("internal");
      // Warning message is human-readable.
      if (r.val.tag === "internal") {
        expect(r.val.val).toMatch(/SLO fallback/);
      }
    }
    // The local /logout POST fired — the user's session is still gone.
    expect(fetchMock.mock.calls[0]![0]).toBe("/identity/saml/logout");
  });

  it("falls back to local-only when /slo/init returns non-2xx", async () => {
    // Rust-side rejection (session expired, etc.) still tears down
    // the local session client-side.
    let call = 0;
    const fetchMock = vi.fn(async () => {
      call += 1;
      if (call === 1) return new Response("no session", { status: 401 });
      return new Response(null, { status: 204 });
    });
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (globalThis as any).fetch = fetchMock;

    const p = createSamlProvider({ enableSlo: true, samlProvider: "okta" });
    const r = await p.logout({ global: true });
    expect(r.tag).toBe("err");
    if (r.tag === "err") expect(r.val.tag).toBe("internal");
    // Two fetches — /slo/init then the fallback /logout.
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(fetchMock.mock.calls[0]![0]).toContain("/slo/init");
    expect(fetchMock.mock.calls[1]![0]).toBe("/identity/saml/logout");
  });

  it("falls back to local-only when /slo/init throws (network failure)", async () => {
    let call = 0;
    const fetchMock = vi.fn(async () => {
      call += 1;
      if (call === 1) throw new Error("network down");
      return new Response(null, { status: 204 });
    });
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (globalThis as any).fetch = fetchMock;

    const p = createSamlProvider({ enableSlo: true, samlProvider: "okta" });
    const r = await p.logout({ global: true });
    expect(r.tag).toBe("err");
    if (r.tag === "err") expect(r.val.tag).toBe("provider-unavailable");
    // Local /logout still fired.
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(fetchMock.mock.calls[1]![0]).toBe("/identity/saml/logout");
  });

  it("collapses concurrent logout calls into one round-trip", async () => {
    // Two rapid logout() calls MUST fire only one /slo/init POST —
    // otherwise a double-click on "sign out" doubles the SP → IdP
    // round-trip and the second one 401s because the first already
    // tore down the session.
    let resolveFn: ((v: Response) => void) | undefined;
    const envelope = {
      binding: "post",
      action_url: "https://idp.example.com/slo",
      request_id: "_lr-abc",
      form_fields: [],
      auto_submit_html: "<html></html>",
    };
    const fetchMock = vi.fn(
      () =>
        new Promise<Response>((resolve) => {
          resolveFn = resolve;
        }),
    );
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (globalThis as any).fetch = fetchMock;

    const p = createSamlProvider({ enableSlo: true, samlProvider: "okta" });
    const first = p.logout({ global: true });
    const second = p.logout({ global: true });
    // Both callers await the same in-flight promise.
    resolveFn!(new Response(JSON.stringify(envelope), { status: 200 }));
    const [r1, r2] = await Promise.all([first, second]);
    expect(r1.tag).toBe("ok");
    expect(r2.tag).toBe("ok");
    // fetch fired only ONCE — the second logout awaited the first.
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it("URL-encodes the samlProvider name in the /slo/init URL", async () => {
    // Same defense as authenticate — a bad tag can't smuggle a path.
    const envelope = {
      binding: "post",
      action_url: "https://idp.example.com/slo",
      request_id: "_lr-abc",
      form_fields: [],
      auto_submit_html: "<html></html>",
    };
    const fetchMock = vi.fn(
      async () => new Response(JSON.stringify(envelope), { status: 200 }),
    );
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (globalThis as any).fetch = fetchMock;

    const p = createSamlProvider({
      enableSlo: true,
      samlProvider: "okta/../admin",
    });
    await p.logout({ global: true });
    expect(fetchMock.mock.calls[0]![0]).toBe(
      "/identity/saml/okta%2F..%2Fadmin/slo/init",
    );
  });

  it("navigates to the redirect URL when the binding is 'redirect'", async () => {
    const envelope = {
      binding: "redirect",
      action_url: "https://idp.example.com/slo?SAMLRequest=abc",
      request_id: "_lr-abc",
      form_fields: [],
      auto_submit_html: null,
    };
    const fetchMock = vi.fn(
      async () => new Response(JSON.stringify(envelope), { status: 200 }),
    );
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (globalThis as any).fetch = fetchMock;

    const p = createSamlProvider({ enableSlo: true, samlProvider: "okta" });
    const r = await p.logout({ global: true });
    expect(r.tag).toBe("ok");
    // Redirect binding = top-level navigation, not document.write.
    expect(assignedUrls).toEqual([
      "https://idp.example.com/slo?SAMLRequest=abc",
    ]);
    expect(writeSpy).not.toHaveBeenCalled();
  });
});
