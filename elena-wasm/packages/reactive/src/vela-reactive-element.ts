// @vela/reactive — `<vela-reactive>` reactive-region custom element.
//
// D-014 Phase-2 shorthand. Per D-014 §Follows-from, "reactive-region
// annotations (`<vela-reactive>`)" were explicitly deferred out of
// Phase-1 and land here. The element behaves as a declarative
// `derive` whose target is the element itself:
//
//   <vela-reactive dep="#qty,#price" as="multiply"></vela-reactive>
//
// wires `derive(<this element>, ["#qty", "#price"], multiply)` — the
// element's `textContent` receives the deriver's result on every dep
// change. No `data-*` prefix and no `TARGET from ...` DSL: the target
// IS the element, so the attribute vocabulary reduces to (deps, fn).
//
// Why a subpath and not the barrel: importing this module has a side
// effect (`customElements.define`). Consumers who don't want the
// element must not pay for it, and bundlers who don't preserve side
// effects on tree-shaken subpaths would silently drop the definition.
// The barrel re-export MUST remain absent; the `sideEffects` entry in
// `package.json` marks this file so a bundler consuming the subpath
// keeps the `define` call.
//
// Design notes:
//   - Attribute name `dep` (singular, comma-separated) matches the
//     JS API's `deps` array shape without pluralizing an HTML
//     attribute where singular reads more naturally in markup.
//   - `as` names a deriver on `window.vela.derivers` (same registry
//     the `data-derive` DSL uses). Omitting it uses the default
//     "join values with a space" deriver — enough to prove wiring,
//     real math goes through JS.
//   - Content model: the element's existing children are REPLACED on
//     first flush. Placeholder text (loading spinners, "0", etc.) can
//     go between the tags and is overwritten as soon as the graph
//     resolves; SSR pages using the element to hydrate a
//     server-rendered value therefore keep working if reactivity
//     never boots (constraint 6: "removing Vela degrades, doesn't
//     destroy").
//   - Disconnection: `disconnectedCallback` calls the Disposable's
//     `.dispose()` so removing the element from the tree drops the
//     graph node — no leaked listeners after an SPA route swap.
//   - Attribute observation: `dep` and `as` are observed. Mutating
//     either replaces the underlying `derive` binding — deps change
//     without a page reload.

import { derive } from "./derive.js";
import type { Disposable } from "./derive.js";
import { installGlobal } from "./bootstrap.js";

const ATTRS = ["dep", "as"] as const;

export class VelaReactiveElement extends HTMLElement {
  static get observedAttributes(): ReadonlyArray<string> {
    return ATTRS;
  }

  // The active derive binding. Rewired on attribute mutation and on
  // (re)connection. Null until the first successful `bind()`.
  private handle: Disposable | null = null;
  // Guard against `connectedCallback` and an initial
  // `attributeChangedCallback` both attempting to bind. Only bind
  // when the element is actually in the DOM AND we can resolve its
  // deps to non-empty selectors.
  private connected = false;

  connectedCallback(): void {
    this.connected = true;
    this.rebind();
  }

  disconnectedCallback(): void {
    this.connected = false;
    this.dispose();
  }

  attributeChangedCallback(
    name: string,
    oldValue: string | null,
    newValue: string | null,
  ): void {
    if (oldValue === newValue) return;
    if (!this.connected) return;
    // Observed attrs mean "the binding shape changed" — tear down and
    // rewire. Cheap: one graph-node dispose + one register.
    this.rebind();
  }

  private rebind(): void {
    this.dispose();
    const depAttr = this.getAttribute("dep");
    if (!depAttr) return;
    const deps = depAttr
      .split(",")
      .map((s) => s.trim())
      .filter((s) => s.length > 0);
    if (deps.length === 0) return;
    const fnName = this.getAttribute("as");
    const g = installGlobal();
    const deriver = fnName ? g.derivers[fnName] : g.derivers["__default"];
    if (!deriver) {
      // Match the `data-derive` scanner's failure mode — throw so the
      // page author sees the missing registration synchronously.
      throw new Error(
        `@vela/reactive: <vela-reactive as="${fnName}"> — deriver '${fnName}' not found on window.vela.derivers`,
      );
    }
    this.handle = derive(this, deps, deriver);
  }

  private dispose(): void {
    if (this.handle) {
      this.handle.dispose();
      this.handle = null;
    }
  }
}

// Idempotent registration. A page that imports this subpath twice
// (e.g. via two bundles) MUST NOT throw a "already defined" error —
// the second import is a no-op.
if (typeof customElements !== "undefined" && !customElements.get("vela-reactive")) {
  customElements.define("vela-reactive", VelaReactiveElement);
}
