// <vela-checkbox> — Phase 2 boolean toggle.
//
// Contract (`action.toggle` role from the seed catalog):
//   parts: root, box, checkmark, label
//   variants: default | invalid
//   states: checked, disabled, focus-visible, invalid
//
// Anatomy:
//
//   <vela-checkbox checked>
//     <template shadowrootmode="open">
//       <label part="root">
//         <span part="box"><span part="checkmark">✓</span></span>
//         <span part="label"><slot></slot></span>
//       </label>
//     </template>
//     Subscribe to newsletter
//   </vela-checkbox>
//
// The visible `[part="box"]` is a styled proxy; the actual
// interactive control is a visually-hidden native `<input
// type="checkbox">` inside the shadow root so keyboard, screen
// reader, and form-submission behaviour is native. Clicking the
// label or the visible box toggles the native input, which fires a
// `change` event we re-dispatch on the host.

const OBSERVED_ATTRS = [
  "variant",
  "checked",
  "disabled",
  "invalid",
  "required",
  "name",
  "value",
] as const;

const VARIANTS = new Set(["default", "invalid"]);

/** The declared parts. Mirrors the Rust list-parts() surface. */
export const VELA_CHECKBOX_PARTS = ["root", "box", "checkmark", "label"] as const;

export class VelaCheckbox extends HTMLElement {
  static get observedAttributes(): readonly string[] {
    return OBSERVED_ATTRS;
  }

  static listParts(): readonly string[] {
    return VELA_CHECKBOX_PARTS;
  }

  #input: HTMLInputElement | null = null;
  #box: HTMLSpanElement | null = null;
  #checkmark: HTMLSpanElement | null = null;

  connectedCallback(): void {
    if (!this.shadowRoot) {
      this.attachShadow({ mode: "open" });
      this.#render();
    }
    this.#syncState();
    const raw = this.getAttribute("variant");
    if (raw === null || !VARIANTS.has(raw)) {
      this.setAttribute("variant", "default");
    }
  }

  attributeChangedCallback(
    name: string,
    _oldValue: string | null,
    _newValue: string | null,
  ): void {
    if (!this.shadowRoot) return;
    if (name === "checked" && this.#input) {
      // The DOM `checked` property is the source of truth for the
      // native input's runtime state; the attribute is just the
      // initial value. Keep them in sync when the attribute changes
      // programmatically.
      this.#input.checked = this.hasAttribute("checked");
    }
    this.#syncState();
  }

  get checked(): boolean {
    return this.#input?.checked ?? this.hasAttribute("checked");
  }

  set checked(v: boolean) {
    if (this.#input) this.#input.checked = v;
    if (v) this.setAttribute("checked", "");
    else this.removeAttribute("checked");
  }

  override focus(_options?: FocusOptions): void {
    this.#input?.focus(_options);
  }

  #render(): void {
    const root = document.createElement("label");
    root.setAttribute("part", "root");

    const input = document.createElement("input");
    input.type = "checkbox";
    // Visually-hidden but reachable: the native input is the
    // canonical interactive surface for keyboard + AT. We hide
    // it and paint the [part="box"] proxy in its place.
    input.style.cssText = `
      position: absolute;
      width: 1px;
      height: 1px;
      padding: 0;
      margin: -1px;
      overflow: hidden;
      clip: rect(0, 0, 0, 0);
      white-space: nowrap;
      border: 0;
    `;
    if (this.hasAttribute("checked")) input.checked = true;
    if (this.hasAttribute("disabled")) input.disabled = true;
    if (this.hasAttribute("required")) input.required = true;
    const name = this.getAttribute("name");
    if (name) input.name = name;
    const value = this.getAttribute("value");
    if (value !== null) input.value = value;

    input.addEventListener("change", () => {
      if (input.checked) this.setAttribute("checked", "");
      else this.removeAttribute("checked");
      // Re-dispatch on the host so consumers listen on
      // <vela-checkbox>, not the internal input.
      this.dispatchEvent(new Event("change", { bubbles: true }));
    });

    const box = document.createElement("span");
    box.setAttribute("part", "box");
    box.setAttribute("aria-hidden", "true");

    const checkmark = document.createElement("span");
    checkmark.setAttribute("part", "checkmark");
    checkmark.setAttribute("aria-hidden", "true");
    checkmark.textContent = "✓"; // U+2713
    checkmark.hidden = !this.hasAttribute("checked");
    box.appendChild(checkmark);

    const label = document.createElement("span");
    label.setAttribute("part", "label");
    const labelSlot = document.createElement("slot");
    label.appendChild(labelSlot);

    root.appendChild(input);
    root.appendChild(box);
    root.appendChild(label);

    const style = document.createElement("style");
    style.textContent = `
      :host { display: inline-block; }
      [part="root"] {
        display: inline-flex;
        align-items: center;
        gap: 0.5rem;
        cursor: pointer;
      }
      [part="box"] {
        display: inline-flex;
        align-items: center;
        justify-content: center;
        width: 1rem;
        height: 1rem;
        border: 1px solid currentColor;
        border-radius: 3px;
        line-height: 1;
        font-size: 0.85rem;
      }
      [part="checkmark"][hidden] { display: none; }
      [part="label"]:empty { display: none; }
    `;
    this.shadowRoot!.appendChild(style);
    this.shadowRoot!.appendChild(root);
    this.#input = input;
    this.#box = box;
    this.#checkmark = checkmark;
  }

  #syncState(): void {
    const states: string[] = [];
    if (this.hasAttribute("checked")) states.push("checked");
    if (this.hasAttribute("disabled")) states.push("disabled");
    if (this.hasAttribute("invalid") || this.getAttribute("variant") === "invalid") {
      states.push("invalid");
    }
    this.setAttribute("data-vela-state", states.join(" "));
    if (this.#checkmark) this.#checkmark.hidden = !this.hasAttribute("checked");
    if (this.#input) {
      if (this.hasAttribute("disabled")) this.#input.disabled = true;
      else this.#input.disabled = false;
      this.#input.setAttribute(
        "aria-invalid",
        this.hasAttribute("invalid") ? "true" : "false",
      );
    }
    if (this.#box) {
      this.#box.setAttribute(
        "data-vela-state",
        this.hasAttribute("checked") ? "checked" : "",
      );
    }
  }
}

/** Register the element once. Safe to call repeatedly. */
export function defineVelaCheckbox(): void {
  const registry = (globalThis as { customElements?: CustomElementRegistry })
    .customElements;
  if (!registry) return;
  if (!registry.get("vela-checkbox")) {
    registry.define("vela-checkbox", VelaCheckbox);
  }
}
