import { describe, expect, it, vi } from "vitest";
import { createPasskeyProvider } from "./index.js";
import { base64urlEncode } from "./encoding.js";

// ---------------------------------------------------------------------
// Mock harness
// ---------------------------------------------------------------------
//
// The provider drives two boundaries — `fetch` (talks to the passkey
// server) and `navigator.credentials` (talks to the authenticator).
// Every test wires both. See test bodies for the specific scenario
// each one exercises.

interface MockFetchResponse {
  url: string;
  body: unknown;
}

function mockFetch(
  routes: Record<string, { status: number; body: unknown }>,
): { fn: typeof fetch; calls: MockFetchResponse[] } {
  const calls: MockFetchResponse[] = [];
  const fn = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    let bodyJson: unknown;
    if (typeof init?.body === "string") {
      try {
        bodyJson = JSON.parse(init.body);
      } catch {
        bodyJson = init.body;
      }
    }
    calls.push({ url, body: bodyJson });
    const route = routes[url];
    if (!route) {
      return new Response(JSON.stringify({ error: "no route" }), {
        status: 500,
        headers: { "content-type": "application/json" },
      });
    }
    return new Response(JSON.stringify(route.body), {
      status: route.status,
      headers: { "content-type": "application/json" },
    });
  });
  return { fn: fn as unknown as typeof fetch, calls };
}

/** Build a fake ArrayBuffer from a string label. */
function ab(label: string): ArrayBuffer {
  const enc = new TextEncoder().encode(label);
  return enc.buffer.slice(
    enc.byteOffset,
    enc.byteOffset + enc.byteLength,
  ) as ArrayBuffer;
}

/** Build a mock `PublicKeyCredential` shaped for
 * `AuthenticatorAssertionResponse`. */
function mockAssertionCredential(): PublicKeyCredential {
  const resp = {
    authenticatorData: ab("authData"),
    clientDataJSON: ab("clientData"),
    signature: ab("sig"),
    userHandle: ab("uh"),
  };
  return {
    id: "cred-id-b64url",
    rawId: ab("rawId"),
    type: "public-key",
    response: resp as unknown as AuthenticatorResponse,
    getClientExtensionResults: () => ({}),
    // Fields required by TypeScript's DOM lib but not read by our code.
    authenticatorAttachment: "platform",
  } as unknown as PublicKeyCredential;
}

/** Build a mock `PublicKeyCredential` shaped for
 * `AuthenticatorAttestationResponse`. */
function mockAttestationCredential(): PublicKeyCredential {
  const resp = {
    attestationObject: ab("attest"),
    clientDataJSON: ab("clientData"),
  };
  return {
    id: "cred-id-b64url",
    rawId: ab("rawId"),
    type: "public-key",
    response: resp as unknown as AuthenticatorResponse,
    getClientExtensionResults: () => ({}),
    authenticatorAttachment: "platform",
  } as unknown as PublicKeyCredential;
}

function mockCredentialsContainer(overrides: {
  create?: (opts: unknown) => Promise<PublicKeyCredential | null>;
  get?: (opts: unknown) => Promise<PublicKeyCredential | null>;
}): CredentialsContainer {
  return {
    create: overrides.create ??
      (async () => mockAttestationCredential()),
    get: overrides.get ?? (async () => mockAssertionCredential()),
    // Not called by our code — fill with rejecting stubs so an
    // accidental invocation is loud.
    preventSilentAccess: () => Promise.reject(new Error("not implemented")),
    store: () => Promise.reject(new Error("not implemented")),
  } as unknown as CredentialsContainer;
}

// ---------------------------------------------------------------------
// register()
// ---------------------------------------------------------------------

describe("register()", () => {
  it("drives /register/begin -> credentials.create -> /register/finish", async () => {
    const { fn: fetchFn, calls } = mockFetch({
      "/identity/passkeys/register/begin": {
        status: 200,
        body: {
          reg_challenge_id: "reg-1",
          challenge: {
            publicKey: {
              challenge: base64urlEncode(ab("chal")),
              rp: { id: "localhost", name: "Test" },
              user: {
                id: base64urlEncode(ab("user-id")),
                name: "alice",
                displayName: "alice",
              },
              pubKeyCredParams: [],
            },
          },
        },
      },
      "/identity/passkeys/register/finish": {
        status: 200,
        body: { status: "registered", username: "alice" },
      },
    });
    const credCreate = vi.fn(async () => mockAttestationCredential());
    const provider = createPasskeyProvider({
      rpId: "localhost",
      fetch: fetchFn,
      credentials: mockCredentialsContainer({ create: credCreate }),
    });

    const result = await provider.register({ username: "alice" });
    expect(result.tag).toBe("ok");
    expect(credCreate).toHaveBeenCalledTimes(1);
    expect(calls).toHaveLength(2);
    expect(calls[0]?.url).toBe("/identity/passkeys/register/begin");
    expect(calls[1]?.url).toBe("/identity/passkeys/register/finish");
    const finishBody = calls[1]?.body as {
      reg_challenge_id: string;
      credential: { rawId: string; response: { attestationObject: string } };
    };
    expect(finishBody.reg_challenge_id).toBe("reg-1");
    // ArrayBuffer field was base64url-encoded on the wire.
    expect(typeof finishBody.credential.rawId).toBe("string");
    expect(finishBody.credential.rawId).toMatch(/^[A-Za-z0-9_-]+$/);
  });

  it("surfaces a provider-unavailable error when /register/begin 500s", async () => {
    const { fn: fetchFn } = mockFetch({
      "/identity/passkeys/register/begin": {
        status: 500,
        body: { error: "boom" },
      },
    });
    const provider = createPasskeyProvider({
      rpId: "localhost",
      fetch: fetchFn,
      credentials: mockCredentialsContainer({}),
    });
    const r = await provider.register({ username: "alice" });
    expect(r.tag).toBe("err");
    if (r.tag === "err") {
      expect(r.val.tag).toBe("provider-unavailable");
    }
  });

  it("surfaces an internal error when navigator.credentials.create throws", async () => {
    const { fn: fetchFn } = mockFetch({
      "/identity/passkeys/register/begin": {
        status: 200,
        body: {
          reg_challenge_id: "reg-1",
          challenge: {
            publicKey: {
              challenge: base64urlEncode(ab("chal")),
              rp: { id: "localhost", name: "T" },
              user: { id: base64urlEncode(ab("u")), name: "a", displayName: "a" },
              pubKeyCredParams: [],
            },
          },
        },
      },
    });
    const provider = createPasskeyProvider({
      rpId: "localhost",
      fetch: fetchFn,
      credentials: mockCredentialsContainer({
        create: async () => {
          throw new DOMException("user cancelled", "NotAllowedError");
        },
      }),
    });
    const r = await provider.register({ username: "alice" });
    expect(r.tag).toBe("err");
    if (r.tag === "err") {
      expect(r.val.tag).toBe("internal");
      expect(r.val.val).toContain("NotAllowedError");
    }
  });

  it("returns unsupported-method when navigator.credentials is unavailable", async () => {
    const provider = createPasskeyProvider({
      rpId: "localhost",
      fetch: mockFetch({}).fn,
      credentials: undefined as unknown as CredentialsContainer,
    });
    const r = await provider.register({ username: "alice" });
    expect(r.tag).toBe("err");
    if (r.tag === "err") expect(r.val.tag).toBe("unsupported-method");
  });
});

// ---------------------------------------------------------------------
// authenticate()
// ---------------------------------------------------------------------

describe("authenticate()", () => {
  it("drives /assert/begin -> credentials.get -> /assert/finish and returns a Principal", async () => {
    const { fn: fetchFn, calls } = mockFetch({
      "/identity/passkeys/assert/begin": {
        status: 200,
        body: {
          auth_challenge_id: "auth-1",
          challenge: {
            publicKey: {
              challenge: base64urlEncode(ab("chal")),
              rpId: "localhost",
              allowCredentials: [
                { id: base64urlEncode(ab("cred-1")), type: "public-key" },
              ],
            },
          },
        },
      },
      "/identity/passkeys/assert/finish": {
        status: 200,
        body: {
          session_token: "token-abc",
          expires_at_ms: 1_700_000_003_600_000,
          principal_id: "alice",
        },
      },
    });
    const provider = createPasskeyProvider({
      rpId: "vela.dev",
      fetch: fetchFn,
      credentials: mockCredentialsContainer({}),
    });
    const payload = new TextEncoder().encode(
      JSON.stringify({ username: "alice" }),
    );
    const r = await provider.authenticate({
      method: "passkey",
      payload: Array.from(payload),
    });
    expect(r.tag).toBe("ok");
    if (r.tag === "ok") {
      const p = r.val;
      expect(p.id).toBe("alice");
      expect(p.kind).toEqual({ tag: "human-user" });
      expect(p.issuer).toBe("passkeys:vela.dev");
      expect(p.claims).toBeDefined();
      const claims = p.claims ?? [];
      expect(
        claims.find((c) => c.uri === "session_expires_at_ms")?.value,
      ).toBe(String(1_700_000_003_600_000));
    }
    expect(calls.map((c) => c.url)).toEqual([
      "/identity/passkeys/assert/begin",
      "/identity/passkeys/assert/finish",
    ]);
  });

  it("caches the principal on currentPrincipal after a successful sign-in", async () => {
    const { fn: fetchFn } = mockFetch({
      "/identity/passkeys/assert/begin": {
        status: 200,
        body: {
          auth_challenge_id: "auth-1",
          challenge: {
            publicKey: { challenge: base64urlEncode(ab("chal")) },
          },
        },
      },
      "/identity/passkeys/assert/finish": {
        status: 200,
        body: {
          session_token: "token-abc",
          expires_at_ms: 1_700_000_003_600_000,
          principal_id: "bob",
        },
      },
    });
    const provider = createPasskeyProvider({
      rpId: "vela.dev",
      fetch: fetchFn,
      credentials: mockCredentialsContainer({}),
    });
    expect(provider.currentPrincipal()).toBeUndefined();
    const payload = new TextEncoder().encode(
      JSON.stringify({ username: "bob" }),
    );
    await provider.authenticate({
      method: "passkey",
      payload: Array.from(payload),
    });
    expect(provider.currentPrincipal()?.id).toBe("bob");
  });

  it("rejects a non-'passkey' method with unsupported-method", async () => {
    const provider = createPasskeyProvider({
      rpId: "vela.dev",
      fetch: mockFetch({}).fn,
      credentials: mockCredentialsContainer({}),
    });
    const r = await provider.authenticate({
      method: "oidc-authorization-code",
      payload: [],
    });
    expect(r.tag).toBe("err");
    if (r.tag === "err") expect(r.val.tag).toBe("unsupported-method");
  });

  it("returns unknown-principal on a 404 at /assert/begin", async () => {
    const { fn: fetchFn } = mockFetch({
      "/identity/passkeys/assert/begin": {
        status: 404,
        body: { error: "no credentials for username" },
      },
    });
    const provider = createPasskeyProvider({
      rpId: "vela.dev",
      fetch: fetchFn,
      credentials: mockCredentialsContainer({}),
    });
    const payload = new TextEncoder().encode(
      JSON.stringify({ username: "ghost" }),
    );
    const r = await provider.authenticate({
      method: "passkey",
      payload: Array.from(payload),
    });
    expect(r.tag).toBe("err");
    if (r.tag === "err") {
      expect(r.val.tag).toBe("unknown-principal");
      expect(r.val.val).toBe("ghost");
    }
  });

  it("returns invalid-credentials on a 401 at /assert/finish", async () => {
    const { fn: fetchFn } = mockFetch({
      "/identity/passkeys/assert/begin": {
        status: 200,
        body: {
          auth_challenge_id: "auth-1",
          challenge: {
            publicKey: { challenge: base64urlEncode(ab("chal")) },
          },
        },
      },
      "/identity/passkeys/assert/finish": {
        status: 401,
        body: { error: "assertion failed" },
      },
    });
    const provider = createPasskeyProvider({
      rpId: "vela.dev",
      fetch: fetchFn,
      credentials: mockCredentialsContainer({}),
    });
    const payload = new TextEncoder().encode(
      JSON.stringify({ username: "alice" }),
    );
    const r = await provider.authenticate({
      method: "passkey",
      payload: Array.from(payload),
    });
    expect(r.tag).toBe("err");
    if (r.tag === "err") expect(r.val.tag).toBe("invalid-credentials");
  });

  it("returns invalid-credentials when the payload is missing 'username'", async () => {
    const provider = createPasskeyProvider({
      rpId: "vela.dev",
      fetch: mockFetch({}).fn,
      credentials: mockCredentialsContainer({}),
    });
    const payload = new TextEncoder().encode(JSON.stringify({}));
    const r = await provider.authenticate({
      method: "passkey",
      payload: Array.from(payload),
    });
    expect(r.tag).toBe("err");
    if (r.tag === "err") {
      expect(r.val.tag).toBe("invalid-credentials");
      expect(r.val.val).toContain("missing string 'username'");
    }
  });
});

// ---------------------------------------------------------------------
// refresh() + logout()
// ---------------------------------------------------------------------

describe("refresh() + logout()", () => {
  it("refresh returns not-authenticated when no principal is cached", async () => {
    const provider = createPasskeyProvider({
      rpId: "vela.dev",
      fetch: mockFetch({}).fn,
      credentials: mockCredentialsContainer({}),
    });
    const r = await provider.refresh();
    expect(r.tag).toBe("err");
    if (r.tag === "err") expect(r.val.tag).toBe("not-authenticated");
  });

  it("refresh is idempotent when a principal IS cached", async () => {
    const { fn: fetchFn } = mockFetch({
      "/identity/passkeys/assert/begin": {
        status: 200,
        body: {
          auth_challenge_id: "auth-1",
          challenge: {
            publicKey: { challenge: base64urlEncode(ab("chal")) },
          },
        },
      },
      "/identity/passkeys/assert/finish": {
        status: 200,
        body: {
          session_token: "token-abc",
          expires_at_ms: 1_700_000_003_600_000,
          principal_id: "carol",
        },
      },
    });
    const provider = createPasskeyProvider({
      rpId: "vela.dev",
      fetch: fetchFn,
      credentials: mockCredentialsContainer({}),
    });
    const payload = new TextEncoder().encode(
      JSON.stringify({ username: "carol" }),
    );
    await provider.authenticate({
      method: "passkey",
      payload: Array.from(payload),
    });
    const r = await provider.refresh();
    expect(r.tag).toBe("ok");
    if (r.tag === "ok") expect(r.val.id).toBe("carol");
  });

  it("logout clears currentPrincipal and returns ok even without a session", async () => {
    const provider = createPasskeyProvider({
      rpId: "vela.dev",
      fetch: mockFetch({}).fn,
      credentials: mockCredentialsContainer({}),
    });
    const r = await provider.logout();
    expect(r.tag).toBe("ok");
    expect(provider.currentPrincipal()).toBeUndefined();
  });
});
