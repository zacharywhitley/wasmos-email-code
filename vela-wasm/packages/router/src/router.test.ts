import { beforeEach, describe, expect, it } from "vitest";
import { derive, flushSync } from "@vela/reactive";
import { Router } from "./router.js";
import type { RouteMatch, RouterEvent } from "./types.js";
import { createMemoryHistory } from "./memory-history.js";

describe("Router.register", () => {
  it("compiles the pattern once at register time", () => {
    const r = new Router();
    r.register({ pattern: "/dashboard/:id" });
    // Second register of the same pattern is a bug — reject.
    expect(() => r.register({ pattern: "/dashboard/:id" })).toThrow(
      /already registered/,
    );
  });

  it("throws on a malformed pattern at register time (not at navigate time)", () => {
    const r = new Router();
    expect(() => r.register({ pattern: "no-slash" })).toThrow(
      /must start with '\/'/,
    );
  });
});

describe("Router.match", () => {
  it("returns the first pattern that matches by registration order", () => {
    const r = new Router({
      routes: [
        { pattern: "/repo/:owner/:name" },
        { pattern: "/repo/*catch" },
      ],
    });
    const m = r.match("/repo/vela/router");
    expect(m?.pattern).toBe("/repo/:owner/:name");
    expect(m?.params).toEqual({ owner: "vela", name: "router" });
  });

  it("returns null when no route matches", () => {
    const r = new Router({ routes: [{ pattern: "/foo" }] });
    expect(r.match("/bar")).toBeNull();
  });

  it("parses the query string into the match", () => {
    const r = new Router({ routes: [{ pattern: "/dashboard/:id" }] });
    const m = r.match("/dashboard/eng?range=7d");
    expect(m?.query).toEqual({ range: "7d" });
    expect(m?.url).toBe("/dashboard/eng?range=7d");
  });
});

describe("Router.navigate (memory history)", () => {
  it("commits a match and updates currentRoute", async () => {
    const history = createMemoryHistory();
    const r = new Router({
      history,
      routes: [{ pattern: "/dashboard/:id" }],
    });
    const cell = r.currentRoute();
    expect(cell.get()).toBeNull();

    await r.navigate("/dashboard/eng");
    expect(cell.get()?.pattern).toBe("/dashboard/:id");
    expect(cell.get()?.params).toEqual({ id: "eng" });
    expect(history.location()).toBe("/dashboard/eng");
    cell.dispose();
  });

  it("push adds a history entry (default)", async () => {
    const history = createMemoryHistory();
    const r = new Router({ history, routes: [{ pattern: "/*rest" }] });
    await r.navigate("/a");
    await r.navigate("/b");
    r.back();
    // Memory history back moves the cursor; location reflects it.
    expect(history.location()).toBe("/a");
    r.forward();
    expect(history.location()).toBe("/b");
  });

  it("replace does not add a history entry", async () => {
    const history = createMemoryHistory();
    const r = new Router({ history, routes: [{ pattern: "/*rest" }] });
    await r.navigate("/a");
    await r.navigate("/b", { replace: true });
    r.back();
    // /b replaced /a; back moves us to the initial "/" from the
    // memory-history constructor.
    expect(history.location()).toBe("/");
  });

  it("emits no-match for a URL that matches no route", async () => {
    const r = new Router({ routes: [{ pattern: "/foo" }] });
    const events: RouterEvent[] = [];
    r.subscribe((e) => events.push(e));
    await r.navigate("/bar");
    expect(events.map((e) => e.type)).toEqual([
      "navigation-started",
      "no-match",
    ]);
  });

  it("runs resolve before commit and awaits it", async () => {
    const seen: string[] = [];
    const r = new Router({
      routes: [
        {
          pattern: "/data/:id",
          async resolve(match) {
            await new Promise((r) => setTimeout(r, 5));
            seen.push(`resolve:${match.params.id}`);
          },
        },
      ],
    });
    const events: RouterEvent[] = [];
    r.subscribe((e) => events.push(e));
    await r.navigate("/data/xyz");
    expect(seen).toEqual(["resolve:xyz"]);
    // navigation-completed fires AFTER resolve settles.
    expect(events[events.length - 1]?.type).toBe("navigation-completed");
  });

  it("still commits when resolve throws, and emits resolve-failed", async () => {
    const r = new Router({
      routes: [
        {
          pattern: "/data",
          async resolve() {
            throw new Error("boom");
          },
        },
      ],
    });
    const events: RouterEvent[] = [];
    r.subscribe((e) => events.push(e));
    const cell = r.currentRoute();

    await r.navigate("/data");
    expect(events.map((e) => e.type)).toContain("resolve-failed");
    expect(events[events.length - 1]?.type).toBe("navigation-completed");
    expect(cell.get()?.pattern).toBe("/data");
    cell.dispose();
  });

  it("dedups a navigate to the current URL (uses replace, not push)", async () => {
    const history = createMemoryHistory();
    const r = new Router({ history, routes: [{ pattern: "/*rest" }] });
    await r.navigate("/a");
    // Manually push into history so location matches
    // Now navigate to /a AGAIN — should not add a stack entry.
    await r.navigate("/a");
    r.back();
    // Back moves us to the initial "/" from createMemoryHistory —
    // proving the second /a did NOT push a new entry.
    expect(history.location()).toBe("/");
  });
});

describe("Router guards", () => {
  it("allow → proceed", async () => {
    const r = new Router({
      routes: [
        { pattern: "/x", guard: () => ({ kind: "allow" }) },
      ],
    });
    const cell = r.currentRoute();
    await r.navigate("/x");
    expect(cell.get()?.pattern).toBe("/x");
    cell.dispose();
  });

  it("deny → do not navigate, emit guard-denied", async () => {
    const r = new Router({
      routes: [
        {
          pattern: "/private",
          guard: () => ({ kind: "deny", reason: "not for you" }),
        },
      ],
    });
    const events: RouterEvent[] = [];
    r.subscribe((e) => events.push(e));
    const cell = r.currentRoute();

    await r.navigate("/private");
    expect(cell.get()).toBeNull();
    const denied = events.find((e) => e.type === "guard-denied") as
      | Extract<RouterEvent, { type: "guard-denied" }>
      | undefined;
    expect(denied?.reason).toBe("not for you");
    cell.dispose();
  });

  it("redirect → navigate to the redirect target", async () => {
    const r = new Router({
      routes: [
        {
          pattern: "/private",
          guard: () => ({ kind: "redirect", to: "/login" }),
        },
        { pattern: "/login" },
      ],
    });
    const events: RouterEvent[] = [];
    r.subscribe((e) => events.push(e));
    const cell = r.currentRoute();

    await r.navigate("/private");
    expect(cell.get()?.pattern).toBe("/login");
    expect(events.map((e) => e.type)).toContain("guard-redirected");
    cell.dispose();
  });

  it("guards that throw are treated as deny", async () => {
    const r = new Router({
      routes: [
        {
          pattern: "/x",
          guard: () => {
            throw new Error("oops");
          },
        },
      ],
    });
    const events: RouterEvent[] = [];
    r.subscribe((e) => events.push(e));
    await r.navigate("/x");
    const denied = events.find((e) => e.type === "guard-denied");
    expect(denied).toBeDefined();
  });

  it("guard boolean shorthands: true ≡ allow, false ≡ deny", async () => {
    const r = new Router({
      routes: [
        { pattern: "/y", guard: () => true },
        { pattern: "/n", guard: () => false },
      ],
    });
    const events: RouterEvent[] = [];
    r.subscribe((e) => events.push(e));
    const cell = r.currentRoute();

    await r.navigate("/y");
    expect(cell.get()?.pattern).toBe("/y");
    await r.navigate("/n");
    expect(cell.get()?.pattern).toBe("/y"); // unchanged from denied nav
    const denies = events.filter((e) => e.type === "guard-denied");
    expect(denies.length).toBe(1);
    cell.dispose();
  });

  it("infinite redirect loop is capped by maxRedirects", async () => {
    const r = new Router({
      maxRedirects: 3,
      routes: [
        { pattern: "/a", guard: () => ({ kind: "redirect", to: "/b" }) },
        { pattern: "/b", guard: () => ({ kind: "redirect", to: "/a" }) },
      ],
    });
    const events: RouterEvent[] = [];
    r.subscribe((e) => events.push(e));
    await r.navigate("/a");
    const denied = events.filter((e) => e.type === "guard-denied");
    expect(denied.length).toBe(1);
    expect(
      (denied[0] as Extract<RouterEvent, { type: "guard-denied" }>).reason,
    ).toMatch(/maxRedirects/);
  });
});

describe("currentRoute cell + reactive graph", () => {
  beforeEach(() => {
    document.body.innerHTML = `<span id="badge">…</span>`;
  });

  it("a derive over currentRoute sees the pattern in the DOM after navigate", async () => {
    const r = new Router({
      routes: [{ pattern: "/x" }, { pattern: "/y" }],
    });
    const cell = r.currentRoute();
    derive("#badge", [cell], (values) => {
      const m = Object.values(values)[0] as RouteMatch | null;
      return m?.pattern ?? "(none)";
    });
    flushSync();
    expect(document.getElementById("badge")?.textContent).toBe("(none)");

    await r.navigate("/x");
    flushSync();
    expect(document.getElementById("badge")?.textContent).toBe("/x");

    await r.navigate("/y");
    flushSync();
    expect(document.getElementById("badge")?.textContent).toBe("/y");

    cell.dispose();
  });

  it("shares one history listener across multiple currentRoute handles", () => {
    let listenCalls = 0;
    // Wrap createMemoryHistory to count `listen` invocations.
    const inner = createMemoryHistory();
    const history: typeof inner = {
      ...inner,
      listen(cb) {
        listenCalls += 1;
        return inner.listen(cb);
      },
    };
    const r = new Router({ history });
    const a = r.currentRoute();
    const b = r.currentRoute();
    const c = r.currentRoute();
    expect(listenCalls).toBe(1);
    a.dispose();
    b.dispose();
    c.dispose();
  });

  it("re-installs the history listener after the last handle disposes", () => {
    let listenCalls = 0;
    const inner = createMemoryHistory();
    const history: typeof inner = {
      ...inner,
      listen(cb) {
        listenCalls += 1;
        return inner.listen(cb);
      },
    };
    const r = new Router({ history });
    const a = r.currentRoute();
    a.dispose();
    const b = r.currentRoute();
    expect(listenCalls).toBe(2);
    b.dispose();
  });

  it("handle.dispose is idempotent", () => {
    const r = new Router();
    const h = r.currentRoute();
    h.dispose();
    // A second dispose does NOT throw and does NOT double-decrement.
    h.dispose();
    // Fresh handle after the release should re-install and work.
    const h2 = r.currentRoute();
    expect(h2.get()).toBeNull();
    h2.dispose();
  });

  it("exposes the internal `.node` handle for reactive-graph integration", () => {
    const r = new Router();
    const h = r.currentRoute();
    expect((h as unknown as { node: unknown }).node).toBeDefined();
    h.dispose();
  });
});

describe("history-driven navigation (back/forward)", () => {
  it("commits when the history binding notifies with a new URL", async () => {
    const history = createMemoryHistory();
    const r = new Router({
      history,
      routes: [{ pattern: "/*rest" }],
    });
    const cell = r.currentRoute();
    await r.navigate("/a");
    await r.navigate("/b");
    expect(cell.get()?.url).toBe("/b");

    r.back();
    // Memory history's `back` fires listen synchronously; the Router
    // re-derives + commits without going through the pipeline
    // asynchronously. Give the microtask queue a chance to drain.
    await Promise.resolve();
    await Promise.resolve();
    expect(cell.get()?.url).toBe("/a");
    cell.dispose();
  });
});
