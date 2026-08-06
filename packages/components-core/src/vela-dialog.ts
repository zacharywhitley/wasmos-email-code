// <vela-dialog> — Phase 2 modal / floating dialog primitive.
//
// Contract (mirrors the design doc's Component-anatomy section):
//   parts: surface, header, title, close-button, body, footer, scrim
//   variants: default | destructive
//   states: open (visual state stamped on data-vela-state)
//
// Anatomy:
//
//   <vela-dialog>
//     <template shadowrootmode="open">
//       <div part="scrim" hidden></div>
//       <div part="surface" role="dialog" aria-modal="true" hidden>
//         <header part="header">
//           <span part="title"><slot name="title"></slot></span>
//           <button part="close-button" aria-label="Close">×</button>
//         </header>
//         <div part="body"><slot></slot></div>
//         <footer part="footer"><slot name="footer"></slot></footer>
//       </div>
//     </template>
//   </vela-dialog>
//
// The dialog ships with default document-flow layout (position:
// fixed for the scrim + surface). Every visual concern beyond
// layout — colour, elevation, radius, typography — resolves via
// the styling IR against the loaded theme. The dialog never ships
// its own colour CSS.
//
// Opening: set the `open` attribute (or call `.open()`). Closing:
// remove the attribute (or call `.close()`, or click the
// close-button, or click the scrim, or press Escape). Each close
// dispatches a bubbling `vela-dialog-close` CustomEvent whose
// `detail.reason` is one of `"close-button" | "scrim" | "escape"
// | "api"`.

/** The declared parts. Mirrors the Rust list-parts() surface. */
export const VELA_DIALOG_PARTS = [
  "scrim",
  "surface",
  "header",
  "title",
  "close-button",
  "body",
  "footer",
] as const;

const VARIANTS = new Set(["default", "destructive"]);

const OBSERVED_ATTRS = ["variant", "open"] as const;

export type VelaDialogCloseReason =
  | "close-button"
  | "scrim"
  | "escape"
  | "api";

export class VelaDialog extends HTMLElement {
  static get observedAttributes(): readonly string[] {
    return OBSERVED_ATTRS;
  }

  static listParts(): readonly string[] {
    return VELA_DIALOG_PARTS;
  }

  #scrim: HTMLDivElement | null = null;
  #surface: HTMLDivElement | null = null;
  #closeButton: HTMLButtonElement | null = null;
  #onKeydown = (ev: KeyboardEvent): void => {
    if (ev.key === "Escape" && this.hasAttribute("open")) {
      ev.stopPropagation();
      this.#closeWith("escape");
    }
  };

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
    // Escape-to-close: listened at the host level. Docs live on
    // the class comment above.
    this.addEventListener("keydown", this.#onKeydown);
  }

  disconnectedCallback(): void {
    this.removeEventListener("keydown", this.#onKeydown);
  }

  attributeChangedCallback(): void {
    if (!this.shadowRoot) return;
    this.#syncState();
  }

  /** Programmatic open. */
  open(): void {
    if (!this.hasAttribute("open")) this.setAttribute("open", "");
  }

  /** Programmatic close. Emits a `vela-dialog-close` event with
   * `detail.reason = "api"`. */
  close(): void {
    this.#closeWith("api");
  }

  #closeWith(reason: VelaDialogCloseReason): void {
    if (!this.hasAttribute("open")) return;
    this.removeAttribute("open");
    this.dispatchEvent(
      new CustomEvent<{ reason: VelaDialogCloseReason }>("vela-dialog-close", {
        bubbles: true,
        composed: true,
        detail: { reason },
      }),
    );
  }

  #render(): void {
    const scrim = document.createElement("div");
    scrim.setAttribute("part", "scrim");
    scrim.hidden = true;
    // The scrim covers the viewport when open. Layout defaults
    // ship in the shadow-root <style> (not colour — that's IR).
    scrim.addEventListener("click", () => this.#closeWith("scrim"));

    const surface = document.createElement("div");
    surface.setAttribute("part", "surface");
    surface.setAttribute("role", "dialog");
    surface.setAttribute("aria-modal", "true");
    surface.hidden = true;
    // Prevent scrim clicks bubbling from inside the surface — a
    // click that lands on the dialog itself must NOT close it.
    surface.addEventListener("click", (ev) => ev.stopPropagation());

    const header = document.createElement("header");
    header.setAttribute("part", "header");

    const title = document.createElement("span");
    title.setAttribute("part", "title");
    const titleSlot = document.createElement("slot");
    titleSlot.setAttribute("name", "title");
    title.appendChild(titleSlot);

    const closeButton = document.createElement("button");
    closeButton.setAttribute("part", "close-button");
    closeButton.setAttribute("type", "button");
    closeButton.setAttribute("aria-label", "Close");
    closeButton.textContent = "×"; // × multiplication sign — a11y-friendly close glyph
    closeButton.addEventListener("click", (ev) => {
      ev.stopPropagation();
      this.#closeWith("close-button");
    });

    header.appendChild(title);
    header.appendChild(closeButton);

    const body = document.createElement("div");
    body.setAttribute("part", "body");
    const bodySlot = document.createElement("slot");
    body.appendChild(bodySlot);

    const footer = document.createElement("footer");
    footer.setAttribute("part", "footer");
    const footerSlot = document.createElement("slot");
    footerSlot.setAttribute("name", "footer");
    footer.appendChild(footerSlot);

    surface.appendChild(header);
    surface.appendChild(body);
    surface.appendChild(footer);

    // Minimal layout defaults for the two "layer" parts. Colour,
    // elevation, radius, typography come from the styling IR —
    // the styles below only cover positioning (fixed viewport
    // overlay) so the dialog renders as a modal by default even
    // before a theme is loaded.
    const style = document.createElement("style");
    style.textContent = `
      :host { display: contents; }
      [part="scrim"] {
        position: fixed;
        inset: 0;
        z-index: 1000;
      }
      [part="surface"] {
        position: fixed;
        top: 50%;
        left: 50%;
        transform: translate(-50%, -50%);
        z-index: 1001;
        min-width: 20rem;
        max-width: min(90vw, 32rem);
        display: flex;
        flex-direction: column;
      }
      [part="header"] {
        display: flex;
        justify-content: space-between;
        align-items: center;
        gap: 0.5rem;
      }
      [part="title"] {
        flex: 1;
        font-weight: 600;
      }
      [part="close-button"] {
        background: transparent;
        border: none;
        cursor: pointer;
        font-size: 1.25rem;
        line-height: 1;
        padding: 0.25rem 0.5rem;
      }
      [part="footer"] {
        display: flex;
        gap: 0.5rem;
        justify-content: flex-end;
      }
    `;
    this.shadowRoot!.appendChild(style);
    this.shadowRoot!.appendChild(scrim);
    this.shadowRoot!.appendChild(surface);

    this.#scrim = scrim;
    this.#surface = surface;
    this.#closeButton = closeButton;
  }

  #syncState(): void {
    const isOpen = this.hasAttribute("open");
    const states: string[] = [];
    if (isOpen) states.push("open");
    this.setAttribute("data-vela-state", states.join(" "));

    if (this.#scrim) this.#scrim.hidden = !isOpen;
    if (this.#surface) this.#surface.hidden = !isOpen;
    if (isOpen && this.#closeButton) {
      // Move focus into the dialog when opened. Focus lands on the
      // close-button by default — a keyboard user can Tab from
      // there into slotted footer buttons.
      queueMicrotask(() => this.#closeButton?.focus());
    }
  }
}

/** Register the element once. Safe to call repeatedly. */
export function defineVelaDialog(): void {
  const registry = (globalThis as { customElements?: CustomElementRegistry })
    .customElements;
  if (!registry) return;
  if (!registry.get("vela-dialog")) {
    registry.define("vela-dialog", VelaDialog);
  }
}
