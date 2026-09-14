// Contract tests for <vela-checkbox>. happy-dom provides
// customElements + Shadow DOM.

import { beforeEach, describe, expect, it } from "vitest";
import {
  defineVelaCheckbox,
  VELA_CHECKBOX_PARTS,
  VelaCheckbox,
} from "./index.js";

beforeEach(() => {
  document.body.innerHTML = "";
  defineVelaCheckbox();
});

describe("<vela-checkbox>", () => {
  it("registers as a custom element", () => {
    expect(customElements.get("vela-checkbox")).toBe(VelaCheckbox);
  });

  it("declares four parts", () => {
    expect(VELA_CHECKBOX_PARTS).toEqual(["root", "box", "checkmark", "label"]);
    expect(VelaCheckbox.listParts()).toEqual(VELA_CHECKBOX_PARTS);
  });

  it("renders a native <input type=checkbox> inside the shadow root", () => {
    const cb = document.createElement("vela-checkbox");
    document.body.appendChild(cb);
    const input = cb.shadowRoot?.querySelector('input[type="checkbox"]');
    expect(input).not.toBeNull();
  });

  it("defaults variant to 'default' when missing", () => {
    const cb = document.createElement("vela-checkbox");
    document.body.appendChild(cb);
    expect(cb.getAttribute("variant")).toBe("default");
  });

  it("checked attribute stamps data-vela-state and reflects to input", () => {
    const cb = document.createElement("vela-checkbox") as VelaCheckbox;
    document.body.appendChild(cb);
    cb.setAttribute("checked", "");
    expect(cb.getAttribute("data-vela-state")).toContain("checked");
    const input = cb.shadowRoot?.querySelector(
      'input[type="checkbox"]',
    ) as HTMLInputElement;
    expect(input.checked).toBe(true);
    cb.removeAttribute("checked");
    expect(input.checked).toBe(false);
  });

  it("re-dispatches change events on the host", () => {
    const cb = document.createElement("vela-checkbox") as VelaCheckbox;
    document.body.appendChild(cb);
    let heard = false;
    cb.addEventListener("change", () => {
      heard = true;
    });
    const input = cb.shadowRoot?.querySelector(
      'input[type="checkbox"]',
    ) as HTMLInputElement;
    input.checked = true;
    input.dispatchEvent(new Event("change"));
    expect(heard).toBe(true);
    expect(cb.hasAttribute("checked")).toBe(true);
  });

  it("mirrors disabled attribute to the internal input", () => {
    const cb = document.createElement("vela-checkbox") as VelaCheckbox;
    document.body.appendChild(cb);
    cb.setAttribute("disabled", "");
    const input = cb.shadowRoot?.querySelector(
      'input[type="checkbox"]',
    ) as HTMLInputElement;
    expect(input.disabled).toBe(true);
    expect(cb.getAttribute("data-vela-state")).toContain("disabled");
  });
});
