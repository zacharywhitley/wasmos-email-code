// Basic web-component contract tests for <vela-button>. happy-dom
// provides customElements + Shadow DOM. Real browser behaviour is
// covered by the Playwright form-workspace spec.

import { beforeEach, describe, expect, it } from "vitest";
import { defineVelaButton, VELA_BUTTON_PARTS, VelaButton } from "./index.js";

beforeEach(() => {
  document.body.innerHTML = "";
  // customElements is a global singleton; re-defining throws. Guarded
  // in defineVelaButton().
  defineVelaButton();
});

describe("<vela-button>", () => {
  it("registers as a custom element", () => {
    expect(customElements.get("vela-button")).toBe(VelaButton);
  });

  it("declares four parts (root, label, icon, spinner)", () => {
    expect(VELA_BUTTON_PARTS).toEqual(["root", "label", "icon", "spinner"]);
    expect(VelaButton.listParts()).toEqual(VELA_BUTTON_PARTS);
  });

  it("renders an internal button with part='root'", () => {
    const btn = document.createElement("vela-button");
    btn.textContent = "Save";
    document.body.appendChild(btn);
    const root = btn.shadowRoot?.querySelector('[part="root"]');
    expect(root).not.toBeNull();
    expect(root?.tagName).toBe("BUTTON");
  });

  it("defaults variant to primary when missing", () => {
    const btn = document.createElement("vela-button");
    document.body.appendChild(btn);
    expect(btn.getAttribute("variant")).toBe("primary");
  });

  it("keeps disabled state in sync with data-vela-state", () => {
    const btn = document.createElement("vela-button");
    document.body.appendChild(btn);
    btn.setAttribute("disabled", "");
    expect(btn.getAttribute("data-vela-state")).toContain("disabled");
    const root = btn.shadowRoot?.querySelector('[part="root"]') as HTMLButtonElement;
    expect(root.disabled).toBe(true);
    btn.removeAttribute("disabled");
    expect(btn.getAttribute("data-vela-state")).not.toContain("disabled");
    expect(root.disabled).toBe(false);
  });

  it("keeps loading state in sync with aria-busy + spinner visibility", () => {
    const btn = document.createElement("vela-button");
    document.body.appendChild(btn);
    btn.setAttribute("loading", "");
    expect(btn.getAttribute("data-vela-state")).toContain("loading");
    const root = btn.shadowRoot?.querySelector('[part="root"]') as HTMLButtonElement;
    expect(root.getAttribute("aria-busy")).toBe("true");
    const spinner = btn.shadowRoot?.querySelector('[part="spinner"]') as HTMLSpanElement;
    expect(spinner.hidden).toBe(false);
  });
});
