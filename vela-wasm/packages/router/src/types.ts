// @vela/router — shared types.
//
// The public wire-shape for route definitions, matches, and guard
// outcomes. Kept in a leaf module (no runtime imports) so a consumer
// can `import type` from it without pulling any of the router's
// implementation surface into the tree-shaken bundle.

/**
 * Positional / named parameters captured from a route pattern.
 *
 * Example: pattern `/repo/:owner/:name` matched against
 * `/repo/vela/router` yields `{ owner: "vela", name: "router" }`.
 * The catch-all form (`/files/*rest`) captures the joined tail
 * segments under the given name, verbatim (no leading slash).
 */
export type RouteParams = Record<string, string>;

/**
 * URL query parameters. Repeated keys keep the LAST occurrence — a
 * repeat is almost always a bug in a caller-constructed URL, and the
 * routers we surveyed (react-router, vue-router, sveltekit) all
 * behave this way. Callers who need list-valued query params serialize
 * to `a=1,2,3` themselves.
 */
export type QueryParams = Record<string, string>;

/**
 * The concrete match a router hands to `resolve` / `guard` / the
 * `currentRoute` cell.
 *
 * `pattern` is the pattern string of the winning route (not the input
 * URL). `url` is the original navigated URL including query string —
 * a caller that wants to reconstruct or re-navigate uses `url`
 * verbatim; a caller that wants "which route type is this" branches
 * on `pattern`.
 */
export interface RouteMatch {
  /** The registered pattern that won the match (e.g. "/dashboard/:id"). */
  pattern: string;
  /** Positional / named params captured from the path. */
  params: RouteParams;
  /** Query-string params (already URI-decoded). */
  query: QueryParams;
  /** The full navigated URL (path + `?query`), verbatim. */
  url: string;
}

/**
 * A single route registration.
 *
 * `guard` runs BEFORE `resolve`. A `redirect` outcome short-circuits
 * with no resolve call; a `deny` outcome emits a `guard-denied`
 * event and leaves the current route unchanged.
 *
 * `resolve` is the caller's opportunity to fetch data / prepare
 * state alongside the URL commit — the router awaits it before
 * emitting `navigation-completed`. A thrown / rejected resolve emits
 * `resolve-failed`; the current route still commits (the caller can
 * render an error state from the event).
 */
export interface RouteDef<T = unknown> {
  /** URL pattern this route matches. See parse.ts for the grammar. */
  pattern: string;
  /**
   * Optional data-loader. The router awaits the returned promise
   * before emitting `navigation-completed`.
   */
  resolve?: (match: RouteMatch) => T | Promise<T>;
  /**
   * Optional guard. Returning a bare `true` / `false` shorthand:
   *   - `true`  ≡ `{ kind: "allow" }`
   *   - `false` ≡ `{ kind: "deny", reason: "guard returned false" }`
   *
   * A caller that needs a redirect must return the object form.
   */
  guard?: (match: RouteMatch) => GuardOutcome | boolean | Promise<GuardOutcome | boolean>;
}

/**
 * The guard verdict.
 *
 * - `allow`     — proceed to `resolve` and commit.
 * - `redirect`  — abort this navigation and navigate to `to` instead.
 *                 The redirect target goes through the SAME pipeline
 *                 (guards + resolve); a redirect chain is capped
 *                 internally to prevent infinite loops.
 * - `deny`      — do NOT navigate; the current route is unchanged.
 *                 The `reason` string surfaces on the `guard-denied`
 *                 event so a caller can render an error page.
 */
export type GuardOutcome =
  | { kind: "allow" }
  | { kind: "redirect"; to: string }
  | { kind: "deny"; reason: string };

/**
 * Router-level events. Callers subscribe via `router.subscribe(fn)`.
 *
 * Emitted in this order per navigation:
 *
 *   navigation-started
 *     [ guard-denied           → END ]
 *     [ guard-redirected       → RESTART from top with the redirect URL ]
 *     [ no-match               → END ]
 *     [ resolve-failed         → still commits (the URL is valid); END ]
 *   navigation-completed
 *
 * A `no-match` fires when the URL parses fine but no registered
 * route pattern matches — the caller decides how to render a 404.
 */
export type RouterEvent =
  | { type: "navigation-started"; url: string }
  | { type: "navigation-completed"; match: RouteMatch }
  | { type: "guard-denied"; url: string; reason: string }
  | { type: "guard-redirected"; from: string; to: string }
  | { type: "resolve-failed"; url: string; error: unknown }
  | { type: "no-match"; url: string };
