// host.test.ts — the DashboardHost integration test surface.
//
// Every describe block targets one of the design commitments in
// host.ts's file header (composition / disposal / role-gates /
// selection linking / per-panel errors).

import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type {
  CompiledDashboard,
  CompiledSource,
  CompiledVisualization,
} from "@wasmos/visualization-ir";
import type {
  Column,
  Dataset as VizDataset,
  Row,
} from "@wasmos/protocol/viz";
import type { Dataset, Subscription } from "@wasmos/dataset";
import type { Principal } from "@wasmos/auth";
import type { AuthRuntime } from "@vela/auth-reactive";
import { defineVelaChart, VelaChart } from "@wasmos/visualization/vela-chart";
import { createDashboardHost } from "./host.js";
import type {
  DashboardHandle,
  DatasetProvider,
} from "./types.js";
import { VELA_ROLE_CLAIM_URI } from "./auth-gate.js";

// -----------------------------------------------------------------
// Test helpers
// -----------------------------------------------------------------

const COLUMNS: Column[] = [
  { name: "x", type: { tag: "string-type" } },
  { name: "y", type: { tag: "number-type" } },
];

const N = (val: number): Row["cells"][number] => ({
  tag: "number-cell",
  val,
});
const S = (val: string): Row["cells"][number] => ({
  tag: "string-cell",
  val,
});
const row = (...cells: Row["cells"]): Row => ({ cells });

function dataset(rows: Row[]): VizDataset {
  return { columns: COLUMNS, rows };
}

function makePanelViz(name: string): CompiledVisualization {
  const source: CompiledSource = {
    name: "d",
    query: `SELECT x, y FROM ${name}`,
    columns: [
      { name: "x", columnType: "string" },
      { name: "y", columnType: "number" },
    ],
  };
  return {
    name,
    sources: [source],
    marks: [
      {
        type: "bar",
        encodings: [
          { channel: "x", value: { kind: "column", column: "x" } },
          { channel: "y", value: { kind: "column", column: "y" } },
        ],
      },
    ],
    interactions: [{ event: "click", action: "emit-selection" }],
    style: { padding: null, axisRoles: [] },
    requiredRoles: [],
  };
}

/** Build a fresh compiled dashboard manifest programmatically —
 * cheaper than compiling one from source per test. */
function makeCompiledDashboard(input: {
  filters?: Array<{ name: string; default: string; options: string[] }>;
  panels: Array<{
    title: string;
    ref?: string;
    roles?: string[]; // primary role membership for the panel gate
    linkFrom?: string;
  }>;
  dashboardRoles?: string[];
  name?: string;
}): CompiledDashboard {
  const filters = (input.filters ?? []).map((f) => ({
    name: f.name,
    default: f.default,
    options: f.options,
  }));
  const dashboardAuthorization = input.dashboardRoles
    ? [
        {
          kind: "require role in",
          roles: input.dashboardRoles,
          predicate: `(in principal.role (role-set ${input.dashboardRoles
            .map((r) => `"${r}"`)
            .join(" ")}))`,
        },
      ]
    : [];
  const panels = input.panels.map((p) => {
    const ref = p.ref ?? p.title.toLowerCase().replace(/\s+/g, "-");
    return {
      title: p.title,
      visualizationRef: ref,
      visualization: makePanelViz(ref),
      authorization: p.roles
        ? [
            {
              kind: "require role in",
              roles: p.roles,
              predicate: `(in principal.role (role-set ${p.roles
                .map((r) => `"${r}"`)
                .join(" ")}))`,
            },
          ]
        : [],
    };
  });
  const selectionGraph = input.panels
    .filter((p) => p.linkFrom)
    .map((p) => ({ from: p.linkFrom!, to: p.title }));
  const referencedVisualizations = Array.from(
    new Set(panels.map((p) => p.visualizationRef)),
  ).sort();
  return {
    name: input.name ?? "d",
    version: null,
    dashboardAuthorization,
    filters,
    panels,
    selectionGraph,
    referencedVisualizations,
  };
}

/** In-memory dataset provider — records every resolve, keeps a
 * live subscription per resolve, exposes hooks so a test can push a
 * fresh dataset (which fans an initial + never a delta — the mock
 * treats each resolve as a fresh subscription anchor). */
class RecordingProvider implements DatasetProvider {
  public resolves: Array<{ query: string; params: Record<string, unknown> }> =
    [];
  public failures = new Map<string, Error>();
  public defaultRows: Row[] = [row(S("a"), N(1))];
  public perQueryRows = new Map<string, Row[]>();
  public perParamsRows: Array<{
    predicate: (params: Record<string, unknown>) => boolean;
    rows: Row[];
  }> = [];
  public activeSubs: Set<MockSub> = new Set();

  async resolve(
    query: string,
    params?: Record<string, unknown>,
  ): Promise<Dataset> {
    const p = params ?? {};
    this.resolves.push({ query, params: p });
    const failure = this.failures.get(query);
    if (failure) throw failure;
    const rowsFromPredicate = this.perParamsRows.find((entry) =>
      entry.predicate(p),
    );
    const rows =
      rowsFromPredicate?.rows ??
      this.perQueryRows.get(query) ??
      this.defaultRows;
    const provider = this;
    return {
      async query() {
        return dataset(rows);
      },
      async subscribe() {
        const sub = new MockSub(dataset(rows));
        provider.activeSubs.add(sub);
        return sub;
      },
      async apply() {
        throw new Error("mock: apply not supported");
      },
    };
  }
}

class MockSub implements Subscription {
  private queue: Array<{ tag: "initial" | "delta-update"; val: unknown }> = [];
  private waiters: Array<(u: unknown) => void> = [];
  public closed = false;

  constructor(initial: VizDataset) {
    this.queue.push({ tag: "initial", val: initial });
  }

  async next(): Promise<{ tag: "initial" | "delta-update"; val: unknown } | null> {
    if (this.closed) return null;
    const pending = this.queue.shift();
    if (pending) return pending;
    return new Promise((resolve) => {
      this.waiters.push(resolve);
    }) as Promise<{ tag: "initial" | "delta-update"; val: unknown }>;
  }

  close(): void {
    if (this.closed) return;
    this.closed = true;
    for (const w of this.waiters.splice(0)) w(null);
  }
}

/** Minimal test-side auth runtime — mirrors the FakeRuntime
 * @vela/auth-reactive uses. */
class TestAuthRuntime implements AuthRuntime {
  private principal: Principal | undefined;
  private listeners = new Set<() => void>();

  constructor(initial?: Principal) {
    this.principal = initial;
  }

  getPrincipal(): Principal | undefined {
    return this.principal;
  }

  subscribe(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  set(next: Principal | undefined): void {
    this.principal = next;
    for (const l of Array.from(this.listeners)) l();
  }
}

function principalWithRole(role: string): Principal {
  return {
    id: "user-1",
    kind: { tag: "human-user" },
    issuer: "vela:test",
    claims: [{ uri: VELA_ROLE_CLAIM_URI, value: role }],
  };
}

/** Await enough microtasks + async ticks for the mount pipeline to
 * settle. The pipeline is: cell change → subscribe callback →
 * async resubscribePanel → dataset.resolve → dataset.subscribe →
 * chart.setData → chart microtask render. */
async function settle(): Promise<void> {
  for (let i = 0; i < 8; i++) {
    await Promise.resolve();
  }
}

// -----------------------------------------------------------------
// Suite
// -----------------------------------------------------------------

beforeEach(() => {
  defineVelaChart();
});

afterEach(() => {
  document.body.innerHTML = "";
});

describe("createDashboardHost — mount shape", () => {
  it("mounts a manifest with zero panels", async () => {
    const compiled = makeCompiledDashboard({ panels: [] });
    const provider = new RecordingProvider();
    const el = document.createElement("div");
    document.body.appendChild(el);
    const host = createDashboardHost();
    const handle = host.mount(el, compiled, {
      datasetProvider: provider,
    });
    await settle();
    expect(handle.panels()).toEqual([]);
    expect(provider.resolves).toEqual([]);
    handle.dispose();
  });

  it("mounts one panel and creates a <vela-chart> element for it", async () => {
    const compiled = makeCompiledDashboard({
      panels: [{ title: "Rev" }],
    });
    const provider = new RecordingProvider();
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: provider,
    });
    await settle();
    const panels = handle.panels();
    expect(panels).toHaveLength(1);
    expect(panels[0]!.title).toBe("Rev");
    expect(panels[0]!.visible()).toBe(true);
    const chart = panels[0]!.element();
    expect(chart).not.toBeNull();
    expect(chart!.tagName.toLowerCase()).toBe("vela-chart");
    expect(chart!.getAttribute("data-vela-dashboard-panel")).toBe("Rev");
    expect(chart!.isConnected).toBe(true);
    handle.dispose();
  });

  it("mounts N panels in manifest order and stamps a data attribute per panel", async () => {
    const compiled = makeCompiledDashboard({
      panels: [
        { title: "A" },
        { title: "B" },
        { title: "C" },
      ],
    });
    const provider = new RecordingProvider();
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: provider,
    });
    await settle();
    expect(handle.panels().map((p) => p.title)).toEqual(["A", "B", "C"]);
    const charts = el.querySelectorAll("vela-chart");
    expect(charts).toHaveLength(3);
    expect(charts[0]!.getAttribute("data-vela-dashboard-panel")).toBe("A");
    expect(charts[1]!.getAttribute("data-vela-dashboard-panel")).toBe("B");
    expect(charts[2]!.getAttribute("data-vela-dashboard-panel")).toBe("C");
    handle.dispose();
  });

  it("stamps the dashboard name on the panels container element", async () => {
    const compiled = makeCompiledDashboard({
      name: "engineering-metrics",
      panels: [{ title: "P" }],
    });
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: new RecordingProvider(),
    });
    await settle();
    const container = el.querySelector<HTMLElement>(
      "[data-vela-dashboard='engineering-metrics']",
    );
    expect(container).not.toBeNull();
    handle.dispose();
  });

  it("exposes the compiled manifest on the handle", () => {
    const compiled = makeCompiledDashboard({ panels: [{ title: "P" }] });
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: new RecordingProvider(),
    });
    expect(handle.compiled).toBe(compiled);
    handle.dispose();
  });
});

describe("filter cells + subscribe params", () => {
  it("seeds each filter cell from the compiled default", () => {
    const compiled = makeCompiledDashboard({
      filters: [
        { name: "range", default: "last-24h", options: ["last-1h", "last-24h"] },
      ],
      panels: [{ title: "P" }],
    });
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: new RecordingProvider(),
    });
    expect(handle.filterCell("range").get()).toBe("last-24h");
    handle.dispose();
  });

  it("filterInitial overrides the compiled default when present", () => {
    const compiled = makeCompiledDashboard({
      filters: [
        { name: "range", default: "last-24h", options: ["last-1h", "last-24h"] },
      ],
      panels: [{ title: "P" }],
    });
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: new RecordingProvider(),
      filterInitial: { range: "last-1h" },
    });
    expect(handle.filterCell("range").get()).toBe("last-1h");
    handle.dispose();
  });

  it("threads current filter values into every panel's resolve params", async () => {
    const compiled = makeCompiledDashboard({
      filters: [
        { name: "range", default: "last-24h", options: ["last-1h", "last-24h"] },
      ],
      panels: [{ title: "P" }],
    });
    const provider = new RecordingProvider();
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: provider,
    });
    await settle();
    expect(provider.resolves).toHaveLength(1);
    expect(provider.resolves[0]!.params["range"]).toBe("last-24h");
    handle.dispose();
  });

  it("setFilter → cell flip → panel re-resolves with the new value", async () => {
    const compiled = makeCompiledDashboard({
      filters: [
        { name: "range", default: "last-24h", options: ["last-1h", "last-24h"] },
      ],
      panels: [{ title: "P" }],
    });
    const provider = new RecordingProvider();
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: provider,
    });
    await settle();
    const before = provider.resolves.length;
    handle.setFilter("range", "last-1h");
    await settle();
    expect(provider.resolves.length).toBeGreaterThan(before);
    const last = provider.resolves[provider.resolves.length - 1]!;
    expect(last.params["range"]).toBe("last-1h");
    handle.dispose();
  });

  it("setFilter to the same value is a no-op (no fresh resolve)", async () => {
    const compiled = makeCompiledDashboard({
      filters: [
        { name: "range", default: "last-24h", options: ["last-24h"] },
      ],
      panels: [{ title: "P" }],
    });
    const provider = new RecordingProvider();
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: provider,
    });
    await settle();
    const before = provider.resolves.length;
    handle.setFilter("range", "last-24h");
    await settle();
    expect(provider.resolves.length).toBe(before);
    handle.dispose();
  });

  it("filterCell throws on an unknown filter name", () => {
    const compiled = makeCompiledDashboard({ panels: [{ title: "P" }] });
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: new RecordingProvider(),
    });
    expect(() => handle.filterCell("nope")).toThrow(/unknown filter/);
    handle.dispose();
  });

  it("setFilter throws on an unknown filter name", () => {
    const compiled = makeCompiledDashboard({ panels: [{ title: "P" }] });
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: new RecordingProvider(),
    });
    expect(() => handle.setFilter("nope", "x")).toThrow(/unknown filter/);
    handle.dispose();
  });
});

describe("data plumbing", () => {
  it("pipes the subscription's initial payload into chart.setData", async () => {
    const compiled = makeCompiledDashboard({ panels: [{ title: "P" }] });
    const provider = new RecordingProvider();
    provider.defaultRows = [row(S("a"), N(1)), row(S("b"), N(2))];
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: provider,
    });
    await settle();
    const chart = handle.panels()[0]!.element() as VelaChart;
    const state = chart.getRuntime()!.getState();
    expect(state.dataset.rows).toHaveLength(2);
    handle.dispose();
  });

  it("binds the panel's compiled visualization onto the chart", async () => {
    const compiled = makeCompiledDashboard({ panels: [{ title: "P" }] });
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: new RecordingProvider(),
    });
    await settle();
    const chart = handle.panels()[0]!.element() as VelaChart;
    expect(chart.getVisualization()).toBeDefined();
    expect(chart.getVisualization()!.marks[0]!.type).toBe("bar");
    // The chart reflects the mark type onto its `type` attribute.
    expect(chart.getAttribute("type")).toBe("bar");
    handle.dispose();
  });
});

describe("selection linking", () => {
  it("a panel's brushed selection propagates through publishSelection", async () => {
    const compiled = makeCompiledDashboard({
      panels: [{ title: "Src" }, { title: "Tgt", linkFrom: "Src" }],
    });
    const provider = new RecordingProvider();
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: provider,
    });
    await settle();
    const initialTargetResolves = provider.resolves.filter((r) =>
      r.query.includes("tgt"),
    );
    expect(initialTargetResolves).toHaveLength(1);
    // Programmatic publishSelection on the source.
    handle.publishSelection("Src", { rows: [row(S("x"), N(9))] });
    await settle();
    const targetResolves = provider.resolves.filter((r) =>
      r.query.includes("tgt"),
    );
    // At least two — the mount resolve + the selection-driven resolve.
    expect(targetResolves.length).toBeGreaterThanOrEqual(2);
    const latest = targetResolves[targetResolves.length - 1]!;
    expect(latest.params["sel_Src"]).toBeDefined();
    handle.dispose();
  });

  it("the source panel's <vela-chart-selection> event drives publishSelection", async () => {
    const compiled = makeCompiledDashboard({
      panels: [{ title: "Src" }, { title: "Tgt", linkFrom: "Src" }],
    });
    const provider = new RecordingProvider();
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: provider,
    });
    await settle();
    const srcChart = handle.panels()[0]!.element()!;
    // Simulate a chart selection event.
    const selection = { rows: [row(S("m"), N(5))] };
    srcChart.dispatchEvent(
      new CustomEvent("vela-chart-selection", {
        detail: { selection, runtime: null },
        bubbles: true,
      }),
    );
    await settle();
    // The selection cell reflects the write.
    expect(handle.selectionCell("Src").get()).toEqual(selection);
    // The target resolves at least twice (mount + selection).
    const targetResolves = provider.resolves.filter((r) =>
      r.query.includes("tgt"),
    );
    expect(targetResolves.length).toBeGreaterThanOrEqual(2);
    handle.dispose();
  });

  it("selectionInitial seeds the source panel's selection before mount", async () => {
    const compiled = makeCompiledDashboard({
      panels: [{ title: "Src" }, { title: "Tgt", linkFrom: "Src" }],
    });
    const provider = new RecordingProvider();
    const el = document.createElement("div");
    document.body.appendChild(el);
    const initial = { rows: [row(S("s"), N(7))] };
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: provider,
      selectionInitial: { Src: initial },
    });
    await settle();
    // The target's FIRST resolve already carries the seeded selection.
    const targetResolves = provider.resolves.filter((r) =>
      r.query.includes("tgt"),
    );
    expect(targetResolves).toHaveLength(1);
    expect(targetResolves[0]!.params["sel_Src"]).toEqual(initial);
    handle.dispose();
  });

  it("selectionCell throws on an unknown panel title", () => {
    const compiled = makeCompiledDashboard({ panels: [{ title: "P" }] });
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: new RecordingProvider(),
    });
    expect(() => handle.selectionCell("nope")).toThrow(/unknown panel/);
    handle.dispose();
  });

  it("publishSelection throws on an unknown panel title", () => {
    const compiled = makeCompiledDashboard({ panels: [{ title: "P" }] });
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: new RecordingProvider(),
    });
    expect(() => handle.publishSelection("nope", 1)).toThrow(/unknown panel/);
    handle.dispose();
  });
});

describe("role gates", () => {
  it("a panel gated on a role the principal lacks is NOT mounted to the DOM", async () => {
    const compiled = makeCompiledDashboard({
      panels: [
        { title: "Public" },
        { title: "Revenue", roles: ["manager", "admin"] },
      ],
    });
    const auth = new TestAuthRuntime(principalWithRole("engineer"));
    const provider = new RecordingProvider();
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: provider,
      authRuntime: auth,
    });
    await settle();
    const panels = handle.panels();
    expect(panels[0]!.visible()).toBe(true);
    expect(panels[1]!.visible()).toBe(false);
    expect(panels[1]!.element()).toBeNull();
    const charts = el.querySelectorAll("vela-chart");
    expect(charts).toHaveLength(1);
    // Only the public panel resolved.
    expect(provider.resolves).toHaveLength(1);
    handle.dispose();
  });

  it("granting a role mid-session mounts the previously-hidden panel", async () => {
    const compiled = makeCompiledDashboard({
      panels: [{ title: "Revenue", roles: ["manager"] }],
    });
    const auth = new TestAuthRuntime(principalWithRole("engineer"));
    const provider = new RecordingProvider();
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: provider,
      authRuntime: auth,
    });
    await settle();
    expect(handle.panels()[0]!.visible()).toBe(false);
    expect(el.querySelectorAll("vela-chart")).toHaveLength(0);
    // Grant the role.
    auth.set(principalWithRole("manager"));
    await settle();
    expect(handle.panels()[0]!.visible()).toBe(true);
    expect(el.querySelectorAll("vela-chart")).toHaveLength(1);
    handle.dispose();
  });

  it("revoking a role mid-session tears the panel down cleanly", async () => {
    const compiled = makeCompiledDashboard({
      panels: [{ title: "Revenue", roles: ["manager"] }],
    });
    const auth = new TestAuthRuntime(principalWithRole("manager"));
    const provider = new RecordingProvider();
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: provider,
      authRuntime: auth,
    });
    await settle();
    expect(el.querySelectorAll("vela-chart")).toHaveLength(1);
    auth.set(principalWithRole("engineer"));
    await settle();
    expect(handle.panels()[0]!.visible()).toBe(false);
    expect(handle.panels()[0]!.element()).toBeNull();
    expect(el.querySelectorAll("vela-chart")).toHaveLength(0);
    handle.dispose();
  });

  it("missing authRuntime → panels with any authorization clause are invisible (fail-closed)", async () => {
    const compiled = makeCompiledDashboard({
      panels: [
        { title: "Public" },
        { title: "Revenue", roles: ["manager"] },
      ],
    });
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: new RecordingProvider(),
      // no authRuntime
    });
    await settle();
    expect(handle.panels()[0]!.visible()).toBe(true);
    expect(handle.panels()[1]!.visible()).toBe(false);
    handle.dispose();
  });

  it("dashboard-scope role gate hides EVERY panel when the principal lacks it", async () => {
    const compiled = makeCompiledDashboard({
      dashboardRoles: ["admin"],
      panels: [{ title: "P1" }, { title: "P2" }],
    });
    const auth = new TestAuthRuntime(principalWithRole("engineer"));
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: new RecordingProvider(),
      authRuntime: auth,
    });
    await settle();
    for (const p of handle.panels()) expect(p.visible()).toBe(false);
    expect(el.querySelectorAll("vela-chart")).toHaveLength(0);
    handle.dispose();
  });

  it("subscribeVisibility fires immediately with the current value + on flips", async () => {
    const compiled = makeCompiledDashboard({
      panels: [{ title: "Revenue", roles: ["manager"] }],
    });
    const auth = new TestAuthRuntime(principalWithRole("engineer"));
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: new RecordingProvider(),
      authRuntime: auth,
    });
    const seen: boolean[] = [];
    const unsub = handle.panels()[0]!.subscribeVisibility((v) => seen.push(v));
    // Wait a tick so the async flip observed by the immediate callback lands.
    await settle();
    auth.set(principalWithRole("manager"));
    await settle();
    expect(seen).toContain(false);
    expect(seen).toContain(true);
    unsub();
    handle.dispose();
  });
});

describe("dataset provider errors", () => {
  it("a resolve failure surfaces on the panel's error() — dashboard shell survives", async () => {
    const compiled = makeCompiledDashboard({
      panels: [{ title: "Good" }, { title: "Bad" }],
    });
    const provider = new RecordingProvider();
    provider.failures.set("SELECT x, y FROM bad", new Error("boom"));
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: provider,
    });
    await settle();
    expect(handle.panels()[0]!.error()).toBeNull();
    expect(handle.panels()[1]!.error()).not.toBeNull();
    expect(handle.panels()[1]!.error()!.message).toBe("boom");
    // The good panel is still mounted.
    expect(handle.panels()[0]!.element()).not.toBeNull();
    handle.dispose();
  });

  it("subscribeError fires immediately with null then with the error on failure", async () => {
    const compiled = makeCompiledDashboard({ panels: [{ title: "Bad" }] });
    const provider = new RecordingProvider();
    provider.failures.set("SELECT x, y FROM bad", new Error("boom"));
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: provider,
    });
    const seen: Array<Error | null> = [];
    const unsub = handle.panels()[0]!.subscribeError((e) => seen.push(e));
    await settle();
    expect(seen[0]).toBeNull();
    expect(seen[seen.length - 1]).not.toBeNull();
    unsub();
    handle.dispose();
  });

  it("a subsequent successful resolve clears the panel's error state", async () => {
    const compiled = makeCompiledDashboard({
      filters: [
        { name: "range", default: "a", options: ["a", "b"] },
      ],
      panels: [{ title: "P" }],
    });
    const provider = new RecordingProvider();
    provider.failures.set("SELECT x, y FROM p", new Error("boom-1"));
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: provider,
    });
    await settle();
    expect(handle.panels()[0]!.error()!.message).toBe("boom-1");
    // Clear the failure; flip the filter to trigger a resubscribe.
    provider.failures.clear();
    handle.setFilter("range", "b");
    await settle();
    expect(handle.panels()[0]!.error()).toBeNull();
    handle.dispose();
  });
});

describe("disposal", () => {
  it("handle.dispose removes every panel element from the DOM", async () => {
    const compiled = makeCompiledDashboard({
      panels: [{ title: "A" }, { title: "B" }],
    });
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: new RecordingProvider(),
    });
    await settle();
    expect(el.querySelectorAll("vela-chart")).toHaveLength(2);
    handle.dispose();
    expect(el.querySelectorAll("vela-chart")).toHaveLength(0);
    // The panels container itself is removed.
    expect(el.querySelector("[data-vela-dashboard]")).toBeNull();
  });

  it("handle.dispose closes every active dataset subscription", async () => {
    const compiled = makeCompiledDashboard({
      panels: [{ title: "A" }, { title: "B" }],
    });
    const provider = new RecordingProvider();
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: provider,
    });
    await settle();
    // Every recorded subscription should be OPEN before dispose.
    for (const sub of provider.activeSubs) expect(sub.closed).toBe(false);
    handle.dispose();
    // After dispose every sub must be closed.
    for (const sub of provider.activeSubs) expect(sub.closed).toBe(true);
  });

  it("handle.dispose is idempotent", async () => {
    const compiled = makeCompiledDashboard({ panels: [{ title: "P" }] });
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: new RecordingProvider(),
    });
    await settle();
    handle.dispose();
    expect(() => handle.dispose()).not.toThrow();
  });

  it("filter change after dispose does not fire fresh resolves", async () => {
    const compiled = makeCompiledDashboard({
      filters: [
        { name: "range", default: "a", options: ["a", "b"] },
      ],
      panels: [{ title: "P" }],
    });
    const provider = new RecordingProvider();
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: provider,
    });
    await settle();
    const before = provider.resolves.length;
    handle.dispose();
    handle.setFilter("range", "b");
    await settle();
    expect(provider.resolves.length).toBe(before);
  });

  it("per-panel dispose tears down JUST that panel", async () => {
    const compiled = makeCompiledDashboard({
      panels: [{ title: "A" }, { title: "B" }],
    });
    const el = document.createElement("div");
    document.body.appendChild(el);
    const handle = createDashboardHost().mount(el, compiled, {
      datasetProvider: new RecordingProvider(),
    });
    await settle();
    handle.panels()[0]!.dispose();
    await settle();
    expect(handle.panels()[0]!.visible()).toBe(false);
    expect(handle.panels()[0]!.element()).toBeNull();
    // The other panel is still mounted.
    expect(handle.panels()[1]!.visible()).toBe(true);
    expect(handle.panels()[1]!.element()).not.toBeNull();
    handle.dispose();
  });
});
