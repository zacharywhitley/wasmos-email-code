// Contract tests for <vela-input>. happy-dom provides
// customElements + Shadow DOM; native <input> behaviour is
// exercised at the Playwright level.

import { beforeEach, describe, expect, it } from "vitest";
import { defineVelaInput, VELA_INPUT_PARTS, VelaInput } from "./index.js";

beforeEach(() => {
  document.body.innerHTML = "";
  defineVelaInput();
});

describe("<vela-input>", () => {
  it("registers as a custom element", () => {
    expect(customElements.get("vela-input")).toBe(VelaInput);
  });

  it("declares five parts", () => {
    expect(VELA_INPUT_PARTS).toEqual([
      "root",
      "label",
      "field",
      "description",
      "error",
    ]);
    expect(VelaInput.listParts()).toEqual(VELA_INPUT_PARTS);
  });

  it("renders an internal <input> with part='field'", () => {
    const inp = document.createElement("vela-input");
    document.body.appendChild(inp);
    const field = inp.shadowRoot?.querySelector('[part="field"]');
    expect(field).not.toBeNull();
    expect((field as HTMLElement).tagName.toLowerCase()).toBe("input");
  });

  it("multiline switches to <textarea>", () => {
    const inp = document.createElement("vela-input");
    inp.setAttribute("multiline", "");
    document.body.appendChild(inp);
    const field = inp.shadowRoot?.querySelector('[part="field"]');
    expect((field as HTMLElement).tagName.toLowerCase()).toBe("textarea");
  });

  it("defaults variant to 'default' when missing", () => {
    const inp = document.createElement("vela-input");
    document.body.appendChild(inp);
    expect(inp.getAttribute("variant")).toBe("default");
  });

  it("mirrors disabled attribute to the internal field + data-vela-state", () => {
    const inp = document.createElement("vela-input") as VelaInput;
    document.body.appendChild(inp);
    inp.setAttribute("disabled", "");
    expect(inp.getAttribute("data-vela-state")).toContain("disabled");
    const field = inp.shadowRoot?.querySelector('[part="field"]') as HTMLInputElement;
    expect(field.disabled).toBe(true);
    inp.removeAttribute("disabled");
    expect(field.disabled).toBe(false);
  });

  it("mirrors invalid attribute to aria-invalid + data-vela-state", () => {
    const inp = document.createElement("vela-input") as VelaInput;
    document.body.appendChild(inp);
    inp.setAttribute("invalid", "");
    const field = inp.shadowRoot?.querySelector('[part="field"]') as HTMLInputElement;
    expect(field.getAttribute("aria-invalid")).toBe("true");
    expect(inp.getAttribute("data-vela-state")).toContain("invalid");
  });

  it("value setter/getter reflects the internal field", () => {
    const inp = document.createElement("vela-input") as VelaInput;
    document.body.appendChild(inp);
    inp.value = "hello";
    expect(inp.value).toBe("hello");
    const field = inp.shadowRoot?.querySelector('[part="field"]') as HTMLInputElement;
    expect(field.value).toBe("hello");
  });
});
