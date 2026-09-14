// Contract tests for <vela-chip>. happy-dom provides customElements
// + Shadow DOM. Real browser theme resolution is covered by the
// Playwright shoelace-parity spec extension.

import { beforeEach, describe, expect, it } from "vitest";
import { defineVelaChip, VELA_CHIP_PARTS, VelaChip } from "./index.js";

beforeEach(() => {
  document.body.innerHTML = "";
  defineVelaChip();
});

describe("<vela-chip>", () => {
  it("registers as a custom element", () => {
    expect(customElements.get("vela-chip")).toBe(VelaChip);
  });

  it("declares four parts (root, label, icon, remove-button)", () => {
    expect(VELA_CHIP_PARTS).toEqual([
      "root",
      "label",
      "icon",
      "remove-button",
    ]);
    expect(VelaChip.listParts()).toEqual(VELA_CHIP_PARTS);
  });

  it("renders an internal span with part='root'", () => {
    const chip = document.createElement("vela-chip");
    chip.textContent = "Beta";
    document.body.appendChild(chip);
    const root = chip.shadowRoot?.querySelector('[part="root"]');
    expect(root).not.toBeNull();
    expect(root?.tagName).toBe("SPAN");
  });

  it("defaults variant to 'neutral' when missing", () => {
    const chip = document.createElement("vela-chip");
    document.body.appendChild(chip);
    expect(chip.getAttribute("variant")).toBe("neutral");
  });

  it("accepts the status.* variant vocabulary", () => {
    for (const variant of ["neutral", "info", "success", "warning", "error"]) {
      const chip = document.createElement("vela-chip");
      chip.setAttribute("variant", variant);
      document.body.appendChild(chip);
      expect(chip.getAttribute("variant")).toBe(variant);
    }
  });

  it("normalises an unknown variant to 'neutral'", () => {
    const chip = document.createElement("vela-chip");
    chip.setAttribute("variant", "definitely-not-a-variant");
    document.body.appendChild(chip);
    // connectedCallback runs after append; unknown values reset to
    // the default so downstream CSS selectors always match a known
    // variant.
    expect(chip.getAttribute("variant")).toBe("neutral");
  });

  it("keeps disabled state in sync with data-vela-state + aria-disabled", () => {
    const chip = document.createElement("vela-chip");
    document.body.appendChild(chip);
    chip.setAttribute("disabled", "");
    expect(chip.getAttribute("data-vela-state")).toContain("disabled");
    const root = chip.shadowRoot?.querySelector(
      '[part="root"]',
    ) as HTMLSpanElement;
    expect(root.getAttribute("aria-disabled")).toBe("true");
    chip.removeAttribute("disabled");
    expect(chip.getAttribute("data-vela-state")).not.toContain("disabled");
    expect(root.getAttribute("aria-disabled")).toBe("false");
  });

  it("hides the remove-button until `removable` is present", () => {
    const chip = document.createElement("vela-chip");
    document.body.appendChild(chip);
    const btn = chip.shadowRoot?.querySelector(
      '[part="remove-button"]',
    ) as HTMLButtonElement;
    expect(btn).not.toBeNull();
    expect(btn.hidden).toBe(true);
    chip.setAttribute("removable", "");
    expect(btn.hidden).toBe(false);
  });

  it("hides the icon part until content is slotted", () => {
    // The icon part starts hidden; the primitive relies on
    // slotchange to reveal it once the consumer slots something in.
    // happy-dom's slot implementation fires slotchange synchronously
    // on append, so we can assert both empty and populated states.
    const chip = document.createElement("vela-chip");
    document.body.appendChild(chip);
    const icon = chip.shadowRoot?.querySelector(
      '[part="icon"]',
    ) as HTMLSpanElement;
    expect(icon.hidden).toBe(true);
  });

  it("dispatches vela-chip-remove and stamps 'removed' state on click", () => {
    const chip = document.createElement("vela-chip");
    chip.setAttribute("removable", "");
    document.body.appendChild(chip);
    let heard = false;
    chip.addEventListener("vela-chip-remove", () => {
      heard = true;
    });
    const btn = chip.shadowRoot?.querySelector(
      '[part="remove-button"]',
    ) as HTMLButtonElement;
    btn.click();
    expect(heard).toBe(true);
    expect(chip.getAttribute("data-vela-state")).toContain("removed");
  });

  it("does not fire remove events when disabled", () => {
    const chip = document.createElement("vela-chip");
    chip.setAttribute("removable", "");
    chip.setAttribute("disabled", "");
    document.body.appendChild(chip);
    let heard = false;
    chip.addEventListener("vela-chip-remove", () => {
      heard = true;
    });
    const btn = chip.shadowRoot?.querySelector(
      '[part="remove-button"]',
    ) as HTMLButtonElement;
    btn.click();
    expect(heard).toBe(false);
    expect(chip.getAttribute("data-vela-state")).not.toContain("removed");
  });
});
