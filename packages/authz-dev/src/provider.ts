// The dev provider implementation.
//
// Mirrors the Rust-side `DevProvider` in `crates/wasmos-auth/src/provider.rs`
// so a wasm-component developer working entirely in JS gets the same
// permissive-by-default semantics an axum handler sees. Any policy
// divergence between the two providers would break the developer-story
// promise of D-016 §"An in-process development provider".

import type {
  AuthorizationDecision,
  AuthorizationProvider,
  AuthorizationRequest,
  Authority,
  Restriction,
} from "@wasmos/auth";

/**
 * The refusal shape a caller-supplied `withPolicy` function returns
 * to deny an action. Mirrors — deliberately — the Rust-side
 * `wasmos_ui_runtime_core::error::DenialReason` variants a D-013
 * checker returns, so a policy author can share intuitions between
 * the mount-time boundary (D-013) and the route/component/state/data
 * boundaries (D-015).
 *
 * `code` is a stable machine-readable tag audit sinks filter on;
 * `reason` is human-readable text presentation code MAY surface.
 */
export interface DenialReason {
  code: string;
  reason: string;
}

/** Context passed to a caller-supplied policy fn. */
export interface DevPolicyContext {
  request: AuthorizationRequest;
}

/**
 * The decision a caller-supplied policy fn returns. `"allow"` +
 * `"skip"` are permissive; `DenialReason` is a refusal.
 *
 * `"skip"` = the policy has no opinion on this request; the
 * permissive default applies. Distinct from `"allow"` so a caller
 * with multiple layered policy fns (chained via `withPolicy`) can
 * defer to the next one without shortcutting the chain.
 */
export type DevPolicyDecision = "allow" | "skip" | DenialReason;

/** A caller-supplied policy fn. */
export type DevPolicyFn = (
  ctx: DevPolicyContext,
) => DevPolicyDecision | Promise<DevPolicyDecision>;

/**
 * The shape `createDevProvider` returns. Exposes the standard
 * `AuthorizationProvider` methods (satisfies the `@wasmos/auth`
 * contract) plus a `withPolicy` for developer-configured rules.
 */
export interface DevProvider extends AuthorizationProvider {
  /**
   * Install (or add) a caller-supplied policy fn. Multiple calls
   * layer additional fns; each is invoked in registration order until
   * one returns an allow / deny (skips continue).
   *
   * Chaining-style so a caller can build the provider inline:
   *
   * ```ts
   * const provider = createDevProvider()
   *   .withPolicy(alwaysDenyForbidden)
   *   .withPolicy(rbacRules);
   * installAuth({ provider: { authorization: provider } });
   * ```
   */
  withPolicy(fn: DevPolicyFn): DevProvider;
}

/**
 * Build a fresh dev provider — no explicit rules, permissive
 * default.
 */
export function createDevProvider(): DevProvider {
  const policies: DevPolicyFn[] = [];

  const provider: DevProvider = {
    async authorize(request) {
      for (const p of policies) {
        const d = await p({ request });
        if (d === "skip") continue;
        if (d === "allow") {
          return {
            tag: "ok",
            val: allowDecision(
              "dev-policy-allow",
              `developer policy allowed action ${JSON.stringify(request.action)} on resource ${JSON.stringify(request.resource)}`,
            ),
          };
        }
        // DenialReason
        return {
          tag: "ok",
          val: denyDecision(d.code, d.reason),
        };
      }
      // No policy claimed a decision — permissive default.
      return {
        tag: "ok",
        val: allowDecision(
          "dev-default-allow",
          "no policy rule matched; dev provider is permissive by default",
        ),
      };
    },
    async derive(authority, restriction) {
      return deriveImpl(authority, restriction);
    },
    withPolicy(fn) {
      policies.push(fn);
      return provider;
    },
  };
  return provider;
}

/**
 * Convenience — the same policy fn wrapped as a chainable helper. Lets
 * callers assemble a provider via composition rather than mutation.
 *
 * ```ts
 * const provider = withPolicy(rbacRules)(createDevProvider());
 * ```
 */
export function withPolicy(
  fn: DevPolicyFn,
): (p: DevProvider) => DevProvider {
  return (p) => p.withPolicy(fn);
}

function allowDecision(policy: string, reason: string): AuthorizationDecision {
  return {
    effect: "allow",
    policy,
    reason,
    obligations: [],
    grant: undefined,
  };
}

function denyDecision(policy: string, reason: string): AuthorizationDecision {
  return {
    effect: "deny",
    policy,
    reason,
    obligations: [],
    grant: undefined,
  };
}

/**
 * Shared `derive` logic — mirrors the Rust-side derive_impl in
 * crates/wasmos-auth/src/provider.rs. Enforces the delegation
 * contract from the WIT doc-comment: delegable flag, max_depth,
 * allowed_audiences, attenuation_only, tighter expiry.
 */
function deriveImpl(
  authority: Authority,
  restriction: Restriction,
):
  | { tag: "ok"; val: Authority }
  | { tag: "err"; val: { tag: "delegation-refused"; val: string } } {
  const dc = authority.delegationConstraints;
  if (!dc.delegable) {
    return refuse(
      "source grant's delegationConstraints.delegable is false",
    );
  }
  if (dc.maxDepth === 0) {
    return refuse("source grant's delegationConstraints.maxDepth is 0");
  }
  if (restriction.expiresAt !== undefined) {
    if (authority.expiresAt !== undefined && restriction.expiresAt > authority.expiresAt) {
      return refuse("restriction.expiresAt exceeds source.expiresAt");
    }
    if (dc.maxExpiresAt !== undefined && restriction.expiresAt > dc.maxExpiresAt) {
      return refuse(
        "restriction.expiresAt exceeds delegationConstraints.maxExpiresAt",
      );
    }
  }
  if (
    restriction.audience !== undefined &&
    dc.allowedAudiences !== undefined &&
    !dc.allowedAudiences.includes(restriction.audience)
  ) {
    return refuse(
      "restriction.audience not in delegationConstraints.allowedAudiences",
    );
  }
  if (dc.attenuationOnly) {
    const anyNarrowing =
      restriction.resource !== undefined ||
      restriction.operation !== undefined ||
      restriction.scope !== undefined ||
      restriction.expiresAt !== undefined ||
      restriction.audience !== undefined ||
      restriction.additionalCaveats.length > 0;
    if (!anyNarrowing) {
      return refuse("attenuationOnly requires a strictly narrower grant");
    }
  }

  const derived: Authority = {
    ...authority,
    resource: restriction.resource ?? authority.resource,
    operation: restriction.operation ?? authority.operation,
    scope: restriction.scope ?? authority.scope,
    expiresAt: restriction.expiresAt ?? authority.expiresAt,
    audience: restriction.audience ?? authority.audience,
    caveats: [...authority.caveats, ...restriction.additionalCaveats],
    delegationConstraints: {
      ...dc,
      maxDepth: dc.maxDepth !== undefined ? Math.max(0, dc.maxDepth - 1) : undefined,
    },
  };
  return { tag: "ok", val: derived };
}

function refuse(msg: string): {
  tag: "err";
  val: { tag: "delegation-refused"; val: string };
} {
  return { tag: "err", val: { tag: "delegation-refused", val: msg } };
}
