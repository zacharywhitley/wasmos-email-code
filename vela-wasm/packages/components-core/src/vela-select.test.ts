// Contract tests for <vela-select>. Actual native rendering
// (dropdown open/close) is exercised in Playwright.

import { beforeEach, describe, expect, it } from "vitest";
import { defineVelaSelect, VELA_SELECT_PARTS, VelaSelect } from "./index.js";

beforeEach(() => {
  document.body.innerHTML = "";
  defineVelaSelect();
});

describe("<vela-select>", () => {
  it("registers as a custom element", () => {
    expect(customElements.get("vela-select")).toBe(VelaSelect);
  });

  it("declares five parts", () => {
    expect(VELA_SELECT_PARTS).toEqual([
      "root",
      "label",
      "field",
      "description",
      "error",
    ]);
    expect(VelaSelect.listParts()).toEqual(VELA_SELECT_PARTS);
  });

  it("renders an internal <select> with part='field'", () => {
    const sel = document.createElement("vela-select");
    document.body.appendChild(sel);
    const field = sel.shadowRoot?.querySelector('[part="field"]');
    expect(field).not.toBeNull();
    expect((field as HTMLElement).tagName.toLowerCase()).toBe("select");
  });

  it("rebuilds internal <option>s from light-DOM children", () => {
    const sel = document.createElement("vela-select");
    sel.setAttribute("value", "two");
    const one = document.createElement("option");
    one.value = "one";
    one.textContent = "One";
    const two = document.createElement("option");
    two.value = "two";
    two.textContent = "Two";
    sel.appendChild(one);
    sel.appendChild(two);
    document.body.appendChild(sel);
    const inner = sel.shadowRoot?.querySelector(
      '[part="field"]',
    ) as HTMLSelectElement;
    expect(inner.options.length).toBe(2);
    expect(inner.value).toBe("two");
  });

  it("re-dispatches change events on the host", () => {
    const sel = document.createElement("vela-select") as VelaSelect;
    const one = document.createElement("option");
    one.value = "one";
    one.textContent = "One";
    const two = document.createElement("option");
    two.value = "two";
    two.textContent = "Two";
    sel.appendChild(one);
    sel.appendChild(two);
    document.body.appendChild(sel);

    let heard = false;
    sel.addEventListener("change", () => {
      heard = true;
    });
    const inner = sel.shadowRoot?.querySelector(
      '[part="field"]',
    ) as HTMLSelectElement;
    inner.value = "two";
    inner.dispatchEvent(new Event("change"));
    expect(heard).toBe(true);
    expect(sel.getAttribute("value")).toBe("two");
  });

  it("mirrors disabled attribute to the internal select", () => {
    const sel = document.createElement("vela-select") as VelaSelect;
    document.body.appendChild(sel);
    sel.setAttribute("disabled", "");
    const inner = sel.shadowRoot?.querySelector(
      '[part="field"]',
    ) as HTMLSelectElement;
    expect(inner.disabled).toBe(true);
    expect(sel.getAttribute("data-vela-state")).toContain("disabled");
  });
});
