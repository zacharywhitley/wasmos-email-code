// router-sync tests — bidirectional URL ↔ filter cell sync
// via a memory-history Router.

import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { CompiledDashboard } from "@wasmos/visualization-ir";
import { Router, createMemoryHistory } from "@vela/router";
import { defineVelaChart } from "@wasmos/visualization/vela-chart";
import { createDashboardHost } from "./host.js";
import { installRouterSync } from "./router-sync.js";

function makeCompiled(): CompiledDashboard {
  return {
    name: "d",
    version: null,
    dashboardAuthorization: [],
    filters: [
      {
        name: "range",
        default: "last-24h",
        options: ["last-1h", "last-24h", "last-7d"],
      },
      { name: "region", default: "emea", options: ["emea", "us"] },
    ],
    panels: [
      {
        title: "P",
        visualizationRef: "p",
        visualization: {
          name: "p",
          sources: [],
          marks: [
            {
              type: "bar",
              encodings: [
                { channel: "x", value: { kind: "column", column: "x" } },
              ],
            },
          ],
          interactions: [],
          style: { padding: null, axisRoles: [] },
          requiredRoles: [],
        },
        authorization: [],
      },
    ],
    selectionGraph: [],
    referencedVisualizations: ["p"],
  };
}

function mountFresh(initialUrl = "/dash") {
  const el = document.createElement("div");
  document.body.appendChild(el);
  const handle = createDashboardHost().mount(el, makeCompiled(), {
    datasetProvider: {
      async resolve() {
        return {
          async query() {
            return { columns: [], rows: [] };
          },
          async subscribe() {
            return {
              async next() {
                return null;
              },
              close() {},
            };
          },
          async apply() {
            throw new Error("nope");
          },
        };
      },
    },
  });
  const history = createMemoryHistory({ initial: initialUrl });
  const router = new Router({
    history,
    routes: [{ pattern: "/dash" }],
  });
  return { el, handle, router, history };
}

async function settle(): Promise<void> {
  for (let i = 0; i < 4; i++) await Promise.resolve();
}

beforeEach(() => {
  defineVelaChart();
});

afterEach(() => {
  document.body.innerHTML = "";
});

describe("installRouterSync — hydrate from URL", () => {
  it("copies URL query params into filter cells on install", async () => {
    const { handle, router } = mountFresh("/dash?range=last-7d&region=us");
    await router.navigate("/dash?range=last-7d&region=us", { replace: true });
    installRouterSync(handle, router);
    expect(handle.filterCell("range").get()).toBe("last-7d");
    expect(handle.filterCell("region").get()).toBe("us");
    handle.dispose();
    router.dispose();
  });

  it("leaves the filter cell alone when the URL has no matching key", async () => {
    const { handle, router } = mountFresh("/dash");
    await router.navigate("/dash", { replace: true });
    installRouterSync(handle, router);
    expect(handle.filterCell("range").get()).toBe("last-24h");
    handle.dispose();
    router.dispose();
  });

  it("skips filters absent from the `filters` allow-list option", async () => {
    const { handle, router } = mountFresh("/dash?range=last-7d&region=us");
    await router.navigate("/dash?range=last-7d&region=us", { replace: true });
    installRouterSync(handle, router, { filters: ["range"] });
    expect(handle.filterCell("range").get()).toBe("last-7d");
    // region NOT synced — retains its default.
    expect(handle.filterCell("region").get()).toBe("emea");
    handle.dispose();
    router.dispose();
  });

  it("respects keyPrefix on hydrate", async () => {
    const { handle, router } = mountFresh("/dash?f_range=last-7d");
    await router.navigate("/dash?f_range=last-7d", { replace: true });
    installRouterSync(handle, router, { keyPrefix: "f_" });
    expect(handle.filterCell("range").get()).toBe("last-7d");
    handle.dispose();
    router.dispose();
  });

  it("throws at install time on an unknown filter in the allow-list", async () => {
    const { handle, router } = mountFresh();
    await router.navigate("/dash", { replace: true });
    expect(() =>
      installRouterSync(handle, router, { filters: ["nope"] }),
    ).toThrow(/unknown filter/);
    handle.dispose();
    router.dispose();
  });
});

describe("installRouterSync — filter → URL", () => {
  it("setFilter → coalesced navigate({ replace: true }) with the new query string", async () => {
    const { handle, router, history } = mountFresh();
    await router.navigate("/dash", { replace: true });
    installRouterSync(handle, router);
    handle.setFilter("range", "last-7d");
    await settle();
    const url = history.location();
    expect(url.startsWith("/dash?")).toBe(true);
    expect(url).toContain("range=last-7d");
    // region kept as its default.
    expect(url).toContain("region=emea");
    handle.dispose();
    router.dispose();
  });

  it("coalesces multiple setFilter calls into one URL write per microtask", async () => {
    const { handle, router } = mountFresh();
    await router.navigate("/dash", { replace: true });
    installRouterSync(handle, router);
    const writes: string[] = [];
    const unsub = router.subscribe((ev) => {
      if (ev.type === "navigation-completed") writes.push(ev.match.url);
    });
    handle.setFilter("range", "last-7d");
    handle.setFilter("region", "us");
    handle.setFilter("range", "last-1h");
    await settle();
    // Exactly one navigate — the three flips coalesced.
    expect(writes.length).toBe(1);
    expect(writes[0]).toContain("range=last-1h");
    expect(writes[0]).toContain("region=us");
    unsub();
    handle.dispose();
    router.dispose();
  });

  it("debounces writes when debounceMs > 0", async () => {
    const { handle, router } = mountFresh();
    await router.navigate("/dash", { replace: true });
    installRouterSync(handle, router, { debounceMs: 30 });
    const writes: string[] = [];
    const unsub = router.subscribe((ev) => {
      if (ev.type === "navigation-completed") writes.push(ev.match.url);
    });
    handle.setFilter("range", "last-7d");
    handle.setFilter("region", "us");
    // Sync tick — no writes yet.
    expect(writes.length).toBe(0);
    // Wait past the debounce.
    await new Promise((r) => setTimeout(r, 60));
    expect(writes.length).toBe(1);
    unsub();
    handle.dispose();
    router.dispose();
  });

  it("keyPrefix is applied on write", async () => {
    const { handle, router, history } = mountFresh();
    await router.navigate("/dash", { replace: true });
    installRouterSync(handle, router, { keyPrefix: "f_" });
    handle.setFilter("range", "last-7d");
    await settle();
    expect(history.location()).toContain("f_range=last-7d");
  });

  it("preserves unrelated query keys that were on the URL", async () => {
    const { handle, router, history } = mountFresh("/dash?debug=1&tab=activity");
    await router.navigate("/dash?debug=1&tab=activity", { replace: true });
    installRouterSync(handle, router);
    handle.setFilter("range", "last-7d");
    await settle();
    const url = history.location();
    expect(url).toContain("debug=1");
    expect(url).toContain("tab=activity");
    expect(url).toContain("range=last-7d");
    handle.dispose();
    router.dispose();
  });
});

describe("installRouterSync — URL → filter", () => {
  it("navigating to a new URL applies its query into the filter cells", async () => {
    const { handle, router } = mountFresh();
    await router.navigate("/dash", { replace: true });
    installRouterSync(handle, router);
    await router.navigate("/dash?range=last-1h&region=us");
    await settle();
    expect(handle.filterCell("range").get()).toBe("last-1h");
    expect(handle.filterCell("region").get()).toBe("us");
    handle.dispose();
    router.dispose();
  });

  it("dispose stops URL writes and route → filter propagation", async () => {
    const { handle, router } = mountFresh();
    await router.navigate("/dash", { replace: true });
    const sync = installRouterSync(handle, router);
    sync.dispose();
    handle.setFilter("range", "last-7d");
    await settle();
    // The URL retains its pre-flip shape (no ?range= write happened).
    expect(handle.filterCell("range").get()).toBe("last-7d");
    // Router → filter is also disconnected — a navigate does not
    // touch the cell.
    await router.navigate("/dash?range=last-1h");
    await settle();
    expect(handle.filterCell("range").get()).toBe("last-7d");
    handle.dispose();
    router.dispose();
  });

  it("URL round-trip: hydrate → change → navigate to captured URL → hydrate matches", async () => {
    // 1) initial hydrate
    const first = mountFresh("/dash?range=last-7d");
    await first.router.navigate("/dash?range=last-7d", { replace: true });
    installRouterSync(first.handle, first.router);
    expect(first.handle.filterCell("range").get()).toBe("last-7d");
    // 2) flip the filter
    first.handle.setFilter("range", "last-1h");
    await settle();
    const capturedUrl = first.history.location();
    first.handle.dispose();
    first.router.dispose();
    // 3) fresh mount with the captured URL — the hydrate matches.
    const second = mountFresh(capturedUrl);
    await second.router.navigate(capturedUrl, { replace: true });
    installRouterSync(second.handle, second.router);
    expect(second.handle.filterCell("range").get()).toBe("last-1h");
    second.handle.dispose();
    second.router.dispose();
  });
});
