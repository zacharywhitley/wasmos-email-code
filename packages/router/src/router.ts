// @vela/router — the Router class.
//
// Holds the registered routes, drives navigation through the
// (guard → resolve → commit) pipeline, and exposes the current match
// as a `@vela/reactive` ReadonlyCell so downstream `derive` /
// `effect` / `compute` bindings can name it as an explicit dep.
//
// Design constraints:
//
//   - **Framework-neutral.** No React / Vue / Svelte / Angular
//     imports. The Router exposes a plain cell + methods; framework
//     adapters wrap them.
//
//   - **Zero coupling to `@wasmos/sdk`.** Tier-1 primitive per D-014's
//     constraint pattern — the router loads on a page that has no
//     capsule.
//
//   - **Ref-counted `currentRoute` handle.** `currentRoute()` returns
//     a facade over the ONE shared internal cell. Every call returns
//     a fresh handle; `.dispose()` is per-handle idempotent and
//     participates in a ref-count so the last dispose releases the
//     history listener (see release-on-last-dispose below). Two
//     concurrent readers share ONE history listener + ONE cell.
//
//   - **SSR-safe.** No `window` / `document` reads in this module.
//     The Router accepts an injected `History`; on the server the
//     caller injects `createMemoryHistory({ initial: requestUrl })`,
//     in the browser it's `installBrowserHistory().history`.

import type { Cell, ReadonlyCell } from "@vela/reactive/graph";
import { makeValueCell } from "@vela/reactive/graph";
import type {
  GuardOutcome,
  RouteDef,
  RouteMatch,
  RouteParams,
  RouterEvent,
} from "./types.js";
import type { CompiledPattern } from "./parse.js";
import { matchPath, parsePattern, parseQuery, parseUrl } from "./parse.js";
import { createMemoryHistory } from "./memory-history.js";
import type { History } from "./memory-history.js";

/**
 * The handle `router.currentRoute()` returns. `ReadonlyCell` +
 * `.dispose()` — same shape family as `@vela/auth-reactive`'s cell
 * handles, so a caller composes them with `derive` / `effect` /
 * `compute` verbatim.
 */
export interface CurrentRouteHandle extends ReadonlyCell<RouteMatch | null> {
  /**
   * Release this handle's ref-count claim on the shared history
   * listener. Idempotent — a second call is a no-op. When the LAST
   * live handle disposes, the history-listener unsubscribe fires
   * and the cell freezes at its final value; a fresh
   * `router.currentRoute()` after that re-subscribes.
   */
  dispose(): void;
}

export interface RouterOptions {
  /**
   * Optional pre-registered routes. Convenience over calling
   * `register` in a loop — `new Router({ routes: [...] })`.
   */
  routes?: ReadonlyArray<RouteDef>;
  /**
   * The history binding. Defaults to a fresh in-memory history
   * starting at `/`. In the browser, pass
   * `installBrowserHistory().history`; on the server, pass
   * `createMemoryHistory({ initial: requestUrl })`.
   */
  history?: History;
  /**
   * Maximum redirect-chain depth before the router bails out and
   * emits a `guard-denied` for the head of the chain. Defaults to
   * 10 — a reasonable upper bound for pathological policy loops
   * that a real UI would never intentionally construct.
   */
  maxRedirects?: number;
}

interface RegisteredRoute {
  def: RouteDef;
  compiled: CompiledPattern;
}

export class Router {
  private readonly routes: RegisteredRoute[] = [];
  private readonly history: History;
  private readonly cell: Cell<RouteMatch | null>;
  private readonly subscribers = new Set<(event: RouterEvent) => void>();
  private readonly maxRedirects: number;
  private historyUnsubscribe: (() => void) | null = null;
  private handleRefCount = 0;
  /**
   * Monotonic counter incremented on every `navigate` entry. A
   * concurrent navigate can race an in-flight resolve; only the
   * MOST-RECENT navigation commits, and it commits under its own
   * epoch. Prevents a slow resolve on URL A from clobbering the
   * cell with A's match after B has already committed.
   */
  private navEpoch = 0;
  /**
   * Non-null while the router is inside its own `history.push` /
   * `history.replace` synchronous notify. History bindings (both
   * `memory-history` and `browser-history`) fire their `listen`
   * callbacks synchronously on programmatic navigation; without this
   * squelch, the callback would call `commitFromHistory` which
   * would call `runPipeline` which would call `history.replace`
   * again — an infinite loop. Browser-driven back/forward fires
   * ASYNCHRONOUSLY (via `popstate`), by which point this field is
   * cleared, so history navigation still reaches the pipeline.
   */
  private squelchUrl: string | null = null;

  constructor(options: RouterOptions = {}) {
    this.history = options.history ?? createMemoryHistory();
    this.maxRedirects = options.maxRedirects ?? 10;
    this.cell = makeValueCell<RouteMatch | null>(null, "router:currentRoute");
    if (options.routes) {
      for (const r of options.routes) this.register(r);
    }
  }

  /**
   * Register a route. Patterns are compiled once; a duplicate pattern
   * throws — the caller's registry is expected to be a set, and
   * silently coalescing two registrations for the same pattern is
   * the exact bug we want to catch at authoring time.
   */
  register(def: RouteDef): void {
    const compiled = parsePattern(def.pattern);
    for (const existing of this.routes) {
      if (existing.compiled.pattern === compiled.pattern) {
        throw new Error(
          `@vela/router: pattern ${JSON.stringify(compiled.pattern)} is already registered`,
        );
      }
    }
    this.routes.push({ def, compiled });
  }

  /**
   * Return a `ReadonlyCell<RouteMatch | null>` handle that reflects
   * the current route match, or `null` when no navigation has
   * committed yet (or the current URL matches no registered pattern).
   *
   * The FIRST live handle triggers the history-listener install; the
   * LAST handle's `.dispose()` releases it. A page with N components
   * all reading the current route pays for ONE history listener.
   */
  currentRoute(): CurrentRouteHandle {
    if (this.handleRefCount === 0) {
      this.historyUnsubscribe = this.history.listen((url) => {
        // Squelch our own programmatic push/replace echoes — the
        // commit already ran through the pipeline, no need to
        // re-enter. See `squelchUrl` docstring.
        if (this.squelchUrl === url) return;
        // History-driven change (back/forward, external push into a
        // shared history). Re-derive the match; commit without going
        // through the guard pipeline — the URL is ALREADY at that
        // position and the browser's back/forward is not something a
        // guard should be able to veto (leaves the page navigable if
        // the guard would have denied it). If a caller wants to
        // block back/forward, they'd need a different primitive
        // (browsers themselves have limited support for that).
        this.commitFromHistory(url);
      });
    }
    this.handleRefCount += 1;
    let disposed = false;
    const cell = this.cell;
    const handle: CurrentRouteHandle = {
      get: () => cell.get(),
      subscribe: (listener) => cell.subscribe(listener),
      dispose: () => {
        if (disposed) return;
        disposed = true;
        this.handleRefCount -= 1;
        if (this.handleRefCount <= 0) {
          this.historyUnsubscribe?.();
          this.historyUnsubscribe = null;
        }
      },
    };
    Object.defineProperty(handle, "node", {
      value: (cell as unknown as { node: unknown }).node,
      enumerable: false,
      writable: false,
      configurable: false,
    });
    return handle;
  }

  /**
   * Navigate to `url`. Runs the (guard → resolve → commit) pipeline;
   * emits router events at each stage. Returns a promise that
   * resolves to the final commit (or the last event that ended the
   * navigation) — a caller that wants to await first paint can use
   * this; most callers fire-and-forget.
   *
   * Options:
   *   - `replace: true` — swap the top of the history stack instead
   *     of pushing. Matches `window.history.replaceState` semantics.
   */
  async navigate(
    url: string,
    options: { replace?: boolean } = {},
  ): Promise<void> {
    await this.runPipeline(url, options.replace === true, 0);
  }

  back(): void {
    this.history.back();
  }

  forward(): void {
    this.history.forward();
  }

  /**
   * Subscribe to router events (navigation-started / navigation-
   * completed / guard-denied / guard-redirected / no-match /
   * resolve-failed). Returns an unsubscribe fn. Handlers that throw
   * are logged; a broken listener does NOT abort the remaining
   * listeners on the same event (parallel to @vela/reactive's
   * scheduler's per-flush try/catch).
   */
  subscribe(handler: (event: RouterEvent) => void): () => void {
    this.subscribers.add(handler);
    return () => {
      this.subscribers.delete(handler);
    };
  }

  /**
   * Tear down the router. Unbinds the history listener, drops all
   * subscribers. The Router is not usable after dispose. Test-only
   * for now — a production caller usually keeps the router alive
   * for the page lifetime.
   */
  dispose(): void {
    this.historyUnsubscribe?.();
    this.historyUnsubscribe = null;
    this.handleRefCount = 0;
    this.subscribers.clear();
  }

  /**
   * Attempt to match `url` against the registered routes. Returns
   * the first match by registration order (order matters: register
   * specific patterns before catch-alls). Exposed so tests +
   * SSR-side code can pre-resolve a match without a full navigate.
   */
  match(url: string): RouteMatch | null {
    const { path, search } = parseUrl(url);
    for (const r of this.routes) {
      const params = matchPath(r.compiled, path);
      if (params !== null) {
        return {
          pattern: r.compiled.pattern,
          params,
          query: parseQuery(search),
          url,
        };
      }
    }
    return null;
  }

  // --- internals -------------------------------------------------------

  private async runPipeline(
    url: string,
    replace: boolean,
    redirectDepth: number,
  ): Promise<void> {
    if (redirectDepth > this.maxRedirects) {
      this.emit({
        type: "guard-denied",
        url,
        reason: `redirect chain exceeded maxRedirects=${this.maxRedirects}`,
      });
      return;
    }

    const epoch = ++this.navEpoch;
    this.emit({ type: "navigation-started", url });

    const match = this.match(url);
    if (!match) {
      this.emit({ type: "no-match", url });
      return;
    }

    // Guard, if any.
    const route = this.findRoute(match.pattern)!;
    if (route.def.guard) {
      let outcome: GuardOutcome;
      try {
        const raw = await route.def.guard(match);
        outcome = normalizeGuardOutcome(raw);
      } catch (err) {
        // A guard that throws is treated as a deny — safer than
        // silently allowing when the guard's own logic couldn't
        // reach a verdict.
        this.emit({
          type: "guard-denied",
          url,
          reason: `guard threw: ${errorMessage(err)}`,
        });
        return;
      }
      if (outcome.kind === "deny") {
        this.emit({ type: "guard-denied", url, reason: outcome.reason });
        return;
      }
      if (outcome.kind === "redirect") {
        this.emit({ type: "guard-redirected", from: url, to: outcome.to });
        // Redirects preserve the caller's `replace` flag — a
        // redirect from a `push` still ends up as a push at the
        // redirected URL; a redirect from a `replace` still
        // replaces. Same behavior as react-router / vue-router.
        await this.runPipeline(outcome.to, replace, redirectDepth + 1);
        return;
      }
      // fall through to resolve on "allow"
    }

    // Resolve, if any. Errors here do NOT block the URL commit — the
    // route is still valid, the caller renders the error from the
    // `resolve-failed` event. This mirrors what an SPA framework
    // would do for a data-load failure: the URL changes, the panel
    // shows an error state.
    if (route.def.resolve) {
      try {
        await route.def.resolve(match);
      } catch (err) {
        this.emit({ type: "resolve-failed", url, error: err });
        // continue to commit
      }
    }

    // Late-arriving stale navigation: a later navigate() bumped the
    // epoch while our resolve was in flight. Drop our commit.
    if (epoch !== this.navEpoch) return;

    // Commit: update history (guarded by squelchUrl so our own
    // notify doesn't re-enter the pipeline) and the cell.
    this.squelchUrl = url;
    try {
      if (replace) {
        this.history.replace(url);
      } else {
        // A common case: the current URL is already the target URL
        // (e.g., a page reload restoring state, or the caller
        // navigating to the initial URL for the first time). Pushing
        // in that case adds a duplicate history entry — replace
        // instead so back/forward stays clean.
        if (this.history.location() === url) {
          this.history.replace(url);
        } else {
          this.history.push(url);
        }
      }
    } finally {
      this.squelchUrl = null;
    }
    this.cell.set(match);
    this.emit({ type: "navigation-completed", match });
  }

  /**
   * Fast path for browser-driven back/forward: the URL is already
   * at the target position (the browser applied it before firing
   * popstate), so we skip guards and history writes. We DO run
   * `resolve` — a route that fetches data on entry expects to run
   * on every commit regardless of what caused it.
   */
  private commitFromHistory(url: string): void {
    // Re-enter the pipeline as if the caller had said `replace: true`
    // — the URL is already committed at the browser level, so a
    // second replace() is either a no-op or writes the same URL.
    // Running through the pipeline gives guards + resolve a chance
    // to react (a caller can still deny + emit an error) while not
    // adding a duplicate history entry.
    //
    // Wrap in a promise-catch so a rejected pipeline doesn't
    // propagate as an unhandled rejection to the History caller.
    void this.runPipeline(url, true, 0).catch((err) => {
      // eslint-disable-next-line no-console
      console.error("@vela/router: history-driven navigation threw:", err);
    });
  }

  private findRoute(pattern: string): RegisteredRoute | undefined {
    return this.routes.find((r) => r.compiled.pattern === pattern);
  }

  private emit(event: RouterEvent): void {
    for (const cb of Array.from(this.subscribers)) {
      try {
        cb(event);
      } catch (err) {
        // eslint-disable-next-line no-console
        console.error("@vela/router: subscriber threw:", err);
      }
    }
  }
}

// --- helpers ---------------------------------------------------------

function normalizeGuardOutcome(
  raw: GuardOutcome | boolean | undefined | null,
): GuardOutcome {
  if (raw === true) return { kind: "allow" };
  if (raw === false || raw === undefined || raw === null) {
    return { kind: "deny", reason: "guard returned false" };
  }
  if (typeof raw !== "object" || !("kind" in raw)) {
    return { kind: "deny", reason: "guard returned malformed outcome" };
  }
  return raw;
}

function errorMessage(err: unknown): string {
  if (err instanceof Error) return err.message;
  try {
    return String(err);
  } catch {
    return "<unstringifiable error>";
  }
}

// Re-export for convenience — a caller commonly needs the RouteParams
// / RouteMatch types alongside the Router itself.
export type { RouteDef, RouteMatch, RouteParams, RouterEvent, GuardOutcome };
