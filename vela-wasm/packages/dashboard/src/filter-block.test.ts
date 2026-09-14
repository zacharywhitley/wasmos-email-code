// filter-block tests — exercises the optional filter-chrome helper.

import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { CompiledDashboard } from "@wasmos/visualization-ir";
import { defineVelaChart } from "@wasmos/visualization/vela-chart";
import { createDashboardHost } from "./host.js";
import { renderFilterSelects } from "./filter-block.js";
import type { DashboardHandle } from "./types.js";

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

function mountFresh(): { el: HTMLElement; handle: DashboardHandle } {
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
  return { el, handle };
}

beforeEach(() => {
  defineVelaChart();
});

afterEach(() => {
  document.body.innerHTML = "";
});

describe("renderFilterSelects", () => {
  it("renders one <select> per compiled filter", () => {
    const { el, handle } = mountFresh();
    const container = document.createElement("div");
    el.appendChild(container);
    renderFilterSelects(container, handle);
    const selects = container.querySelectorAll("select");
    expect(selects).toHaveLength(2);
    handle.dispose();
  });

  it("populates each select with the filter's options", () => {
    const { el, handle } = mountFresh();
    const container = document.createElement("div");
    el.appendChild(container);
    renderFilterSelects(container, handle);
    const rangeSelect = container.querySelector<HTMLSelectElement>(
      "select[data-vela-filter='range']",
    )!;
    expect(rangeSelect.querySelectorAll("option")).toHaveLength(3);
    expect(
      Array.from(rangeSelect.options).map((o) => o.value),
    ).toEqual(["last-1h", "last-24h", "last-7d"]);
    handle.dispose();
  });

  it("initialises each select's value to the cell's current value", () => {
    const { el, handle } = mountFresh();
    const container = document.createElement("div");
    el.appendChild(container);
    renderFilterSelects(container, handle);
    const rangeSelect = container.querySelector<HTMLSelectElement>(
      "select[data-vela-filter='range']",
    )!;
    expect(rangeSelect.value).toBe("last-24h");
    handle.dispose();
  });

  it("writing the select propagates to handle.filterCell", async () => {
    const { el, handle } = mountFresh();
    const container = document.createElement("div");
    el.appendChild(container);
    renderFilterSelects(container, handle);
    const rangeSelect = container.querySelector<HTMLSelectElement>(
      "select[data-vela-filter='range']",
    )!;
    rangeSelect.value = "last-7d";
    rangeSelect.dispatchEvent(new Event("change"));
    expect(handle.filterCell("range").get()).toBe("last-7d");
    handle.dispose();
  });

  it("handle.setFilter propagates back to the select's value", () => {
    const { el, handle } = mountFresh();
    const container = document.createElement("div");
    el.appendChild(container);
    renderFilterSelects(container, handle);
    const rangeSelect = container.querySelector<HTMLSelectElement>(
      "select[data-vela-filter='range']",
    )!;
    handle.setFilter("range", "last-1h");
    expect(rangeSelect.value).toBe("last-1h");
    handle.dispose();
  });

  it("returned dispose removes every rendered filter element", () => {
    const { el, handle } = mountFresh();
    const container = document.createElement("div");
    el.appendChild(container);
    const dispose = renderFilterSelects(container, handle);
    expect(container.children).toHaveLength(2);
    dispose();
    expect(container.children).toHaveLength(0);
    handle.dispose();
  });

  it("returned dispose stops propagating filter changes to the select", () => {
    const { el, handle } = mountFresh();
    const container = document.createElement("div");
    el.appendChild(container);
    const dispose = renderFilterSelects(container, handle);
    const rangeSelectRef = container.querySelector<HTMLSelectElement>(
      "select[data-vela-filter='range']",
    )!;
    dispose();
    // After dispose the select is detached; a further setFilter should
    // not throw and should not write into the (detached) DOM element.
    expect(() => handle.setFilter("range", "last-1h")).not.toThrow();
    // The reference we hold pre-dispose keeps its value from the
    // pre-dispose state — proves the cell listener is gone.
    expect(rangeSelectRef.value).toBe("last-24h");
    handle.dispose();
  });
});
