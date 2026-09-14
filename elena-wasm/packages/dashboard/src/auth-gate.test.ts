// auth-gate — pure predicate over a compiled authorization list.
// Kept intentionally exhaustive because host.ts's role-gate branch
// leans on this being correct; every path here is a "should the
// panel mount?" answer.

import { describe, expect, it } from "vitest";
import type { CompiledAuthorization } from "@wasmos/visualization-ir";
import type { Principal } from "@wasmos/auth";
import {
  primaryRoleOf,
  principalSatisfies,
  VELA_ROLE_CLAIM_URI,
} from "./auth-gate.js";

function requireRoles(...roles: string[]): CompiledAuthorization {
  return {
    kind: "require role in",
    roles,
    predicate: `(in principal.role (role-set ${roles
      .map((r) => `"${r}"`)
      .join(" ")}))`,
  };
}

function principalWithRole(role: string | null): Principal {
  return {
    id: "user-1",
    kind: { tag: "human-user" },
    issuer: "vela:test",
    claims: role === null ? [] : [{ uri: VELA_ROLE_CLAIM_URI, value: role }],
  };
}

describe("primaryRoleOf", () => {
  it("returns null when the principal has no claims list", () => {
    const p: Principal = {
      id: "u",
      kind: { tag: "human-user" },
      issuer: "vela",
      claims: undefined,
    };
    expect(primaryRoleOf(p)).toBeNull();
  });

  it("returns null when no role claim is present", () => {
    const p: Principal = {
      id: "u",
      kind: { tag: "human-user" },
      issuer: "vela",
      claims: [{ uri: "https://schemas.vela.dev/email", value: "a@b.c" }],
    };
    expect(primaryRoleOf(p)).toBeNull();
  });

  it("returns the FIRST role claim (multi-role principal)", () => {
    const p: Principal = {
      id: "u",
      kind: { tag: "human-user" },
      issuer: "vela",
      claims: [
        { uri: VELA_ROLE_CLAIM_URI, value: "engineer" },
        { uri: VELA_ROLE_CLAIM_URI, value: "manager" },
      ],
    };
    expect(primaryRoleOf(p)).toBe("engineer");
  });
});

describe("principalSatisfies", () => {
  it("passes an empty authorization list regardless of principal", () => {
    expect(principalSatisfies(null, [])).toBe(true);
    expect(principalSatisfies(principalWithRole("anything"), [])).toBe(true);
  });

  it("fails-closed when the principal is null AND clauses exist", () => {
    expect(principalSatisfies(null, [requireRoles("admin")])).toBe(false);
    expect(principalSatisfies(undefined, [requireRoles("admin")])).toBe(false);
  });

  it("fails when the principal has no role claim at all", () => {
    expect(
      principalSatisfies(principalWithRole(null), [requireRoles("admin")]),
    ).toBe(false);
  });

  it("passes when the principal's role is in the clause's role set", () => {
    expect(
      principalSatisfies(principalWithRole("manager"), [
        requireRoles("manager", "admin"),
      ]),
    ).toBe(true);
  });

  it("fails when the principal's role is NOT in the clause's role set", () => {
    expect(
      principalSatisfies(principalWithRole("guest"), [
        requireRoles("manager", "admin"),
      ]),
    ).toBe(false);
  });

  it("ANDs multiple clauses — every clause must pass", () => {
    // Two clauses; the principal's primary role must appear in BOTH.
    const p = principalWithRole("admin");
    expect(
      principalSatisfies(p, [
        requireRoles("manager", "admin"),
        requireRoles("admin", "root"),
      ]),
    ).toBe(true);
    expect(
      principalSatisfies(p, [
        requireRoles("manager", "admin"),
        requireRoles("engineer"),
      ]),
    ).toBe(false);
  });
});
