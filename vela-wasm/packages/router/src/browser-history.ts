// @vela/router — browser-history binding.
//
// Wraps `window.history` + the `popstate` event into the same
// `History` shape the memory implementation provides. The caller
// installs this OPT-IN — the router core is SSR-safe, so a page
// that server-renders never touches this module and its bundle
// footprint stays out of first paint.
//
// Contract subtleties inherited from the browser API:
//
//   - `pushState` / `replaceState` do NOT dispatch `popstate` — the
//     spec fires that event only for browser-driven navigation
//     (back / forward, hash change, user typing in the URL bar).
//     We fire our own listener callback synchronously after each
//     programmatic navigation so the Router hears both channels
//     with the same shape.
//
//   - `back()` / `forward()` DO dispatch `popstate` asynchronously.
//     The listener callback for those cases is driven by the
//     browser's popstate handler; we do NOT fire a synthetic one
//     ourselves.
//
//   - Cross-document navigation (target !== same origin) is NOT
//     handled here — for those, use a regular `<a href>` and let
//     the browser take over. The Router's `navigate(url)` path is
//     for SAME-DOCUMENT SPA-style transitions only.

import type { History } from "./memory-history.js";

export interface BrowserHistoryOptions {
  /**
   * Which `Window` to bind against. Defaults to `globalThis.window`.
   * Injectable for tests that construct a synthetic window (happy-dom
   * / jsdom cases). SSR bundles that accidentally import this module
   * still fail loudly (window is undefined) rather than hanging.
   */
  window?: Window;
}

/**
 * Bind a `History` instance to `window.history` + `popstate`. The
 * returned `History` MUST be passed to `new Router({ history })` —
 * multiple concurrent Routers on the same window are supported but
 * each holds its own popstate listener (browsers deduplicate on
 * identical listener refs, but ours are distinct closures so they
 * fire independently).
 *
 * The `unbind()` sibling is exposed so a caller can tear down the
 * popstate listener at page unmount (framework HMR, PWA route swap,
 * tests). The returned History still functions afterwards (it can
 * still `push()` etc.) — the only affected behavior is that
 * back/forward driven by the browser no longer fires the listener
 * callbacks.
 */
export interface BrowserHistoryHandle {
  history: History;
  unbind(): void;
}

export function installBrowserHistory(
  options: BrowserHistoryOptions = {},
): BrowserHistoryHandle {
  const win = options.window ?? (globalThis as { window?: Window }).window;
  if (!win) {
    throw new Error(
      "@vela/router: installBrowserHistory requires a Window (none found on globalThis)",
    );
  }
  const nav = win.history;
  const loc = win.location;

  const listeners = new Set<(url: string) => void>();

  // The `popstate` firing includes user-triggered navigation (back /
  // forward, address bar). We read the current URL fresh from
  // location rather than trusting the event — `event.state` is only
  // what WE stored, which is not the source of truth for the URL.
  const onPopState = (): void => {
    const url = currentUrl();
    for (const cb of Array.from(listeners)) cb(url);
  };
  win.addEventListener("popstate", onPopState);

  const currentUrl = (): string => {
    return loc.pathname + loc.search;
  };

  const notify = (url: string): void => {
    for (const cb of Array.from(listeners)) cb(url);
  };

  const history: History = {
    location(): string {
      return currentUrl();
    },
    push(url: string): void {
      // We stash the URL as the state payload so a caller who reads
      // history.state on the receiving end sees the same URL we
      // committed. Not strictly required, but harmless and useful.
      nav.pushState({ url }, "", url);
      notify(url);
    },
    replace(url: string): void {
      nav.replaceState({ url }, "", url);
      notify(url);
    },
    back(): void {
      // Browser fires popstate asynchronously; our listeners are
      // notified from onPopState, NOT here. Firing a synchronous
      // duplicate would double-invoke the Router's navigation
      // pipeline on the same transition.
      nav.back();
    },
    forward(): void {
      nav.forward();
    },
    listen(cb: (url: string) => void): () => void {
      listeners.add(cb);
      return () => {
        listeners.delete(cb);
      };
    },
  };

  return {
    history,
    unbind(): void {
      win.removeEventListener("popstate", onPopState);
      listeners.clear();
    },
  };
}
