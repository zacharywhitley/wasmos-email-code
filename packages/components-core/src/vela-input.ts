// <vela-input> — Phase 2 single-line / multi-line text input.
//
// Contract (mirrors the design doc's Component-anatomy shape for
// form controls, extrapolated from the button anatomy):
//   parts: root, label, field, description, error
//   variants: default | invalid
//   states: disabled, invalid, focus-visible
//
// Anatomy:
//
//   <vela-input>
//     <template shadowrootmode="open">
//       <div part="root">
//         <label part="label"><slot name="label"></slot></label>
//         <input part="field" type="text">
//         <span part="description"><slot name="description"></slot></span>
//         <span part="error"><slot name="error"></slot></span>
//       </div>
//     </template>
//   </vela-input>
//
// Attributes reflected on the internal <input>: type, placeholder,
// value, disabled, required, name, autocomplete, minlength,
// maxlength. Every value change dispatches a bubbling `input` and
// `change` event on the host so consumers listen at the vela-input
// level, not on the internal field.

const OBSERVED_ATTRS = [
  "variant",
  "value",
  "type",
  "placeholder",
  "disabled",
  "required",
  "name",
  "autocomplete",
  "minlength",
  "maxlength",
  "invalid",
  "multiline",
] as const;

const VARIANTS = new Set(["default", "invalid"]);

/** The declared parts. Mirrors the Rust list-parts() surface. */
export const VELA_INPUT_PARTS = [
  "root",
  "label",
  "field",
  "description",
  "error",
] as const;

const FORWARD_ATTRS = [
  "type",
  "placeholder",
  "required",
  "name",
  "autocomplete",
  "minlength",
  "maxlength",
] as const;

export class VelaInput extends HTMLElement {
  static get observedAttributes(): readonly string[] {
    return OBSERVED_ATTRS;
  }

  static listParts(): readonly string[] {
    return VELA_INPUT_PARTS;
  }

  #root: HTMLDivElement | null = null;
  #field: HTMLInputElement | HTMLTextAreaElement | null = null;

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
    newValue: string | null,
  ): void {
    if (!this.shadowRoot) return;
    // `multiline` toggles between <input> and <textarea>. Re-render
    // if it changed after first attach.
    if (name === "multiline" && this.#field) {
      const isCurrentlyTextarea =
        this.#field.tagName.toLowerCase() === "textarea";
      const shouldBeTextarea = newValue !== null;
      if (isCurrentlyTextarea !== shouldBeTextarea) {
        this.#swapFieldElement(shouldBeTextarea);
      }
    }
    if (name === "value" && this.#field && this.#field.value !== (newValue ?? "")) {
      this.#field.value = newValue ?? "";
    }
    this.#syncState();
  }

  /** Convenience getter — reads the internal field's current value. */
  get value(): string {
    return this.#field?.value ?? this.getAttribute("value") ?? "";
  }

  set value(v: string) {
    if (this.#field) this.#field.value = v;
    this.setAttribute("value", v);
  }

  /** Focus the internal field. */
  override focus(_options?: FocusOptions): void {
    this.#field?.focus(_options);
  }

  #render(): void {
    const root = document.createElement("div");
    root.setAttribute("part", "root");

    const label = document.createElement("label");
    label.setAttribute("part", "label");
    const labelSlot = document.createElement("slot");
    labelSlot.setAttribute("name", "label");
    label.appendChild(labelSlot);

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

    root.appendChild(label);
    // Field is appended after we know multi- vs single-line.
    root.appendChild(description);
    root.appendChild(error);

    // Minimal layout defaults (colour + typography come from the
    // IR bundle). :host { display: block } lets consumers place
    // the input into a form grid without special-casing.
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
    this.#root = root;
    this.#swapFieldElement(this.hasAttribute("multiline"));
  }

  #swapFieldElement(multiline: boolean): void {
    if (!this.#root) return;
    const old = this.#field;
    const field: HTMLInputElement | HTMLTextAreaElement = multiline
      ? document.createElement("textarea")
      : document.createElement("input");
    field.setAttribute("part", "field");
    if (!multiline) {
      // Default type; explicit `type` attr on the host still wins
      // via the forward loop below.
      (field as HTMLInputElement).type = this.getAttribute("type") ?? "text";
    }
    for (const attr of FORWARD_ATTRS) {
      const value = this.getAttribute(attr);
      if (value !== null) field.setAttribute(attr, value);
    }
    if (this.hasAttribute("disabled")) field.setAttribute("disabled", "");
    if (this.hasAttribute("required")) field.setAttribute("required", "");
    const value = this.getAttribute("value") ?? old?.value ?? "";
    field.value = value;

    field.addEventListener("input", () => {
      // Reflect the current value into the host attribute so
      // observers see it. This is best-effort — heavy typing does
      // not stall on this reflection.
      this.setAttribute("value", field.value);
    });

    if (old) old.replaceWith(field);
    else this.#root.insertBefore(field, this.#root.children[1] ?? null);
    this.#field = field;
  }

  #syncState(): void {
    const states: string[] = [];
    if (this.hasAttribute("disabled")) states.push("disabled");
    if (this.hasAttribute("invalid") || this.getAttribute("variant") === "invalid") {
      states.push("invalid");
    }
    this.setAttribute("data-vela-state", states.join(" "));

    if (this.#field) {
      if (this.hasAttribute("disabled")) {
        this.#field.setAttribute("disabled", "");
      } else {
        this.#field.removeAttribute("disabled");
      }
      this.#field.setAttribute(
        "aria-invalid",
        this.hasAttribute("invalid") ? "true" : "false",
      );
    }
  }
}

/** Register the element once. Safe to call repeatedly. */
export function defineVelaInput(): void {
  const registry = (globalThis as { customElements?: CustomElementRegistry })
    .customElements;
  if (!registry) return;
  if (!registry.get("vela-input")) {
    registry.define("vela-input", VelaInput);
  }
}
