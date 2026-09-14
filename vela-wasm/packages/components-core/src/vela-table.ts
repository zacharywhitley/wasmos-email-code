// <vela-table> — Phase 2 tabular data primitive.
//
// Contract (mirrors the design doc's Component-anatomy sketch for
// `table`; sort-indicator / filter-chip / pagination are declared
// but stay unstyled for Phase 2 — a later component set will add
// composed sub-elements that own them):
//   parts: root, header, header-cell, row, cell,
//          sort-indicator, filter-chip, pagination
//   variants: default | striped | compact
//   states: (none — data-vela-state stays empty)
//
// Anatomy:
//
//   <vela-table variant="striped">
//     <template shadowrootmode="open">
//       <table part="root">
//         <thead part="header"><slot name="header"></slot></thead>
//         <tbody><slot></slot></tbody>
//         <tfoot part="pagination"><slot name="pagination"></slot></tfoot>
//       </table>
//     </template>
//     <tr slot="header">
//       <th part="header-cell">id</th>
//       <th part="header-cell">name</th>
//     </tr>
//     <tr part="row">
//       <td part="cell">1</td>
//       <td part="cell">Ada</td>
//     </tr>
//   </vela-table>
//
// The consumer authors `<tr>` / `<th>` / `<td>` in light DOM and
// carries the `part=` attributes themselves — the shadow root
// slots them into the internal `<table>`. This differs from other
// vela-* components (which own the internal DOM shape) because
// tabular data has too many valid row/cell arrangements to embed
// a helper contract. The design doc's `table` anatomy is a
// vocabulary the consumer uses, not a schema the component
// enforces.
//
// # Two rendering modes
//
// **Composed mode (default).** The vela-table owns the internal
// `<table>` shell inside its shadow root; the consumer authors
// `<tr slot="header">` / `<tr part="row">` in light DOM and the
// slots project them into `<thead>` / `<tbody>`. This is what the
// form-workspace showcase uses.
//
// **Adopted mode.** The `wasmos-datatable-component` capsule
// renders its own `<table part="root">` subtree via DomPatcher and
// owns every child node's lifetime. It is NOT a web component and
// cannot live inside another element's shadow root without
// breaking the mount-div contract (existing test hooks read the
// rendered `<tbody>` off `document.querySelector`, which cannot
// cross a shadow boundary). Adopted mode keeps the datatable's
// mount div in the light DOM as a child of `<vela-table>` and
// applies theme-token-backed styling via a document-scoped
// light-DOM stylesheet — the stylesheet targets
// `vela-table[data-vela-mount="attached"] [part="…"]` and reads
// the `--vela-color-*` custom properties the IR bundle already
// publishes on the `vela-table` host. Because those custom
// properties inherit into slotted / descendant light DOM,
// `setTheme(…)` swaps the entire datatable's colour scheme in
// place — no unmount, no DomPatcher restart.
//
// Mount ownership invariant: **one datatable mount per
// vela-table.** `attach(mountEl)` is a claim on the element; a
// second call with a different mount is a programmer error and
// throws.

const OBSERVED_ATTRS = ["variant"] as const;

const VARIANTS = new Set(["default", "striped", "compact"]);

/** The declared parts. Mirrors the Rust list-parts() surface. */
export const VELA_TABLE_PARTS = [
  "root",
  "header",
  "header-cell",
  "row",
  "cell",
  "sort-indicator",
  "filter-chip",
  "pagination",
] as const;

export class VelaTable extends HTMLElement {
  static get observedAttributes(): readonly string[] {
    return OBSERVED_ATTRS;
  }

  static listParts(): readonly string[] {
    return VELA_TABLE_PARTS;
  }

  /** Bound mount div, when the vela-table is in adopted mode. */
  #adoptedMount: HTMLElement | null = null;

  connectedCallback(): void {
    if (!this.shadowRoot) {
      this.attachShadow({ mode: "open" });
      if (this.#adoptedMount) this.#renderAdopted();
      else this.#render();
    }
    this.#syncState();
    const raw = this.getAttribute("variant");
    if (raw === null || !VARIANTS.has(raw)) {
      this.setAttribute("variant", "default");
    }
  }

  attributeChangedCallback(): void {
    if (!this.shadowRoot) return;
    this.#syncState();
  }

  /**
   * Adopted mode — bind an existing DOM subtree (the
   * `wasmos-datatable-component` mount div is the canonical
   * caller) as this vela-table's themed presentation surface.
   *
   * Contract:
   *   - `mountEl` must not already be adopted by another
   *     vela-table (each vela-table owns exactly one mount).
   *   - The vela-table's shadow chrome is replaced with a single
   *     default `<slot>` so the adopted subtree appears as light-
   *     DOM content of the vela-table (the datatable's own
   *     `<table part="root">` is the visible surface — the shadow
   *     table would collide otherwise).
   *   - A document-scoped light-DOM stylesheet is injected once
   *     per document so descendants with `part=` attributes pick
   *     up the theme's `--vela-color-*` custom properties. The
   *     stylesheet is idempotent — calling `attach` many times
   *     across many vela-tables produces one shared `<style>` in
   *     `<head>`.
   *
   * Idempotent — calling `attach(mountEl)` with the same element
   * a second time is a no-op.
   */
  attach(mountEl: HTMLElement): void {
    if (this.#adoptedMount && this.#adoptedMount !== mountEl) {
      throw new Error(
        "vela-table: already bound to a different mount element " +
          "(one datatable mount per vela-table)",
      );
    }
    this.#adoptedMount = mountEl;
    if (mountEl.parentElement !== this) {
      this.appendChild(mountEl);
    }
    this.setAttribute("data-vela-mount", "attached");
    ensureAdoptedStylesheet(this.ownerDocument ?? document);
    // If the shadow root already exists (connectedCallback fired
    // in composed mode before attach), swap the internal shell for
    // an adopted-mode slot so the datatable's own <table> becomes
    // the sole visible surface.
    if (this.shadowRoot) {
      this.#renderAdopted();
    }
  }

  #render(): void {
    const table = document.createElement("table");
    table.setAttribute("part", "root");

    const thead = document.createElement("thead");
    thead.setAttribute("part", "header");
    const headerSlot = document.createElement("slot");
    headerSlot.setAttribute("name", "header");
    thead.appendChild(headerSlot);

    const tbody = document.createElement("tbody");
    const bodySlot = document.createElement("slot");
    tbody.appendChild(bodySlot);

    const tfoot = document.createElement("tfoot");
    tfoot.setAttribute("part", "pagination");
    const footerSlot = document.createElement("slot");
    footerSlot.setAttribute("name", "pagination");
    tfoot.appendChild(footerSlot);

    table.appendChild(thead);
    table.appendChild(tbody);
    table.appendChild(tfoot);

    const style = document.createElement("style");
    style.textContent = `
      :host { display: block; overflow-x: auto; }
      [part="root"] {
        width: 100%;
        border-collapse: collapse;
      }
      ::slotted([part="row"]:nth-child(even)) {
        /* Overridden by the IR bundle for variant=striped; default
           swap here is a subtle tint using currentColor so the
           table is still legible before the theme lands. */
        background: rgba(128, 128, 128, 0.04);
      }
      :host([variant="compact"]) ::slotted([part="row"]) {
        line-height: 1.2;
      }
    `;
    this.shadowRoot!.appendChild(style);
    this.shadowRoot!.appendChild(table);
  }

  /**
   * Adopted-mode shadow tree: a bare `<slot>` that projects the
   * adopted mount as the only visible content. A minimal `<style>`
   * declares `:host { display: block; overflow-x: auto; }` so the
   * host box behaves like the composed mode's outer container.
   */
  #renderAdopted(): void {
    const root = this.shadowRoot!;
    while (root.firstChild) root.removeChild(root.firstChild);
    const style = document.createElement("style");
    style.textContent = `:host { display: block; overflow-x: auto; }`;
    const slot = document.createElement("slot");
    root.appendChild(style);
    root.appendChild(slot);
  }

  #syncState(): void {
    // vela-table has no interactive states — the attribute exists
    // so the IR selector shape (`[data-vela-state~="..."]`) is
    // still queryable, even if empty.
    this.setAttribute("data-vela-state", "");
  }
}

/**
 * Adopted-mode light-DOM stylesheet. Injected once per document;
 * the rules resolve through the `--vela-color-*` custom properties
 * that the IR bundle (via `applyBundle('vela-components-core-table')`)
 * sets on every `vela-table` host. Because custom properties
 * inherit through light-DOM descendants, `setTheme(...)` swaps the
 * entire adopted subtree's colour scheme in place.
 *
 * Fallbacks (after the comma in each `var(...)`) match the seed
 * light theme so the table remains legible even before a bundle
 * is applied — the vela-table exit criterion is "readable naked
 * table", not "invisible until themed".
 */
const ADOPTED_STYLE_MARKER = "data-vela-table-adopted-css";

function ensureAdoptedStylesheet(doc: Document): void {
  if (doc.querySelector(`style[${ADOPTED_STYLE_MARKER}]`)) return;
  const style = doc.createElement("style");
  style.setAttribute(ADOPTED_STYLE_MARKER, "");
  style.textContent = `
    vela-table[data-vela-mount="attached"] [part="root"] {
      width: 100%;
      border-collapse: collapse;
      background: var(--vela-color-surface, #ffffff);
      color: var(--vela-color-text, #111827);
    }
    vela-table[data-vela-mount="attached"] [part="head"] {
      background: var(--vela-color-surface-panel, #f9fafb);
      color: var(--vela-color-text-secondary, #4b5563);
    }
    vela-table[data-vela-mount="attached"] [part="header-cell"] {
      text-align: left;
      font-weight: 600;
      padding: 0.4rem 0.6rem;
      color: var(--vela-color-text-secondary, #4b5563);
    }
    vela-table[data-vela-mount="attached"] [part="cell"] {
      padding: 0.35rem 0.6rem;
      color: var(--vela-color-text, #111827);
      border-bottom: 1px solid var(--vela-color-surface-panel, rgba(127, 127, 127, 0.25));
    }
    vela-table[data-vela-mount="attached"] [part="row"] {
      background: var(--vela-color-surface, transparent);
    }
    vela-table[data-vela-mount="attached"][variant="striped"] [part="row"]:nth-child(even) {
      background: var(--vela-color-surface-panel, rgba(128, 128, 128, 0.04));
    }
    vela-table[data-vela-mount="attached"][variant="compact"] [part="row"] {
      line-height: 1.2;
    }
    vela-table[data-vela-mount="attached"] [part="sort-indicator"] {
      color: var(--vela-color-text-secondary, #4b5563);
      font-variant-numeric: tabular-nums;
    }
  `;
  doc.head.appendChild(style);
}

/** Register the element once. Safe to call repeatedly. */
export function defineVelaTable(): void {
  const registry = (globalThis as { customElements?: CustomElementRegistry })
    .customElements;
  if (!registry) return;
  if (!registry.get("vela-table")) {
    registry.define("vela-table", VelaTable);
  }
}
