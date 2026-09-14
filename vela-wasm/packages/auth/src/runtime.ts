// @wasmos/auth runtime — install/read shape mirroring @wasmos/styling's
// installCore({ theme }) pattern.
//
// Responsibilities:
//   - `installAuth({ provider })` — register the caller's
//     [`AuthProviderBundle`]. Idempotent; a second call replaces the
//     registered bundle so a `vela dev --as <name>` swap swaps the
//     provider cleanly.
//   - `getPrincipal()` — synchronous accessor for the current
//     principal. Reads from the identity provider; returns `undefined`
//     when no provider is installed or no principal is authenticated.
//   - `useAuth()` — accessor bundle framework adapters wrap. Returns
//     the current principal, a `subscribe` handle for change
//     notifications, and an async `authorize` that dispatches to the
//     installed authorization provider.
//   - `require(action, resource, opts?)` — the declarative gate for
//     browser event handlers. Presentational-only per D-015: the
//     wire-level check happens server-side. Returns a
//     `PresentationalDecision` a component can bind against.
//
// Notification of principal changes goes through a tiny observer
// pattern rather than dragging in `@vela/reactive` — auth state is
// meant to participate in `vela.derive` (per
// docs/vela-progressive-reactivity.md), and the reactive tier will
// wrap `subscribe()` when it lands. Keeping the accessor bare-bones
// means every framework adapter can bind through its own tier
// (React `useSyncExternalStore`, Vue `ref`, Svelte `writable`, ...).

import type {
  AuthorizationDecision,
  AuthorizationRequest,
  ContextEntry,
  Principal,
} from "./types.js";
import type { AuthProviderBundle } from "./provider.js";

interface RuntimeState {
  bundle: AuthProviderBundle | null;
  /** Cached principal — read from the identity provider once per
   * `installAuth` / after each `refresh` / on principal change. */
  currentPrincipal: Principal | undefined;
  /** Subscribers to principal changes. */
  subscribers: Set<() => void>;
}

const state: RuntimeState = {
  bundle: null,
  currentPrincipal: undefined,
  subscribers: new Set(),
};

/**
 * Register the caller-installed provider bundle. Idempotent: a
 * second call replaces the registered bundle and re-reads the
 * current principal so a `vela dev --as <name>` swap propagates
 * without reloading the page.
 *
 * Mirrors `installCore({ theme })` from `@vela/components-core`.
 */
export function installAuth(opts: { provider: AuthProviderBundle }): void {
  state.bundle = opts.provider;
  state.currentPrincipal = opts.provider.identity?.currentPrincipal();
  notify();
}

/**
 * Return the currently-authenticated principal, or `undefined` when
 * the caller is unauthenticated (or no provider is installed). Cheap
 * to call from a hot path — reads the cached value; a change is
 * pushed via `subscribe`.
 */
export function getPrincipal(): Principal | undefined {
  return state.currentPrincipal;
}

/**
 * Return the raw installed provider bundle. Framework adapters that
 * want to call `authorize` directly (bypassing `require()`'s
 * presentational-only semantics) go through this rather than through
 * a fresh `installAuth` re-read.
 */
export function getProvider(): AuthProviderBundle | null {
  return state.bundle;
}

/**
 * Subscribe to principal changes. Returns an unsubscribe fn.
 * Framework adapters wrap this: React `useSyncExternalStore`, Vue's
 * `onMounted` / `onUnmounted`, Svelte's readable-store contract.
 */
export function subscribe(listener: () => void): () => void {
  state.subscribers.add(listener);
  return () => {
    state.subscribers.delete(listener);
  };
}

/**
 * Push a principal change through. Called from `installAuth` /
 * `updatePrincipal` (which a provider adapter drives after a login /
 * logout / refresh cycle finishes).
 */
function notify(): void {
  for (const l of state.subscribers) l();
}

/**
 * Force-update the cached principal. Provider adapters call this
 * after they've completed an authentication flow; the accessor
 * surface picks the new value up on the next `getPrincipal` /
 * `useAuth` read, and every subscriber is notified.
 */
export function updatePrincipal(next: Principal | undefined): void {
  state.currentPrincipal = next;
  notify();
}

/**
 * The accessor bundle framework adapters wrap. Returns the current
 * principal + a subscribe handle + an async `authorize` that
 * dispatches to the installed authorization provider.
 *
 * Not a React hook — `useAuth` is the ergonomic name across every
 * framework tier (Vue `useAuth()`, Svelte `useAuth()`, Angular's
 * inject-based accessor); the React wrapper is a Phase-1-adjacent
 * follow-through.
 */
export interface UseAuthResult {
  principal: Principal | undefined;
  subscribe(listener: () => void): () => void;
  authorize(
    action: string,
    resource: string,
    context?: ContextEntry[],
  ): Promise<AuthorizeOutcome>;
}

/**
 * The outcome shape `useAuth().authorize` returns. Flatter than the
 * raw WIT `AuthorizationDecision` — the framework-facing accessor
 * shouldn't force every caller to pattern-match on
 * `{tag:"ok"|"err"}`.
 */
export interface AuthorizeOutcome {
  /** True iff the provider returned Effect::Allow. */
  allow: boolean;
  /** The full decision (if the provider reached one) or `undefined`
   * if it errored. */
  decision?: AuthorizationDecision;
  /** The error (if the provider could not decide) or `undefined`. */
  error?: string;
}

export function useAuth(): UseAuthResult {
  return {
    principal: state.currentPrincipal,
    subscribe,
    authorize: authorizeThroughProvider,
  };
}

async function authorizeThroughProvider(
  action: string,
  resource: string,
  context: ContextEntry[] = [],
): Promise<AuthorizeOutcome> {
  const bundle = state.bundle;
  if (!bundle) {
    return { allow: false, error: "no auth provider installed" };
  }
  const principal = state.currentPrincipal;
  if (!principal) {
    return { allow: false, error: "no authenticated principal" };
  }
  const req: AuthorizationRequest = {
    principal,
    action,
    resource,
    context,
  };
  const r = await bundle.authorization.authorize(req);
  if (r.tag === "ok") {
    return { allow: r.val.effect === "allow", decision: r.val };
  }
  return { allow: false, error: `provider error: ${r.val.tag}` };
}

/**
 * Presentational-only `require()` gate. Per D-015 §"Enforcement at
 * every boundary": hiding a button in the browser is NOT
 * authorization; the wire-level check happens server-side. This
 * helper's ONLY job is UI affordance — surface an aria-disabled /
 * hidden / etc. state so a user isn't told to click something the
 * server will refuse.
 *
 * Returns a [`PresentationalDecision`]. Callers bind
 * `.allowed` to their affordance state and `.reason` to the disabled
 * tooltip. The promise resolves once the underlying provider call
 * settles; while pending `.allowed` stays `false` (fail-closed
 * default).
 */
export interface PresentationalDecision {
  /** True iff the provider returned Effect::Allow. Fail-closed
   * default until the async call resolves. */
  allowed: boolean;
  /** Human-readable reason from the provider (present on both allow
   * and deny). `undefined` while the promise is pending. */
  reason?: string;
  /** Present when the provider errored — callers that want to
   * present a "check failed" banner branch on this. */
  error?: string;
  /** Resolves when the underlying `authorize` settles. */
  settled: Promise<AuthorizeOutcome>;
}

export function require(
  action: string,
  resource: string,
  opts: { context?: ContextEntry[] } = {},
): PresentationalDecision {
  const settled = authorizeThroughProvider(
    action,
    resource,
    opts.context ?? [],
  );
  const decision: PresentationalDecision = {
    allowed: false,
    settled,
  };
  settled.then((outcome) => {
    decision.allowed = outcome.allow;
    decision.reason = outcome.decision?.reason;
    decision.error = outcome.error;
  });
  return decision;
}

/**
 * Reset — test helper. Not exported from the package root.
 */
export function __resetForTests(): void {
  state.bundle = null;
  state.currentPrincipal = undefined;
  state.subscribers.clear();
}
