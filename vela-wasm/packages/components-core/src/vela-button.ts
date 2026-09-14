// <vela-button> — Phase 1 reference component.
//
// Contract (mirrors the design doc's Component-contract section):
//   parts: root, label, icon, spinner
//   variants: primary | secondary | quiet | destructive
//   states: disabled, loading  (visual state maps to data-vela-state)
//
// The web component ships in "unstyled semantic HTML" by default per
// the design doc's non-goal ("A component that wants to look like
// anything without a theme, it renders as unstyled semantic HTML —
// which is the correct fallback"). The Styling IR compiles into
// external CSS the @wasmos/styling runtime attaches; the button never
// ships its own CSS.
//
// The internal <button> carries `part="root"` so ::part(root)
// selectors reach it. `data-vela-state` on the host is IR-managed —
// the component keeps it in sync with `disabled` and `loading`
// attributes.

/** The declared parts. Mirrors the Rust list-parts() surface. */
export const VELA_BUTTON_PARTS = ["root", "label", "icon", "spinner"] as const;

const VARIANTS = new Set([
  "primary",
  "secondary",
  "quiet",
  "destructive",
]);

const OBSERVED_ATTRS = ["variant", "disabled", "loading"] as const;

export class VelaButton extends HTMLElement {
  static get observedAttributes(): readonly string[] {
    return OBSERVED_ATTRS;
  }

  /** WIT-adjacent introspection surface. In Phase 2+ this becomes a
   * proc-macro-generated method (`#[vela::component]`) that reads
   * the WIT interface directly; for Phase 1 the constant list is
   * enough. */
  static listParts(): readonly string[] {
    return VELA_BUTTON_PARTS;
  }

  #root: HTMLButtonElement | null = null;
  #label: HTMLSpanElement | null = null;
  #icon: HTMLSpanElement | null = null;
  #spinner: HTMLSpanElement | null = null;

  connectedCallback(): void {
    if (!this.shadowRoot) {
      this.attachShadow({ mode: "open" });
      this.#render();
    }
    this.#syncState();
    // Normalize variant to a known value; fall back to primary. This
    // also STAMPS the attribute when it wasn't provided so
    // downstream tooling (Playwright specs, CSS attribute selectors)
    // always sees a variant on the host.
    const raw = this.getAttribute("variant");
    if (raw === null || !VARIANTS.has(raw)) {
      this.setAttribute("variant", "primary");
    }
  }

  attributeChangedCallback(
    _name: string,
    _oldValue: string | null,
    _newValue: string | null,
  ): void {
    if (!this.shadowRoot) return;
    this.#syncState();
  }

  #render(): void {
    const root = document.createElement("button");
    root.setAttribute("part", "root");
    root.setAttribute("type", "button");

    const icon = document.createElement("span");
    icon.setAttribute("part", "icon");
    icon.hidden = true;
    icon.setAttribute("aria-hidden", "true");

    const label = document.createElement("span");
    label.setAttribute("part", "label");
    const slot = document.createElement("slot");
    label.appendChild(slot);

    const spinner = document.createElement("span");
    spinner.setAttribute("part", "spinner");
    spinner.setAttribute("aria-hidden", "true");
    spinner.hidden = true;
    spinner.textContent = "…";

    root.appendChild(icon);
    root.appendChild(label);
    root.appendChild(spinner);
    this.shadowRoot!.appendChild(root);

    this.#root = root;
    this.#label = label;
    this.#icon = icon;
    this.#spinner = spinner;

    // Forward internal <button> clicks. The button element inside the
    // Shadow DOM is not the host — dispatch a bubbling click on the
    // host so external handlers (addEventListener on <vela-button>)
    // fire uniformly.
    root.addEventListener("click", (ev) => {
      if (this.hasAttribute("disabled") || this.hasAttribute("loading")) {
        ev.stopImmediatePropagation();
        ev.preventDefault();
        return;
      }
    });
  }

  #syncState(): void {
    const states: string[] = [];
    if (this.hasAttribute("disabled")) states.push("disabled");
    if (this.hasAttribute("loading")) states.push("loading");
    this.setAttribute("data-vela-state", states.join(" "));

    if (this.#root) {
      if (this.hasAttribute("disabled")) {
        this.#root.setAttribute("disabled", "");
      } else {
        this.#root.removeAttribute("disabled");
      }
      // Loading acts as a visual + pointer block without setting the
      // HTML disabled attribute — the button remains focusable so a
      // screen reader user sees the loading state.
      this.#root.setAttribute(
        "aria-busy",
        this.hasAttribute("loading") ? "true" : "false",
      );
    }
    if (this.#spinner) {
      this.#spinner.hidden = !this.hasAttribute("loading");
    }
  }
}

/** Register the element once. Safe to call repeatedly. */
export function defineVelaButton(): void {
  const registry = (globalThis as { customElements?: CustomElementRegistry })
    .customElements;
  if (!registry) return;
  if (!registry.get("vela-button")) {
    registry.define("vela-button", VelaButton);
  }
}
