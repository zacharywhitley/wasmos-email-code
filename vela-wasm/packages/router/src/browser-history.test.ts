import { beforeEach, describe, expect, it } from "vitest";
import { installBrowserHistory } from "./browser-history.js";

// happy-dom provides window.history + popstate; the tests below use
// the ambient `window` global that vitest supplies via the happy-dom
// environment. Each test resets the URL to `/` and unbinds any
// leftover listener from the previous case.

describe("installBrowserHistory (happy-dom)", () => {
  beforeEach(() => {
    // Reset URL to a known base. happy-dom's history.replaceState
    // is used rather than location assignment so we don't trigger
    // a navigation.
    window.history.replaceState(null, "", "/");
  });

  it("push writes to window.history.state + notifies listeners", () => {
    const { history, unbind } = installBrowserHistory();
    const seen: string[] = [];
    history.listen((u) => seen.push(u));

    history.push("/foo?bar=1");
    expect(window.location.pathname).toBe("/foo");
    expect(window.location.search).toBe("?bar=1");
    expect(seen).toEqual(["/foo?bar=1"]);
    unbind();
  });

  it("replace swaps the top entry", () => {
    const { history, unbind } = installBrowserHistory();
    const seen: string[] = [];
    history.listen((u) => seen.push(u));

    history.push("/a");
    history.replace("/a2");
    expect(seen).toEqual(["/a", "/a2"]);
    expect(window.location.pathname).toBe("/a2");
    unbind();
  });

  it("location() reads pathname + search", () => {
    const { history, unbind } = installBrowserHistory();
    history.push("/foo?q=1");
    expect(history.location()).toBe("/foo?q=1");
    unbind();
  });

  it("dispatches on popstate (back / forward)", () => {
    const { history, unbind } = installBrowserHistory();
    const seen: string[] = [];
    history.listen((u) => seen.push(u));

    history.push("/a");
    history.push("/b");
    seen.length = 0;
    // Manually fire the popstate the browser would emit on back().
    // happy-dom's `back()` does NOT walk the internal stack the same
    // way a real browser does, so we simulate by directly rewriting
    // + dispatching popstate.
    window.history.replaceState(null, "", "/a");
    window.dispatchEvent(new PopStateEvent("popstate"));

    expect(seen).toEqual(["/a"]);
    unbind();
  });

  it("unbind removes the popstate listener", () => {
    const { history, unbind } = installBrowserHistory();
    const seen: string[] = [];
    history.listen((u) => seen.push(u));
    unbind();
    // After unbind, dispatched popstate does NOT reach the listener.
    window.history.replaceState(null, "", "/gone");
    window.dispatchEvent(new PopStateEvent("popstate"));
    expect(seen).toEqual([]);
  });

  it("throws when no window is available (SSR safety)", () => {
    // Explicitly pass `undefined` — the module's `options.window ??
    // globalThis.window` fallback picks up the ambient window in
    // happy-dom, so we pass a fake globalThis instead to prove the
    // guard. Constructing a full alternate globalThis is overkill —
    // just call with a caller-forged options.window of undefined
    // AND null out the ambient window for the length of this check.
    const savedWindow = (globalThis as { window?: Window }).window;
    delete (globalThis as { window?: Window }).window;
    try {
      expect(() => installBrowserHistory()).toThrow(/requires a Window/);
    } finally {
      (globalThis as { window?: Window }).window = savedWindow;
    }
  });
});
