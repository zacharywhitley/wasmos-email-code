// <vela-chip> — Phase 2 tag / badge / status pill primitive.
//
// Contract (mirrors the seed catalog's `chip.*` role triple and the
// `status.*` role family):
//   parts: root, label, icon, remove-button
//   variants: neutral | info | success | warning | error
//   states: default, hover, disabled, removed
//
// The chip is the first-party consumer for the second-batch
// chip.background / chip.text / chip.border roles. Neutral is the
// default and reads exclusively through chip.*; the status-flavoured
// variants (info / success / warning / error) recolour the surface
// through the corresponding `status.*` role — see the bundle for the
// per-variant token map. The role catalog note that "chip variants
// are deferred" is preserved: this component does not introduce
// chip-primary/chip-secondary or new roles; the variant vocabulary
// is exactly the existing status.* family plus a "neutral" fallback
// that keeps the chip.* triple on its own.
//
// Anatomy:
//
//   <vela-chip variant="neutral" removable>
//     <template shadowrootmode="open">
//       <span part="root">
//         <span part="icon" hidden><slot name="icon"></slot></span>
//         <span part="label"><slot></slot></span>
//         <button part="remove-button" aria-label="Remove"
//                 type="button">×</button>
//       </span>
//     </template>
//     Tag text
//   </vela-chip>
//
// The `remove-button` part is optional: it renders only when the
// `removable` attribute is present. Clicking it dispatches a bubbling
// `vela-chip-remove` CustomEvent whose default behaviour is to stamp
// the "removed" visual state on `data-vela-state`. Consumers that
// want the chip to fully leave the DOM listen for the event and call
// `.remove()` themselves — the primitive stays a single element and
// does not manage its own detach lifecycle (per the brief's scope
// discipline: no chip group / chip input containers).

/** The declared parts. Mirrors the Rust list-parts() surface. */
export const VELA_CHIP_PARTS = [
  "root",
  "label",
  "icon",
  "remove-button",
] as const;

const VARIANTS = new Set([
  "neutral",
  "info",
  "success",
  "warning",
  "error",
]);

const OBSERVED_ATTRS = ["variant", "disabled", "removable"] as const;

export class VelaChip extends HTMLElement {
  static get observedAttributes(): readonly string[] {
    return OBSERVED_ATTRS;
  }

  /** WIT-adjacent introspection surface. Same rationale as
   * VelaButton.listParts. */
  static listParts(): readonly string[] {
    return VELA_CHIP_PARTS;
  }

  #root: HTMLSpanElement | null = null;
  #icon: HTMLSpanElement | null = null;
  #removeButton: HTMLButtonElement | null = null;
  /** Latched once the user clicks remove-button; stamps `removed`
   * onto data-vela-state so a consumer's CSS can play the fade-out
   * transition. Reset by the consumer removing `data-vela-state` or
   * by re-appending the element. */
  #removed = false;

  connectedCallback(): void {
    if (!this.shadowRoot) {
      this.attachShadow({ mode: "open" });
      this.#render();
    }
    this.#syncState();

    const raw = this.getAttribute("variant");
    if (raw === null || !VARIANTS.has(raw)) {
      this.setAttribute("variant", "neutral");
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
    const root = document.createElement("span");
    root.setAttribute("part", "root");

    const icon = document.createElement("span");
    icon.setAttribute("part", "icon");
    icon.setAttribute("aria-hidden", "true");
    const iconSlot = document.createElement("slot");
    iconSlot.setAttribute("name", "icon");
    // The icon part only renders when the consumer slots something
    // into the `icon` named slot. slotchange lets the primitive keep
    // the part visually empty (via `hidden`) until content lands.
    iconSlot.addEventListener("slotchange", () => {
      const hasNodes = iconSlot.assignedNodes({ flatten: true }).length > 0;
      icon.hidden = !hasNodes;
    });
    icon.appendChild(iconSlot);
    icon.hidden = true;

    const label = document.createElement("span");
    label.setAttribute("part", "label");
    const labelSlot = document.createElement("slot");
    label.appendChild(labelSlot);

    const removeButton = document.createElement("button");
    removeButton.setAttribute("part", "remove-button");
    removeButton.setAttribute("type", "button");
    removeButton.setAttribute("aria-label", "Remove");
    removeButton.textContent = "×"; // × multiplication sign — same glyph as vela-dialog
    // Only visible when the chip declares `removable`. The button
    // itself always sits in the shadow tree so the consumer can
    // theme it via ::part(remove-button) even when hidden.
    removeButton.hidden = !this.hasAttribute("removable");
    removeButton.addEventListener("click", (ev) => {
      if (this.hasAttribute("disabled")) {
        ev.stopImmediatePropagation();
        ev.preventDefault();
        return;
      }
      ev.stopPropagation();
      this.#removed = true;
      this.#syncState();
      this.dispatchEvent(
        new CustomEvent("vela-chip-remove", {
          bubbles: true,
          composed: true,
        }),
      );
    });

    root.appendChild(icon);
    root.appendChild(label);
    root.appendChild(removeButton);

    // Minimal layout defaults — colour/border/radius come from the
    // styling IR bundle. Same posture as vela-button/vela-dialog:
    // the shadow-root <style> only carries geometry that would keep
    // the element from rendering as an unstyled inline span before
    // a theme lands.
    const style = document.createElement("style");
    style.textContent = `
      :host { display: inline-block; }
      [part="root"] {
        display: inline-flex;
        align-items: center;
        gap: 0.375rem;
        padding: 0.125rem 0.5rem;
        border-radius: 999px;
        border: 1px solid currentColor;
        line-height: 1.4;
        font-size: 0.85rem;
        vertical-align: middle;
      }
      [part="icon"][hidden] { display: none; }
      [part="label"] { line-height: inherit; }
      [part="remove-button"] {
        display: inline-flex;
        align-items: center;
        justify-content: center;
        background: transparent;
        border: none;
        cursor: pointer;
        padding: 0;
        margin-inline-start: 0.125rem;
        color: inherit;
        font: inherit;
        line-height: 1;
        min-width: 1rem;
        min-height: 1rem;
      }
      [part="remove-button"][hidden] { display: none; }
      :host([data-vela-state~="removed"]) {
        opacity: 0;
        pointer-events: none;
      }
    `;
    this.shadowRoot!.appendChild(style);
    this.shadowRoot!.appendChild(root);

    this.#root = root;
    this.#icon = icon;
    this.#removeButton = removeButton;
  }

  #syncState(): void {
    const states: string[] = [];
    if (this.hasAttribute("disabled")) states.push("disabled");
    if (this.#removed) states.push("removed");
    this.setAttribute("data-vela-state", states.join(" "));

    if (this.#removeButton) {
      this.#removeButton.hidden = !this.hasAttribute("removable");
      if (this.hasAttribute("disabled")) {
        this.#removeButton.setAttribute("disabled", "");
      } else {
        this.#removeButton.removeAttribute("disabled");
      }
    }
    if (this.#root) {
      this.#root.setAttribute(
        "aria-disabled",
        this.hasAttribute("disabled") ? "true" : "false",
      );
    }
  }
}

/** Register the element once. Safe to call repeatedly. */
export function defineVelaChip(): void {
  const registry = (globalThis as { customElements?: CustomElementRegistry })
    .customElements;
  if (!registry) return;
  if (!registry.get("vela-chip")) {
    registry.define("vela-chip", VelaChip);
  }
}
