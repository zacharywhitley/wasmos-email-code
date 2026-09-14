// Contract tests for <vela-table>. Real table layout is exercised
// in Playwright.

import { beforeEach, describe, expect, it } from "vitest";
import { defineVelaTable, VELA_TABLE_PARTS, VelaTable } from "./index.js";

beforeEach(() => {
  document.body.innerHTML = "";
  defineVelaTable();
});

describe("<vela-table>", () => {
  it("registers as a custom element", () => {
    expect(customElements.get("vela-table")).toBe(VelaTable);
  });

  it("declares eight parts (including sort/filter/pagination stubs)", () => {
    expect(VELA_TABLE_PARTS).toEqual([
      "root",
      "header",
      "header-cell",
      "row",
      "cell",
      "sort-indicator",
      "filter-chip",
      "pagination",
    ]);
    expect(VelaTable.listParts()).toEqual(VELA_TABLE_PARTS);
  });

  it("renders an internal <table part='root'>", () => {
    const t = document.createElement("vela-table");
    document.body.appendChild(t);
    const root = t.shadowRoot?.querySelector('[part="root"]');
    expect(root).not.toBeNull();
    expect((root as HTMLElement).tagName.toLowerCase()).toBe("table");
  });

  it("declares thead + tbody + tfoot slot regions", () => {
    const t = document.createElement("vela-table");
    document.body.appendChild(t);
    const header = t.shadowRoot?.querySelector('[part="header"]');
    const pagination = t.shadowRoot?.querySelector('[part="pagination"]');
    expect(header).not.toBeNull();
    expect(pagination).not.toBeNull();
    expect((header as HTMLElement).tagName.toLowerCase()).toBe("thead");
    expect((pagination as HTMLElement).tagName.toLowerCase()).toBe("tfoot");
  });

  it("defaults variant to 'default' when missing", () => {
    const t = document.createElement("vela-table");
    document.body.appendChild(t);
    expect(t.getAttribute("variant")).toBe("default");
  });

  it("accepts striped and compact variants", () => {
    const t = document.createElement("vela-table");
    t.setAttribute("variant", "striped");
    document.body.appendChild(t);
    expect(t.getAttribute("variant")).toBe("striped");
    t.setAttribute("variant", "compact");
    expect(t.getAttribute("variant")).toBe("compact");
    t.setAttribute("variant", "bogus");
    // Invalid variants fall through — the CSS won't match a
    // known variant selector, which is the intended behavior.
    // (The component keeps the raw value so the assertion is
    // visible in DOM inspection tools.)
    expect(t.getAttribute("variant")).toBe("bogus");
  });

  it("stamps data-vela-state on connect (even if empty)", () => {
    const t = document.createElement("vela-table");
    document.body.appendChild(t);
    // Empty string is the intended value — vela-table has no
    // interactive states — but the attribute must be present so
    // the IR selector shape is queryable.
    expect(t.getAttribute("data-vela-state")).toBe("");
  });

  it("attach(mountEl) adopts the mount and marks attached mode", () => {
    const t = document.createElement("vela-table") as VelaTable;
    document.body.appendChild(t);
    const mount = document.createElement("div");
    mount.setAttribute("data-testid", "dt-mount");
    t.attach(mount);
    expect(t.getAttribute("data-vela-mount")).toBe("attached");
    expect(mount.parentElement).toBe(t);
    // Shadow chrome is swapped for a bare <slot> — no internal
    // <table part=root> in adopted mode, because the datatable's
    // own <table> is the visible surface.
    const shadowTable = t.shadowRoot?.querySelector("table");
    expect(shadowTable).toBeNull();
    const slot = t.shadowRoot?.querySelector("slot");
    expect(slot).not.toBeNull();
  });

  it("attach injects the adopted-mode stylesheet exactly once per doc", () => {
    const a = document.createElement("vela-table") as VelaTable;
    const b = document.createElement("vela-table") as VelaTable;
    document.body.appendChild(a);
    document.body.appendChild(b);
    a.attach(document.createElement("div"));
    b.attach(document.createElement("div"));
    const styles = document.head.querySelectorAll(
      "style[data-vela-table-adopted-css]",
    );
    expect(styles.length).toBe(1);
  });

  it("attach is idempotent for the same mount but rejects a swap", () => {
    const t = document.createElement("vela-table") as VelaTable;
    document.body.appendChild(t);
    const first = document.createElement("div");
    const second = document.createElement("div");
    t.attach(first);
    t.attach(first); // idempotent — no throw
    expect(() => t.attach(second)).toThrow(/one datatable mount per vela-table/);
  });
});
