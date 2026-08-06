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
// # Composition note (task-scope docs)
//
// The existing `wasmos-datatable-component` WASM capsule renders
// its own <table> subtree via DomPatcher (see
// `crates/wasmos-datatable-component/src/lib.rs`). It is NOT a
// web component — it exports the reactive-view interface and its
// DOM appears inside a mount div, not a shadow root. A
// "styled data-table" would either (a) migrate the capsule to
// emit `part` attributes on its `<table>` / `<th>` / `<td>` (a
// capsule change, out of scope for Phase 2), or (b) wrap its
// output in `<vela-table>` (which loses the `part`-selector
// benefit because slotted nodes without the right `part`
// attribute don't match). Recommendation for Phase 2: ship
// <vela-table> as a standalone primitive; a follow-up patch can
// wire the DataTable capsule to emit `part=` labels.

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

  attributeChangedCallback(): void {
    if (!this.shadowRoot) return;
    this.#syncState();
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

  #syncState(): void {
    // vela-table has no interactive states — the attribute exists
    // so the IR selector shape (`[data-vela-state~="..."]`) is
    // still queryable, even if empty.
    this.setAttribute("data-vela-state", "");
  }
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
