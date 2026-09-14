// <vela-select> — Phase 2 selection control.
//
// Contract:
//   parts: root, label, field, description, error
//   variants: default | invalid
//   states: disabled, invalid, focus-visible
//
// Options are declared as light-DOM children (`<option>` or
// `<vela-option>`) — the component slots them into an internal
// <select>. This mirrors the semantics of a native <select> while
// keeping the styling contract IR-driven.
//
//   <vela-select value="two">
//     <template shadowrootmode="open">
//       <div part="root">
//         <label part="label"><slot name="label"></slot></label>
//         <select part="field">
//           <!-- options rebuilt from light-DOM children on connect -->
//         </select>
//         <span part="description"><slot name="description"></slot></span>
//         <span part="error"><slot name="error"></slot></span>
//       </div>
//     </template>
//     <option value="one">One</option>
//     <option value="two">Two</option>
//   </vela-select>
//
// Changing selection dispatches a bubbling `change` event on the
// host so the consumer's handler can read `event.target.value` on
// the <vela-select>, not the internal <select>.

const OBSERVED_ATTRS = [
  "variant",
  "value",
  "disabled",
  "required",
  "name",
  "invalid",
] as const;

const VARIANTS = new Set(["default", "invalid"]);

/** The declared parts. Mirrors the Rust list-parts() surface. */
export const VELA_SELECT_PARTS = [
  "root",
  "label",
  "field",
  "description",
  "error",
] as const;

export class VelaSelect extends HTMLElement {
  static get observedAttributes(): readonly string[] {
    return OBSERVED_ATTRS;
  }

  static listParts(): readonly string[] {
    return VELA_SELECT_PARTS;
  }

  #select: HTMLSelectElement | null = null;
  #optionSlot: HTMLSlotElement | null = null;
  #syncFromSlot = (): void => this.#rebuildOptions();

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
    // Rebuild options from any light-DOM children now (they may
    // have been provided before we upgraded), and observe further
    // slot changes.
    this.#rebuildOptions();
    this.#optionSlot?.addEventListener("slotchange", this.#syncFromSlot);
  }

  disconnectedCallback(): void {
    this.#optionSlot?.removeEventListener("slotchange", this.#syncFromSlot);
  }

  attributeChangedCallback(
    name: string,
    _oldValue: string | null,
    newValue: string | null,
  ): void {
    if (!this.shadowRoot) return;
    if (name === "value" && this.#select && this.#select.value !== (newValue ?? "")) {
      this.#select.value = newValue ?? "";
    }
    this.#syncState();
  }

  get value(): string {
    return this.#select?.value ?? this.getAttribute("value") ?? "";
  }

  set value(v: string) {
    if (this.#select) this.#select.value = v;
    this.setAttribute("value", v);
  }

  override focus(_options?: FocusOptions): void {
    this.#select?.focus(_options);
  }

  #render(): void {
    const root = document.createElement("div");
    root.setAttribute("part", "root");

    const label = document.createElement("label");
    label.setAttribute("part", "label");
    const labelSlot = document.createElement("slot");
    labelSlot.setAttribute("name", "label");
    label.appendChild(labelSlot);

    const select = document.createElement("select");
    select.setAttribute("part", "field");
    select.addEventListener("change", () => {
      this.setAttribute("value", select.value);
      // Re-dispatch on the host so listeners on <vela-select>
      // fire. `bubbles: true` keeps parity with native <select>.
      this.dispatchEvent(new Event("change", { bubbles: true }));
    });

    const description = document.createElement("span");
    description.setAttribute("part", "description");
    const descriptionSlot = document.createElement("slot");
    descriptionSlot.setAttribute("name", "description");
    description.appendChild(descriptionSlot);

    const error = document.createElement("span");
    error.setAttribute("part", "error");
    const errorSlot = document.createElement("slot");
    errorSlot.setAttribute("name", "error");
    error.appendChild(errorSlot);

    // Hidden slot used only to observe light-DOM <option>
    // children — we never render this slot; options are cloned
    // into the internal <select>.
    const optionSlot = document.createElement("slot");
    optionSlot.setAttribute("hidden", "");
    optionSlot.style.display = "none";

    root.appendChild(label);
    root.appendChild(select);
    root.appendChild(description);
    root.appendChild(error);
    root.appendChild(optionSlot);

    const style = document.createElement("style");
    style.textContent = `
      :host { display: block; }
      [part="root"] {
        display: flex;
        flex-direction: column;
        gap: 0.25rem;
      }
      [part="field"] {
        font: inherit;
        width: 100%;
        box-sizing: border-box;
      }
      [part="label"] { font-size: 0.85rem; }
      [part="description"], [part="error"] { font-size: 0.85rem; }
      [part="description"]:empty, [part="error"]:empty { display: none; }
    `;
    this.shadowRoot!.appendChild(style);
    this.shadowRoot!.appendChild(root);
    this.#select = select;
    this.#optionSlot = optionSlot;
  }

  #rebuildOptions(): void {
    if (!this.#select) return;
    const current = this.getAttribute("value") ?? this.#select.value;
    // Wipe existing <option>s. The select owns its own DOM inside
    // the shadow root; light-DOM children are the source of truth.
    while (this.#select.firstChild) this.#select.removeChild(this.#select.firstChild);
    for (const child of Array.from(this.children)) {
      if (child.tagName.toLowerCase() === "option") {
        const opt = document.createElement("option");
        const value = child.getAttribute("value");
        if (value !== null) opt.value = value;
        if (child.hasAttribute("disabled")) opt.disabled = true;
        opt.textContent = child.textContent ?? "";
        this.#select.appendChild(opt);
      }
    }
    if (current) this.#select.value = current;
  }

  #syncState(): void {
    const states: string[] = [];
    if (this.hasAttribute("disabled")) states.push("disabled");
    if (this.hasAttribute("invalid") || this.getAttribute("variant") === "invalid") {
      states.push("invalid");
    }
    this.setAttribute("data-vela-state", states.join(" "));

    if (this.#select) {
      if (this.hasAttribute("disabled")) this.#select.setAttribute("disabled", "");
      else this.#select.removeAttribute("disabled");
      this.#select.setAttribute(
        "aria-invalid",
        this.hasAttribute("invalid") ? "true" : "false",
      );
    }
  }
}

/** Register the element once. Safe to call repeatedly. */
export function defineVelaSelect(): void {
  const registry = (globalThis as { customElements?: CustomElementRegistry })
    .customElements;
  if (!registry) return;
  if (!registry.get("vela-select")) {
    registry.define("vela-select", VelaSelect);
  }
}
