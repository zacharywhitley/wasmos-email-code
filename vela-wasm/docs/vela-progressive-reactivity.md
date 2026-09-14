# Vela Progressive Reactivity — Architectural Outline

**Status:** outline, 2026-08-06
**Frames:** [decisions.md#d-014](./decisions.md#d-014)
**Companion to:** [vela-framework.md](./vela-framework.md), [vela-strategy.md](./vela-strategy.md), [wasmos-ecosystem-strategy.md](./wasmos-ecosystem-strategy.md)

## Central proposition

**Vela removes the architectural boundary between static websites and reactive applications. Reactivity is a capability applied where needed, not a framework-wide commitment.**

## The problem

The current web stack creates a false binary:

- Build mostly static HTML with simple navigation and forms.
- Adopt an application framework, along with its component model, compiler, router, state system, lifecycle, build pipeline, and runtime.

There is almost no comfortable middle.

A page that needs one live search box, one derived total, one asynchronously updated status indicator, or one conditional panel should not require the developer to redefine the entire application around React, Vue, or Svelte. Yet that is often the practical consequence. The local requirement for a small amount of interactivity becomes an architectural decision for the whole site.

Vela should make reactivity **incremental, local, and optional**.

## The shape

A developer ought to be able to begin with ordinary HTML:

```html
<form>
  <input name="quantity" type="number">
  <input name="price" type="number">
  <output name="total"></output>
</form>
```

Then add a small dependency:

```js
vela.derive(
  "output[name=total]",
  ["input[name=quantity]", "input[name=price]"],
  ({ quantity, price }) => quantity * price
);
```

That should not turn the page into a "Vela application." It remains a web page that happens to contain one reactive relationship.

The same principle should hold as the application grows. Developers should be able to adopt Vela progressively:

```
HTML → enhanced HTML → local reactive regions → shared state → durable WasmOS-backed application
```

Each step should preserve the previous one rather than forcing a rewrite into a different programming model.

## Constraints on Vela

### HTML must remain primary

The authored structure should be recognizable HTML rather than a template language that only resembles HTML after compilation. Vela may analyze, annotate, or optimize it, but it should not require developers to mentally execute a compiler to understand what the page means.

### Reactivity should describe dependencies, not create an application runtime

Most reactivity is simply:

> When these values change, recompute or update this value.

That should be expressible directly. A developer should not need to create components, hooks, stores, effects, providers, reducers, or lifecycle handlers merely to state a dependency.

### The cost should scale with the feature

One reactive field should incur approximately the machinery required for one reactive field. It should not load the conceptual and runtime infrastructure needed for an entire single-page application.

### Reactive boundaries should be explicit

Vela should allow a developer to identify a small DOM subtree as reactive without taking ownership of the entire document. The rest of the page should continue to behave as ordinary HTML.

### Server rendering should not be a separate architecture

A page should work when rendered on the server, then acquire richer behavior when Vela becomes available. The server-rendered page should not be a temporary shell waiting for a client framework to reconstruct the "real" application.

### Removing Vela should degrade behavior, not destroy the page

Where practical, the underlying document should retain meaningful structure — links, forms, content, and navigation — without the Vela runtime. Reactivity should enhance the web rather than replace it.

### Framework adoption should remain reversible

Using one Vela feature should not force all future UI work into Vela. It should coexist with web components, ordinary JavaScript, server-rendered fragments, React, Vue, or Svelte. Vela should be **infrastructure that can be adopted selectively**, not a jurisdiction that demands control over the entire page.

## Positioning against the rest of the Vela stack

Progressive reactivity sits **below** the component runtime already documented in the rest of the Vela docs, not as a replacement for it:

- **Ordinary HTML** — no Vela involvement.
- **`vela.derive` / local reactive regions** — this document's primitive. One dependency, one recompute; no components; no session.
- **Custom elements with local reactive scopes** — mid-tier. A `<vela-search>` element with internal state but no capsule wire.
- **Full Vela components** — D-002's split-directory shape (UI + capsule + WIT). Durable state via [D-010](./decisions.md#d-010)'s substrate. Reactive projections via [D-004](./decisions.md#d-004)'s `Projection<T>`. SSR + hydrate via [D-008](./decisions.md#d-008).
- **WasmOS-backed applications** — capsules migrating across edges, continuity envelopes, multi-tab shared instances via [D-006](./decisions.md#d-006), out-of-tab capsule hosts via PLAN §14.1.

The higher tiers do not deprecate the lower ones. A page can use `vela.derive` for a single derived output *and* mount a `<vela-table source="customers">` full component *and* enhance a legacy `<form>` server-rendered fragment — in the same document.

## The design purpose this reframes

"Framework or nothing" is the discontinuity Vela was intended to close. The rest of the Vela architecture (component model, capsule wire, continuity, styling IR, adapter tiers) treats increasing sophistication as the developer's ceiling. This document establishes the corresponding **floor**: the entry point is a `<script>` tag and a one-line dependency declaration, not a build tool.

That gives Vela a much clearer purpose than "another frontend framework." It is addressing a genuine discontinuity in web development: the enormous jump in complexity between a document and an application, even when the desired behavior differs by only a few reactive relationships.

## Implications for what already exists

- **[D-002](./decisions.md#d-002) (Vela component split-directory shape)** — remains correct for the full-component tier. Progressive reactivity is a peer lane, not a supersession. Components are for durable/complex; local reactivity is for enhancing static pages. Both coexist.
- **[D-004](./decisions.md#d-004) (`Projection<T>`)** — remains the primitive for component-backed reactivity. `vela.derive` is a simpler primitive at a lower tier that never touches the SDK's session surface.
- **[D-007](./decisions.md#d-007) (adapter fit tiers)** — extends: progressive reactivity is a NEW abstraction level below the tiered adapters. React/Vue/Svelte consumers who want progressive reactivity for a single field don't need a component boundary at all.
- **[D-008](./decisions.md#d-008) (SSR + hydrate)** — remains correct. Progressive reactivity's "server rendering should not be a separate architecture" is complementary — SSR renders the initial HTML; `vela.derive` binds the reactive relationships client-side; hydrate is one path for full-component pages, `vela.derive` is another for enhanced-HTML pages.
- **[D-011](./decisions.md#d-011) (Styling IR)** — orthogonal. Styling is separate from reactivity. Progressive reactivity works with unstyled HTML; the Styling IR works with progressive-reactivity pages.

## Delivery is a separate concern

This document is architecture, not a shipping schedule. Actually landing the `vela.derive` primitive, defining what "one line of Vela" means in package terms, and reconciling with the existing component runtime is [D-014](./decisions.md#d-014) work — the decision entry adopts the constraint; concrete deliverables come in subsequent PLAN.md entries.
