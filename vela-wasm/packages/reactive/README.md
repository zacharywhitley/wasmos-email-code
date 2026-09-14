# @vela/reactive

Progressive-reactivity primitives for Vela per [D-014](../../docs/decisions.md#d-014).

## What this is

A ~2 KB gzipped runtime that lets a static HTML page acquire one
reactive relationship without booting a framework. No components. No
compiler. No session. Just three primitives that state "when these
inputs change, do this."

```html
<form>
  <input id="qty"   type="number" value="1">
  <input id="price" type="number" value="0">
  <output id="total"></output>
</form>

<script type="module">
  import { derive } from "@vela/reactive";
  derive("#total", ["#qty", "#price"],
    ({ "#qty": q, "#price": p }) => Number(q) * Number(p));
</script>
```

That is it. The page is still a page. Removing the script leaves a
working form.

## Progressive adoption

There are four escalating ways to use this package, each preserving
the previous:

### 1. One `<script>` tag + one attribute — no JS in your page.

```html
<script type="module" src="/vela-reactive.js"></script>
<div data-derive="#total from #qty,#price"></div>
```

The bundled `vela-reactive.js` (built from `@vela/reactive/auto-boot`)
scans for `data-derive` / `data-effect` / `data-compute` on
`DOMContentLoaded` and wires the primitives.

The DSL grammar is:

```
data-derive  := TARGET "from" DEP ("," DEP)* ("as" FN)?
data-effect  := IGNORED "from" DEP ("," DEP)* "as" FN
data-compute := CELL_NAME "from" DEP ("," DEP)* "as" FN
```

`FN` is looked up on `window.vela.derivers` / `.effects` /
`.computers`. Omitting `as FN` on `data-derive` uses the default
"concatenate the values" deriver — enough to prove the wiring is
live; real computations use the JS API.

### 2. Import one primitive — tree-shakable.

```js
import { derive } from "@vela/reactive/derive";
derive("#total", ["#qty", "#price"], ({ "#qty": q, "#price": p }) => Number(q) * Number(p));
```

A page that only uses `derive` never pays for `effect` + `compute`.
Bundle sizes measured 2026-08-08 (after Phase-2 additions):

| entry | raw (min) | gzip (level 9) |
| --- | ---: | ---: |
| whole triad | 4 307 B | **1 755 B** |
| just derive | 3 499 B | 1 512 B |
| just effect | 2 971 B | 1 343 B |
| just compute | 3 256 B | 1 451 B |

Budget: ≤25 KB gzipped for the triad (D-014). Actual: 1.8 KB. The
Phase-2 subpaths (`vela-reactive-element`, `computed-selector`,
`cross-doc`, `event-input`) are each imported only if used — a page
consuming only `derive` pays nothing for them. The "cost scales with
the feature" constraint still applies at 2 KB — this is comfortably
below the noise floor of a single vendor asset.

### 3. Full JS API — pull the whole triad.

```js
import { derive, effect, compute } from "@vela/reactive";

// A memoized reactive value.
const total = compute(["#qty", "#price"],
  ({ "#qty": q, "#price": p }) => Number(q) * Number(p));

// Write it into the DOM.
derive("#total", [total], (v) => String(Object.values(v)[0]));

// Do a side effect on every change.
effect([total], (v) => {
  console.log("total is now", Object.values(v)[0]);
});
```

### 4. Compose with a framework you already use.

`derive` / `effect` / `compute` accept a resolved `Element` in place
of a selector, so a React ref, Vue template ref, or Svelte
`bind:this` handle can drop straight in. The primitives never touch
`document` unless you hand them a selector — safe inside a Shadow
DOM subtree, an SSR-hydrated island, or a framework mount point.

## The triad

### `derive(target, deps, deriveFn) → Disposable`

"When these deps change, write the derived value to that target."

- `target` — CSS selector, `Element`, `NodeList`, or `Element[]`.
  Multi-match writes to every element.
- `deps` — array of CSS selectors, `Element`s, or reactive cells
  returned from `compute()`.
- `deriveFn` — `(values: {key: value}) → value`. Runs on the next
  animation frame; many dep changes in one tick coalesce into one
  call.

Target write shape follows the element: `.value` for
`<input>`/`<select>`/`<textarea>`; `.textContent` otherwise.

### `effect(deps, effectFn) → Disposable`

"When these deps change, run this side effect."

Same subscription semantics as `derive`; no return value. The
callback owns whatever mutation it performs (DOM writes, `fetch`,
`localStorage`, imperative APIs).

Idempotence is the caller's responsibility: the graph re-runs on
any dep flip, so `effect` bodies should tolerate re-runs with the
same input.

### `compute(deps, computeFn) → ReadonlyCell<T>`

"Fold these deps into a memoized reactive value."

Returns a cell with `.get()` and `.subscribe(fn)`. Memoized at the
value level — a `computeFn` that returns the same result as last
time never notifies downstream. Chainable: a `compute` can depend on
another `compute`.

## Phase-2 features (shipped 2026-08-08)

D-014 §Follows-from's four deferred extensions all land as
sibling subpaths of the triad — each opt-in, tree-shakable, and
imported only when a page uses it.

### `<vela-reactive>` reactive-region custom element

```html
<script type="module" src="/vela-reactive.js"></script>
<script type="module">
  import "@vela/reactive/vela-reactive-element";
  window.vela.derivers.multiply = ({ "#qty": q, "#price": p }) =>
    Number(q) * Number(p);
</script>

<input id="qty" value="1">
<input id="price" value="0">
Total: <vela-reactive dep="#qty,#price" as="multiply"></vela-reactive>
```

The element behaves as a `derive` whose target is the element's own
`textContent`. `dep` is a comma-separated selector list; `as` names a
deriver on `window.vela.derivers` (same registry the `data-derive`
DSL uses). Omitting `as` uses the "join values with a space" default.
Attribute mutation rewires without a page reload; disconnection
disposes the underlying graph node.

Importing the subpath has a side effect (`customElements.define`);
tree-shakers preserve it via the `sideEffects` entry in
`package.json`. NOT re-exported from the barrel — a page that doesn't
use the element doesn't ship it.

### Computed selectors — live-retargeting deps

```js
import { compute, computeSelector, derive } from "@vela/reactive";

const currentSection = compute(["#picker"],
  ({ "#picker": p }) => `[data-section="${p}"] .title`);

const liveTitle = computeSelector(currentSection);
derive("#active", [liveTitle], (values) => Object.values(values)[0]);
```

Or via the DSL, where `computed(NAME)` looks up
`window.vela.cells[NAME]`:

```html
<div data-compute="currentSection from #picker as pickSelector"></div>
<output id="active" data-derive="#active from computed(currentSection) as passthrough"></output>
```

`scanDeclarative` processes `data-compute` before `data-derive` /
`data-effect` in a two-pass scan, so `computed(...)` references
resolve regardless of DOM order.

Invalid selectors and no-match results warn to console and retain
the previous value — a transient stale selector during a re-render
doesn't crash the page.

### Cross-document cell sync

```js
import { syncAcrossDocuments } from "@vela/reactive";

// Cell registered elsewhere on window.vela.cells.cartTotal.
const handle = syncAcrossDocuments("cartTotal");

// Later — stop broadcasting and listening.
handle.dispose();
```

Two tabs (or same-origin frames, or a page and a service worker)
that both call `syncAcrossDocuments("cartTotal")` observe each
other's writes. Transport priority:

1. Caller-provided `options.channel` (used by tests to inject paired
   mocks — see `packages/reactive/src/cross-doc.test.ts`).
2. Global `BroadcastChannel` — namespaced as
   `vela:reactive:sync:<cellKey>`.
3. `localStorage` `storage` events — namespaced under the same key.
4. Silent no-op fallback for hosts without either.

Loop guard: every broadcast carries a per-handle `originId`;
incoming messages whose originId matches are dropped. Applying a
remote update sets a suppression flag so the local subscribe
callback does not re-broadcast the value we just accepted. Values
are round-tripped through JSON — cells carrying functions, DOM
nodes, or cycles are out of scope.

### Event delegation as reactive input

```js
import { eventCell, derive } from "@vela/reactive";

const query = eventCell("#search", "input");
derive("#hits", [query], ({ ...v }) => runSearch(Object.values(v)[0]));
```

`eventCell(selector, event, extract?)` returns a `Cell<T>` driven by
delegated events matching a selector. ONE document-level listener
per event type keys the full set of handles for that type — ten
`eventCell(_, "click", _)` calls share one native listener. Extractor
defaults to `.value` for `input` / `change`, the Event itself for
anything else. The returned cell composes with the graph like any
other dep.

## What still breaks progressive-reactivity's constraints (and doesn't ship)

- **Auto-tracking.** No property-access proxies. If you didn't name
  a dep, it isn't a dep. D-014 constraint 2: "reactivity describes
  dependencies, not runtime."
- **Cycles.** A cell that transitively depends on itself throws at
  registration. Failure is synchronous at authoring time, not a
  runtime infinite-loop.
- **Automatic cleanup.** Every primitive returns a `Disposable`; SPA
  route swaps that tear down a subtree call `.dispose()` themselves.
- **Multi-user coordination / server-driven reactivity.** Cross-tab
  sync is same-origin only and does not involve a server. If a
  document needs live-collaborative editing or server-pushed cell
  updates, that's the mid-tier (custom elements with local reactive
  scopes) or full-component tier — not this package.

## Where this sits in the Vela tier ladder

Lowest tier of the Vela stack per D-014:

```
ordinary HTML
  → @vela/reactive (this package)      ← you are here
    → custom elements with local reactive scopes
      → full Vela components (D-002)
        → WasmOS-backed applications with continuity
```

Each higher tier does NOT deprecate this one. A page can use
`derive` for a single derived total AND mount a `<vela-table>` full
component AND enhance a legacy `<form>` — in the same document.

## Composing with `@wasmos/auth`

`@wasmos/auth`'s `subscribe()` handle is a change-notifier; wrapping
it in a Vela cell so a `derive` can bind against the principal is
straightforward:

```js
import { installAuth, getPrincipal, subscribe } from "@wasmos/auth";
import { compute } from "@vela/reactive";

// Bridge: a compute whose "dep" is a manual notifier.
// (A named bridge helper is a Phase-2 escalation if this becomes
// common. For now the manual pattern documents the shape.)
```

The formal `@vela/reactive` ↔ `@wasmos/auth` bridge is not in this
package — it lives in whichever framework adapter needs it (React
`useSyncExternalStore`, Vue `ref`, etc.). Progressive reactivity is
INFRASTRUCTURE the auth accessors can consume, not the other way
around.

## Verification

```sh
pnpm -F @vela/reactive test          # 79 tests (42 Phase-1 + 37 Phase-2), includes bundle-size guardrails
pnpm -F @vela/reactive build
pnpm -F @vela/reactive typecheck
```

Runs under `happy-dom`. `MutationObserver` and
`requestAnimationFrame` are polyfilled; production runs in a real
browser fine either way.
