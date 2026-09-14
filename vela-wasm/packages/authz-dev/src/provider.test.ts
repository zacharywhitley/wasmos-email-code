import { describe, expect, it } from "vitest";
import { createDevProvider, type DenialReason } from "./index.js";
import type {
  AuthorizationRequest,
  Authority,
  Principal,
  Restriction,
} from "@wasmos/auth";

function makePrincipal(id: string): Principal {
  return {
    id,
    kind: { tag: "human-user" },
    issuer: "vela:test",
    claims: undefined,
  };
}

function makeRequest(
  action: string,
  resource: string,
): AuthorizationRequest {
  return {
    principal: makePrincipal("alice"),
    action,
    resource,
    context: [],
  };
}

function makeAuthority(overrides: Partial<Authority> = {}): Authority {
  return {
    subject: "alice",
    resource: "doc-42",
    operation: "write",
    scope: undefined,
    expiresAt: undefined,
    delegationConstraints: {
      delegable: true,
      attenuationOnly: false,
      maxDepth: undefined,
      allowedAudiences: undefined,
      maxExpiresAt: undefined,
    },
    issuer: "vela:test",
    audience: undefined,
    revocationId: "rev-1",
    provenance: undefined,
    caveats: [],
    ...overrides,
  };
}

describe("permissive default", () => {
  it("allows any request with no policy installed", async () => {
    const p = createDevProvider();
    const r = await p.authorize(makeRequest("document.write", "doc-1"));
    expect(r.tag).toBe("ok");
    if (r.tag === "ok") {
      expect(r.val.effect).toBe("allow");
      expect(r.val.policy).toBe("dev-default-allow");
    }
  });
});

describe("withPolicy", () => {
  it("honors an explicit deny", async () => {
    const denyForbidden = () =>
      ({ code: "forbidden", reason: "test-scoped deny" } as DenialReason);
    const p = createDevProvider().withPolicy(denyForbidden);
    const r = await p.authorize(makeRequest("document.write", "doc-1"));
    expect(r.tag).toBe("ok");
    if (r.tag === "ok") {
      expect(r.val.effect).toBe("deny");
      expect(r.val.policy).toBe("forbidden");
      expect(r.val.reason).toBe("test-scoped deny");
    }
  });

  it("skips fall through to the next policy fn", async () => {
    let firstRan = 0;
    let secondRan = 0;
    const p = createDevProvider()
      .withPolicy(() => {
        firstRan++;
        return "skip";
      })
      .withPolicy(() => {
        secondRan++;
        return "allow";
      });
    const r = await p.authorize(makeRequest("document.read", "doc-1"));
    expect(firstRan).toBe(1);
    expect(secondRan).toBe(1);
    expect(r.tag).toBe("ok");
    if (r.tag === "ok") expect(r.val.policy).toBe("dev-policy-allow");
  });

  it("supports async policy fns", async () => {
    const p = createDevProvider().withPolicy(async () => {
      await new Promise((r) => setTimeout(r, 1));
      return { code: "async-deny", reason: "async said no" };
    });
    const r = await p.authorize(makeRequest("x", "y"));
    if (r.tag === "ok") expect(r.val.effect).toBe("deny");
  });
});

describe("derive", () => {
  it("mints a narrower grant from a permissive source", async () => {
    const p = createDevProvider();
    const source = makeAuthority();
    const r = await p.derive(source, {
      resource: undefined,
      operation: "read",
      scope: undefined,
      expiresAt: undefined,
      audience: undefined,
      additionalCaveats: [],
    } as Restriction);
    expect(r.tag).toBe("ok");
    if (r.tag === "ok") {
      expect(r.val.operation).toBe("read");
      expect(r.val.resource).toBe("doc-42"); // inherited
    }
  });

  it("refuses derive on a non-delegable grant", async () => {
    const p = createDevProvider();
    const source = makeAuthority({
      delegationConstraints: {
        delegable: false,
        attenuationOnly: true,
        maxDepth: 0,
        allowedAudiences: undefined,
        maxExpiresAt: undefined,
      },
    });
    const r = await p.derive(source, {
      operation: "read",
      resource: undefined,
      scope: undefined,
      expiresAt: undefined,
      audience: undefined,
      additionalCaveats: [],
    });
    expect(r.tag).toBe("err");
    if (r.tag === "err") expect(r.val.tag).toBe("delegation-refused");
  });

  it("refuses expiry that exceeds the source's", async () => {
    const p = createDevProvider();
    const source = makeAuthority({ expiresAt: 1000n });
    const r = await p.derive(source, {
      operation: undefined,
      resource: undefined,
      scope: undefined,
      expiresAt: 2000n,
      audience: undefined,
      additionalCaveats: [],
    });
    expect(r.tag).toBe("err");
  });

  it("decrements max_depth on the derived grant", async () => {
    const p = createDevProvider();
    const source = makeAuthority({
      delegationConstraints: {
        delegable: true,
        attenuationOnly: false,
        maxDepth: 3,
        allowedAudiences: undefined,
        maxExpiresAt: undefined,
      },
    });
    const r = await p.derive(source, {
      operation: "read",
      resource: undefined,
      scope: undefined,
      expiresAt: undefined,
      audience: undefined,
      additionalCaveats: [],
    });
    if (r.tag === "ok") {
      expect(r.val.delegationConstraints.maxDepth).toBe(2);
    }
  });
});
