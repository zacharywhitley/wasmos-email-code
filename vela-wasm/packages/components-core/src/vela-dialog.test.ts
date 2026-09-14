// Contract tests for <vela-dialog>. happy-dom provides
// customElements + Shadow DOM. Real focus / click behaviour is
// covered by the Playwright spec.

import { beforeEach, describe, expect, it } from "vitest";
import { defineVelaDialog, VELA_DIALOG_PARTS, VelaDialog } from "./index.js";

beforeEach(() => {
  document.body.innerHTML = "";
  defineVelaDialog();
});

describe("<vela-dialog>", () => {
  it("registers as a custom element", () => {
    expect(customElements.get("vela-dialog")).toBe(VelaDialog);
  });

  it("declares seven parts", () => {
    expect(VELA_DIALOG_PARTS).toEqual([
      "scrim",
      "surface",
      "header",
      "title",
      "close-button",
      "body",
      "footer",
    ]);
    expect(VelaDialog.listParts()).toEqual(VELA_DIALOG_PARTS);
  });

  it("renders the surface + scrim in the shadow DOM", () => {
    const dlg = document.createElement("vela-dialog");
    document.body.appendChild(dlg);
    const surface = dlg.shadowRoot?.querySelector('[part="surface"]');
    const scrim = dlg.shadowRoot?.querySelector('[part="scrim"]');
    expect(surface).not.toBeNull();
    expect(scrim).not.toBeNull();
    // Both start hidden.
    expect((surface as HTMLElement).hidden).toBe(true);
    expect((scrim as HTMLElement).hidden).toBe(true);
  });

  it("defaults variant to 'default' when missing", () => {
    const dlg = document.createElement("vela-dialog");
    document.body.appendChild(dlg);
    expect(dlg.getAttribute("variant")).toBe("default");
  });

  it("stamps data-vela-state='open' when open attribute is set", () => {
    const dlg = document.createElement("vela-dialog");
    document.body.appendChild(dlg);
    (dlg as VelaDialog).open();
    expect(dlg.getAttribute("data-vela-state")).toContain("open");
    const surface = dlg.shadowRoot?.querySelector('[part="surface"]') as HTMLElement;
    expect(surface.hidden).toBe(false);
    (dlg as VelaDialog).close();
    expect(dlg.getAttribute("data-vela-state")).not.toContain("open");
    expect(surface.hidden).toBe(true);
  });

  it("dispatches vela-dialog-close with a reason on programmatic close", () => {
    const dlg = document.createElement("vela-dialog") as VelaDialog;
    document.body.appendChild(dlg);
    dlg.open();
    let reason: string | null = null;
    dlg.addEventListener("vela-dialog-close", (ev) => {
      reason = (ev as CustomEvent<{ reason: string }>).detail.reason;
    });
    dlg.close();
    expect(reason).toBe("api");
  });

  it("close-button click dispatches with reason='close-button'", () => {
    const dlg = document.createElement("vela-dialog") as VelaDialog;
    document.body.appendChild(dlg);
    dlg.open();
    let reason: string | null = null;
    dlg.addEventListener("vela-dialog-close", (ev) => {
      reason = (ev as CustomEvent<{ reason: string }>).detail.reason;
    });
    const btn = dlg.shadowRoot?.querySelector(
      '[part="close-button"]',
    ) as HTMLButtonElement;
    btn.click();
    expect(reason).toBe("close-button");
    expect(dlg.hasAttribute("open")).toBe(false);
  });
});
