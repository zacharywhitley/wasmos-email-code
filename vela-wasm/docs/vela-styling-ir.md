# Vela Styling IR — Design Proposal

**Status:** proposal, 2026-08-05
**Owner:** unassigned
**Affects:** [vela-framework.md](./vela-framework.md), [wasmos-ecosystem-strategy.md](./wasmos-ecosystem-strategy.md), [decisions.md#d-002](./decisions.md#d-002), [decisions.md#d-007](./decisions.md#d-007), [decisions.md#d-008](./decisions.md#d-008)
**Depends on:** WIT + wit-bindgen, `@wasmos/dom-patcher`, D-008 hydrate lane

## Summary

Vela introduces a **Styling Intermediate Representation** — a portable semantic layer between components and their visual presentation. Components declare what they *are* (roles, states, anatomy, intent); themes provide values; renderers translate to CSS, native toolkits, terminal, or SSR. Not another CSS. Not another design system. A **styling ABI** for the same reason WIT is a component ABI: because interop needs a stable contract, not a common vocabulary agreement.

## The gap

Web Components solved the component model. Every design system — Material, Shoelace, FAST, Spectrum, Carbon, Fluent — solved *its* styling. None solved styling *interop*.

Drop a Shoelace button, a Spectrum dialog, and a FAST menu into the same page: they work together, they look like three different apps. The custom-property vocabularies don't align:

```
Shoelace   --sl-color-primary
Material   --md-sys-color-primary
FAST       --accent-fill-rest
Spectrum   --spectrum-blue-700
```

Same concept, four APIs. Themes don't port. Runtime theme switching means picking one library and staying in it. Cross-platform rendering (native toolkit, terminal, PDF) means rewriting styles per platform. Automated analysis of visual consistency is impossible because the underlying model is CSS custom properties, which are strings.

The web has a **component ABI** (custom elements + Shadow DOM + slots + attributes). It has no **styling ABI**.

Vela sits above WasmOS. WasmOS treats capabilities, state, and continuity as OS services. Styling is currently the exception — every component and every framework still owns its own visual layer. The Styling IR closes that gap.

## Non-goals

- **Not a CSS replacement.** CSS stays the rendering backend on the web. The IR compiles *to* CSS. Consumers writing raw CSS keep writing raw CSS.
- **Not a component library.** Vela ships a small reference set (button, dialog, table, form controls) to prove the model. The IR is the contract; anyone can implement components against it.
- **Not a design system.** No "primary is blue." The IR is empty of values; themes fill it.
- **Not a token pack.** Tokens live below the IR — they answer "what is `accent`?" The IR answers "what does `role: action.primary` *mean*?"
- **Not a browser-only thing.** Web is the first backend; native toolkits and terminal are peer backends, not exports.

## Where it sits

```
                    Application
                        │
                        ▼
                 Vela Components
                        │
                        ▼
            ┌─── Styling IR (portable) ───┐
            │                             │
            ▼                             ▼
     Theme (values)              Component Contract
     (bundled or fetched)        (parts + roles + states)
            │
            ▼
    Style Resolution Engine
            │
   ┌────────┼─────────┬─────────┬────────┐
   ▼        ▼         ▼         ▼        ▼
  CSS +   Native    Terminal   PDF      SSR
  Shadow  (GTK/Qt/  (ANSI/    (print)   (static CSS
   DOM     SwiftUI)  ncurses)            + hydrate-safe)
```

The IR occupies the same architectural role WIT occupies for functional interfaces (D-002/D-003) and D-008's `ResumeDescriptor` occupies for hydration. Portable contract, target-specific compilation, runtime resolution.

## Design principles

1. **Intent, not implementation.** Every IR statement describes what a thing is, not how it looks. `role: action.primary` is portable; `background: #2563eb` isn't.
2. **Separation of tokens from rules.** Tokens are values (`accent = #2563eb`, `radius.control = 6px`). The IR is rules and relationships (`primary actions use accent surfaces`). One without the other is a glorified variable file.
3. **Deterministic resolution.** Given `(component, part, role, state, context, theme)`, the resolver produces one canonical output. No ambient specificity wars.
4. **Portable core + typed escape hatches.** The core stays platform-neutral. Platform-specific effects (`backdrop-filter`, terminal box-drawing) live in named extension blocks the compiler treats as opaque.
5. **Analyzable at compile time.** Unknown roles, invalid state combos, missing parts, incomplete themes, contrast-ratio violations — all catchable before shipping.
6. **Runtime composable.** Themes swap by changing token values, not by loading new component definitions. Accessibility overrides (high contrast, reduced motion, large text) resolve at style time, not at CSS-cascade time.
7. **Adapters are first-class.** Third-party component libraries (Shoelace, Material, FAST) get an adapter package that maps their internal anatomy onto the IR. A Shoelace dialog and a Vela dialog end up visually identical because they resolve through the same roles.

## The IR

### Semantic roles

Every visual element has a role. Roles never carry color, spacing, or shape values — those come from the theme.

```
surface.application    surface.panel     surface.overlay     surface.raised
text.primary           text.secondary    text.disabled       text.inverse
action.primary         action.secondary  action.quiet        action.destructive
status.info            status.success    status.warning      status.error
border.subtle          border.strong     border.focus
focus.default          focus.strong
selection.background   selection.text
```

The full catalog lives in `docs/styling-ir/roles.md` (spec sibling; ships with the IR). Adding a role is a decision-doc-scale change; extending an existing role's states is a routine PR.

### Structural axes

```
shape.square    shape.rounded    shape.control    shape.pill    shape.circle
spacing.inline.{xs,s,m,l,xl}     spacing.block.{xs,s,m,l,xl}
density.compact   density.normal   density.comfortable
elevation.flat    elevation.raised   elevation.overlay   elevation.modal
```

### Interaction state

States are first-class objects, not selector suffixes. The IR names them; the CSS backend picks the pseudo-class; the native backend picks the state enum; the terminal backend picks the palette variant.

```
default   hover   active   focus   focus-visible
disabled  selected  invalid   loading   dragging
```

### Typography

```
heading.{xl,l,m,s}   body.{l,m,s}   caption   code
```

### Motion

```
motion.none   motion.standard   motion.emphasized   motion.reduced
```

Duration and easing curves live in the theme; the IR only says *which class* of motion applies.

### Context

Resolution reads a context object at runtime:

```
theme: light | dark | high-contrast
platform: web | desktop | mobile | terminal
input: touch | mouse | keyboard | pen
motion: normal | reduced
text-size: normal | large | xlarge
direction: ltr | rtl
```

Context isn't stored in the IR — it's an input to the resolver. Backends observe context changes and re-resolve.

### Component anatomy

Each component declares its parts. Parts are named nodes the design system can target.

```
component button {
  parts { root  label  icon  spinner }
}

component dialog {
  parts { surface  header  title  close-button  body  footer }
}

component table {
  parts {
    root  header  header-cell  row  cell
    sort-indicator  filter-chip  pagination
  }
}
```

Parts compose. `dialog.footer` may contain `button.root` — the resolver applies the footer's context (density, spacing) to the nested button.

## Syntax

The IR is declarative. Prefer WIT-adjacent phrasing so the same tooling audience reads it fluently.

```
style button.primary {
  component button
  part root

  role action.primary
  shape control
  density normal
  typography body.m

  state default {
    surface accent
    content on-accent
    border none
    elevation raised
  }

  state hover {
    surface accent-hover
  }

  state focus-visible {
    focus strong
  }

  state disabled {
    opacity disabled
    interaction blocked
  }
}
```

Declarative only. No conditionals, no computation, no arbitrary CSS in the core. If a rule needs a computed value, it belongs in the theme or the resolver.

### Resolution rule for identifiers inside `state` blocks

Inside a `state` block, each declaration is `<axis> <identifier>`. The resolver looks the identifier up first in the theme's token catalog under the axis-specific prefix, and falls back to the role catalog if not found there:

| axis          | primary token-catalog prefix | fallback role-catalog family |
| ------------- | ---------------------------- | ---------------------------- |
| `surface`     | `color.*`                    | `surface.*`                  |
| `content`     | `color.*`                    | `text.*`                     |
| `border`      | `color.*` (or literal, below)| `border.*`                   |
| `focus`       | `color.*`                    | `focus.*`                    |
| `elevation`   | `elevation.*`                | —                            |
| `opacity`     | `opacity.*`                  | —                            |
| `motion`      | `motion.*`                   | —                            |
| `interaction` | (literal only, below)        | —                            |

Established by the [paper compile](./styling-ir/paper-compile.md#gap-1-token-vs-role-references-inside-state-blocks).

### Reserved literal keywords inside `state` blocks

A small closed set of literal values is reserved per axis. Literals never look up a token or role; they emit a specific value directly:

| axis          | literal      | meaning                                                   |
| ------------- | ------------ | --------------------------------------------------------- |
| `border`      | `none`       | no border rendered                                        |
| `elevation`   | `none`       | no elevation shadow rendered                              |
| `interaction` | `blocked`    | pointer-events disabled + not-allowed cursor              |
| `interaction` | `allowed`    | default interaction (explicit re-enable if inherited)     |

Any value not in this table on the corresponding axis is looked up per the resolution rule above. Established by the [paper compile](./styling-ir/paper-compile.md#gap-3-literal-keywords-inside-state-blocks).

### `content` vs. `text.*`: presentational axis vs. semantic role

`content` inside a `state` block is a PRESENTATIONAL axis (it sets the foreground colour of ANY child content — text, icon, spinner glyph — inside the part). `text.*` in the role catalog is a SEMANTIC role that describes what the text IS. A part with a `content on-accent` declaration renders every foreground child in the on-accent colour regardless of whether the child is a text node or an SVG icon. Established by the [paper compile](./styling-ir/paper-compile.md#gap-2-content-vs-text-vocabulary).

## The token layer

Themes provide *values*:

```
theme light {
  color.accent          = #2563eb
  color.accent-hover    = #1d4ed8
  color.on-accent       = #ffffff
  color.surface         = #ffffff
  color.surface-overlay = #f9fafb
  color.danger          = #dc2626
  color.focus-strong    = #1e3a8a

  radius.control        = 6px
  radius.container      = 12px

  spacing.inline.m      = 16px
  spacing.block.m       = 8px
  spacing.m             = 12px
  spacing.l             = 16px

  typography.body.m.family      = system-ui, sans-serif
  typography.body.m.size        = 14px
  typography.body.m.weight      = 500
  typography.body.m.line-height = 1.5

  elevation.raised      = 0 1px 2px rgba(0,0,0,0.06)
  elevation.overlay     = 0 8px 24px rgba(0,0,0,0.12)

  motion.standard.duration = 120ms
  motion.standard.easing   = cubic-bezier(0.2, 0, 0.2, 1)

  opacity.disabled      = 0.5

  focus.default.width   = 2px
  focus.default.offset  = 2px
  focus.strong.width    = 3px
  focus.strong.offset   = 2px
}
```

Themes are pure data. They never reference components, roles, or states — those are the IR's job. This separation lets a single theme drive every Vela component, every third-party adapter, every backend.

## The resolution function

```
StyleSet = resolve(
  component,   // e.g. "button"
  part,        // e.g. "root"
  role,        // e.g. "action.primary"
  state,       // e.g. { hover: true, focus-visible: false }
  context,     // e.g. { theme: dark, input: touch }
  theme        // the loaded theme
)
```

`StyleSet` is backend-neutral: a shape the CSS backend turns into a `::part()` rule, the native backend turns into a widget-style object, the terminal backend turns into an ANSI escape sequence.

The resolver is pure. Given the same inputs, always the same output. No global state, no ambient specificity.

### State composition order

A part in the DOM can carry multiple states at once (`hover` + `focus-visible`, `active` + `focus`, etc.). The resolver composes them in this fixed precedence, LAST wins per property:

```
default → hover → active → focus-visible → disabled
```

`state.default` is always the base; every other active state overlays on top, later states winning on shared properties. `state.disabled` always sits at the top of the stack — a disabled control cannot meaningfully be hovered or focused, so its properties win regardless of what else is active. Established by the [paper compile](./styling-ir/paper-compile.md#gap-4-state-composition-order).

## Backends

### CSS + Shadow DOM (Phase 1)

Emits CSS custom properties on the host, and `::part()` rules against component-declared parts:

```css
vela-button::part(root) {
  background: var(--vela-surface-accent);
  color: var(--vela-content-on-accent);
  border-radius: var(--vela-radius-control);
  box-shadow: var(--vela-elevation-raised);
}
vela-button::part(root):hover {
  background: var(--vela-surface-accent-hover);
}
vela-button[data-vela-state~="disabled"]::part(root) {
  opacity: var(--vela-opacity-disabled);
  pointer-events: none;
}
```

The `data-vela-state` attribute list is IR-managed. Consumers never write it.

**Auto-generated transitions.** For every axis where a `state.*` block overrides a value declared in `state.default`, the CSS backend emits a `transition:` for the corresponding CSS property using `theme.motion.standard.duration` + `theme.motion.standard.easing` as defaults. An explicit `motion <token>` declaration inside a `state` block overrides the default. Under `context.motion = reduced` the resolver emits `transition: none` for every part regardless of theme values. Established by the [paper compile](./styling-ir/paper-compile.md#gap-8-implicit-transitions-under-reduced-motion).

### Native toolkits (Phase 4)

GTK, Qt, SwiftUI, WinUI, AppKit. Each backend maps roles onto the toolkit's own theming API. A Vela component with a native backend renders as a real native widget, not a webview.

### Terminal (Phase 4)

ANSI 256-color palette, Unicode box-drawing, ncurses colour pairs. The same `role: action.primary` that renders as a blue button on the web renders as a highlighted-inverse row in `htop`-style TUIs.

### PDF/print (Phase 4)

Print-safe token palette, no motion, no elevation.

### SSR (Phase 3)

The SSR backend emits inline `<style>` with the resolved CSS AND stamps `data-vela-state` attributes so the D-008 hydrate lane doesn't reflow. Deterministic output — the same `(component, theme, context)` produces byte-identical HTML.

## Component contract (visual ABI)

A component's WIT surface declares which parts it exposes. The Styling IR compiler validates that every part named in a style rule maps to a declared part on the referenced component. This is the interoperability contract.

```wit
package wasmos:styling@0.1.0;

interface component-parts {
  record part {
    name: string,
    role-hint: option<role>,
  }

  record role {
    id: string,     // e.g. "action.primary"
  }

  variant part-error {
    unknown-part(string),
    duplicate-part(string),
    empty-parts,
  }
}

world vela-component {
  export component-parts;
  export list-parts: func() -> list<component-parts.part>;
}
```

Components implement `list-parts` at build time via a proc-macro (`#[vela::component]`) so runtime introspection is free.

## Third-party adapters

An adapter is a small package that maps a third-party component's anatomy onto Vela roles. Example: `@vela/shoelace` provides:

```
adapter shoelace {
  map sl-button {
    part::base   -> button.root
    part::label  -> button.label
    part::prefix -> button.icon
  }
  map sl-dialog {
    part::panel   -> dialog.surface
    part::header  -> dialog.header
    part::title   -> dialog.title
    part::close-button -> dialog.close-button
    part::body    -> dialog.body
    part::footer  -> dialog.footer
  }
}
```

The adapter loads at runtime, registers the mappings, and every Shoelace component in the app resolves through the same theme as every Vela component. No dual-theming, no fork.

D-007's fit-tier taxonomy applies here too. Shoelace is a **clean fit** for the styling IR because it already exposes Shadow DOM parts. HTMX is a **shim fit** (no parts, no Shadow DOM — the adapter has to inject styles at attribute-selector level). Material's `md-*` components are a **partial fit** — some parts are exposed, some aren't; the adapter documents where it can and can't reach.

## Extensions

Portable core, escape hatches at the edges. Platform-specific effects live in named extension blocks:

```
style dialog.surface {
  ...
  state default {
    surface overlay
    elevation modal
  }

  extension web {
    css-property backdrop-filter blur(12px)
    css-property will-change transform
  }

  extension native {
    macos vibrancy popover
  }
}
```

The compiler treats extension blocks as opaque payloads for the named backend. Missing an extension for the active backend is silent-drop (the backend doesn't know about it, that's the contract). Extension keys are validated per-backend by the backend's own schema.

## Compiler

Inputs:

- The IR source tree (`*.style` files).
- The component contracts (from `list-parts` at build time).
- The token catalog (a theme).
- Optional accessibility profiles (contrast targets, motion sensitivity).

Outputs:

- Per-backend bundles (`bundle.css`, `bundle.native.json`, `bundle.terminal.pal`, `bundle.ssr.css`).
- A JSON manifest describing what was resolved and what fell through to defaults.

Validation:

- Every referenced role exists.
- Every referenced part exists on the referenced component.
- Every state name is in the state vocabulary.
- The theme provides every token any style rule needs. A theme missing a token that any style rule references is a compile error, not a warning ([Gap 5](./styling-ir/paper-compile.md#gap-5-tokens-referenced-by-the-design-doc-that-are-not-in-the-seed-theme)).
- Accessibility constraints pass — every (background, foreground) pair meets its contrast target, motion respects `motion.reduced`, focus ring exists on every actionable state.
  - **Per-theme validation.** Contrast is validated per (theme, style-rule) combination. Every theme the compiler builds a bundle for must pass every rule's contrast contract. A theme that fails is a build error, not a warning ([Gap 6](./styling-ir/paper-compile.md#gap-6-contrast-validation-and-dark-themes)).
  - **Text vs. non-text thresholds.** Text roles use text-contrast thresholds (WCAG AA = 4.5:1 for normal text, 3:1 for large text). Non-text roles (surface, focus, border) use non-text-contrast thresholds (WCAG AA = 3:1). The role's family in the [role catalog](./styling-ir/roles.md) determines which threshold applies ([Gap 7](./styling-ir/paper-compile.md#gap-7-non-text-contrast-thresholds)).
- No unused style definitions.

## Runtime

Small — most work happens at compile time. The runtime handles:

- Theme loading (from a bundle, from a fetched URL, from a WasmOS capability).
- Dynamic theme switching (re-resolves and re-applies without unmounting components).
- Context propagation (media queries, user preferences, capability grants).
- Backend selection (which bundle to load in which host).
- Accessibility overrides (an OS-level "reduce motion" toggle reaches through here).

The runtime is a small JS module (`@wasmos/styling`) plus a Rust core (`wasmos-styling-runtime`) for hosts that boot in-tab without JS.

## Delivery phases

Phase 0 — **Scope & spec** (done, 2026-08-05). This doc. Role catalog draft. Theme grammar draft. One example component (`button`) rendered to walk through the compile path end-to-end on paper. Decision doc D-011 formally adopting the IR.

Phase 1 — **MVP** (done, 2026-08-05). IR grammar + parser (Rust, `crates/wasmos-styling-ir/`); compiler + validation with WCAG-conformant contrast checks; runtime (`packages/@wasmos/styling/`) loads a theme and applies it via the CSS backend (`packages/@wasmos/styling-css/`); three reference themes shipped (`@vela/theme-light`, `@vela/theme-dark`, `@vela/theme-high-contrast`); working `<vela-button>` component (`packages/@vela/components-core/`) with primary / secondary / quiet / destructive variants + disabled + loading states. First consumer: `examples/form-workspace` migrated end-to-end (`refactor(form-workspace): migrate to <vela-button>`). Acceptance: Playwright pixel-diff assertion passes against committed baselines (`tests/browser/form-workspace-styling.spec.ts` — light + dark theme baselines under `tests/browser/screenshots/`); runtime theme swap survives a form field's value (no unmount) and rewrites host custom-property block only.

Phase 2 — **Component set + third-party adapters** (adapters shipped 2026-08-05 / 2026-08-06; first-party component set still outstanding). `<vela-dialog>`, `<vela-input>`, `<vela-select>`, `<vela-checkbox>`, `<vela-table>` (leaning on the existing `wasmos-datatable-component`) remain to land. Third-party adapters landed first: `@vela/shoelace` and `@vela/material` are both live under `packages/shoelace/` and `packages/material/` respectively — see [Phase 2 delivery notes](#phase-2-delivery-notes) below.

Phase 3 — **SSR + hydrate integration** (next-consumer landed 2026-08-06; IR compiler SSR-safe emit still outstanding). Component-adoption criteria, adapter-tier graduation triggers, and next-consumer scoping for this phase are written up in [PLAN.md §14.3](../PLAN.md#143-styling-ir-phase-3-scope) — Phase 3 lands against those bars. The landed piece: `examples/settings-pane/` (port 5198) is the first product-shaped SSR + hydrate consumer past `task-list`. It composes `<vela-button>` + `<vela-dialog>` + `<vela-select>` on top of a settings surface whose sections (profile / locale / notifications / appearance) round-trip through the D-008 pipeline without a snapshot re-fetch. First paint arrives in the correct light or dark theme via `?theme=` (the vite plugin pre-emits the `@wasmos/styling-css` bundles against `@vela/theme-dark` and inlines the `<style data-vela-bundle="…">` blocks into `<head>`; the client-side `installCore()` finds those elements by their bundle attribute and reuses them, so no cascade-shifting style insertions land at hydrate). Playwright coverage: `tests/browser/settings-pane.spec.ts`. Still outstanding for the design doc's Phase 3 clause: an IR-compiler SSR emitter that produces the CSS bundle from `.style` sources rather than the hand-written `packages/components-core/src/bundle.ts`, plus the deterministic snapshot-tested output for that pipeline. Those pieces don't gate on the next-consumer landing — the next-consumer proves the wire shape holds under a real page.

Phase 4 — **Alternative backends**. Terminal (ANSI) as the first non-web target — proves the abstraction is real. Native toolkit (GTK first, macOS AppKit second) once terminal is validated.

Phase 5 — **Analysis + tooling**. Contrast validation. Unused-role detection. Cross-adapter consistency report. AI-assisted generation (roles as prompts, not hex codes).

## First consumer

**Phase 1 (shipped 2026-08-05):** `examples/form-workspace` (port 5192) migrated as the acceptance test.

Before: hand-rolled classes and inline styles in `examples/form-workspace/index.html`; every field's shape/spacing is a magic number.

After: the guest emits ordinary DOM (which it already does via `DomPatcher`); the styling IR compiles to a CSS bundle the example loads; the theme is a `light` bundle. The visual output is verified by a Playwright pixel-diff screenshot spec against committed baselines — `tests/browser/form-workspace-styling.spec.ts` snapshots the button row under both the light theme and after a runtime `setTheme('dark')` swap, so the spec doubles as the visual half of the theme-swap guarantee.

Then swap themes at runtime:

```js
import { setTheme } from "@wasmos/styling";
await setTheme("dark");   // fetches or picks the dark bundle; re-resolves
```

The pixel snapshot changes; no components remount; no state loss.

**Phase 3 next consumer (landed 2026-08-06):** `examples/settings-pane` (port 5198), backed by `crates/wasmos-settings-pane-component/`. Product-shaped (profile / locale / notifications / appearance sections built from `<input>` / `<select>` / `<input type="checkbox">` controls under one continuity envelope); composes `<vela-button>` + `<vela-dialog>` + `<vela-select>` past the ≥2-widgets clause; round-trips through the D-008 SSR pipeline unchanged (server renders, browser attaches to the same instance via D-006 name resolution, commands mutate); dark-mode first-load via `?theme=dark` — the vite plugin pre-emits the `@wasmos/styling-css` bundles against `@vela/theme-dark` and inlines the `<style data-vela-bundle="…">` blocks into `<head>`, and the client-side `installCore()` reuses them (Playwright MutationObserver in `tests/browser/settings-pane.spec.ts` confirms no cascade-shifting style insertions post-hydrate). The consumer choice was `settings` over `task-list-styled` / `continuity-browser-styled` because settings naturally combines every form-control kind the SSR emitter has to serialise (text, email, select+option, checkbox) inside a multi-section container — task-list only exercised a `<ul>` of `<li>`, and a real product surface has to prove the emitter handles nested `<section>` roots with headers and mixed control types.

## Testing strategy

- **Compiler snapshot tests.** Every IR sample compiles to a canonicalized bundle; the bundle is committed. Any change to the compiler that alters output requires the snapshot to be regenerated deliberately, so behaviour changes are visible in review.
- **Renderer golden output.** Each backend has a suite of `(IR, theme, context) → expected output` pairs.
- **Browser specs.** Playwright specs verify the CSS backend renders the reference components correctly under every state combination. Includes a "swap theme at runtime" spec that checks no re-mount.
- **Accessibility.** Contrast checks in CI. High-contrast theme is a shipped variant; specs must pass under it.
- **Adapter conformance.** Each adapter package has a spec that mounts one of every kind of that library's components under the Vela theme, verifies the theme reaches every part.

## Package layout

```
crates/
  wasmos-styling-ir/           # parser + compiler + validation
  wasmos-styling-runtime/      # Rust-native runtime for non-JS hosts

packages/
  @wasmos/styling/             # JS runtime, backend selection, theme loading
  @wasmos/styling-css/         # CSS + Shadow DOM backend
  @wasmos/styling-ssr/         # SSR-safe CSS emitter (composes with D-008)

  @vela/theme-light/           # reference light theme
  @vela/theme-dark/            # reference dark theme
  @vela/theme-high-contrast/   # a11y theme; required for CI

  @vela/components-core/       # button, dialog, input, select, checkbox, table
  @vela/shoelace/              # Shoelace adapter (Phase 2)
  @vela/material/              # Material adapter (Phase 2+)

docs/
  vela-styling-ir.md           # this file
  styling-ir/
    roles.md                   # full role catalog + owner
    grammar.md                 # IR grammar spec
    themes.md                  # theme grammar spec
    extensions.md              # per-backend extension keys
```

## Ties to existing decisions

- **D-002 (Vela component shape).** Components already have UI/capsule split. The IR adds a `parts` declaration to the UI side; capsule side is unaffected.
- **D-004 (Projection<T>).** State semantics (reactive data) stay orthogonal to visual state (hover, focus). The IR names visual state; Projection names business state. A projection can drive a visual state (e.g. `state.loading = projection.pending`) but they're not the same axis.
- **D-006 (instance identity).** Untouched. Two views onto the same instance share visual state only via the projection layer they subscribe to.
- **D-007 (adapter fit tiers).** Applies to styling adapters too. Shoelace = clean; Material = partial (some parts exposed); HTMX = shim (no parts). Adapter READMEs declare their styling tier alongside their component tier.
- **D-008 (SSR + hydrate).** The SSR backend must emit hydrate-safe CSS — no runtime-only class names, no post-hydrate reflow. `data-vela-state` attributes serialize identically on server and client.
- **D-010 (cross-world compose, if adopted).** A component that exports both `reactive-view` and a continuity world declares its styling parts once; the parts are visible to both worlds without duplication.

## Cross-repo impact

- **wasm-cm:** no changes.
- **wasm-continuity:** no changes.
- **wit-js-bindgen:** if the IR ships as a WIT interface (recommended for the component contract), the styling IR compiler consumes the same bindings. No generator changes; the styling IR crate uses the existing WIT-to-Rust path.

## Non-goals worth restating

- No arbitrary CSS in the core IR. `transform`, `filter`, `grid-template-columns` — all extension-only.
- No JavaScript in the IR. If a value needs computation, the theme computes it, not the IR.
- No global !important escapes. Adapters and extensions are the only ways to reach past the resolver.
- No component-defined visual defaults. A component ships parts and role hints. It never ships CSS. If a component wants to look like anything without a theme, it renders as unstyled semantic HTML — which is the correct fallback.

## Open questions

1. **WIT-native or a custom syntax?** WIT is proven and has good tooling but doesn't naturally express the state-nested block syntax. Custom syntax means writing a parser + LSP. Recommendation: WIT for the component contract (parts + role hints), custom declarative syntax for the styling rules. Two files per style bundle.

2. **Where does the role catalog live?** A first-party spec repo or a decision-doc appendix? Recommendation: `docs/styling-ir/roles.md` starting out, with a "propose a role" process. Move to its own spec if it grows past a few hundred entries.

3. **Theme delivery: bundled or fetched?** Both need to work. Recommendation: bundled by default; theme runtime accepts a fetched URL for org-wide theming. Fetched themes must be JSON-schema-validated before applying.

4. **How much can the resolver do at compile time vs. runtime?** Static resolution when theme + context are known at build time; deferred when context is only runtime-known (media queries, user preferences). Recommendation: emit both — a static bundle for the common case + a small runtime resolver for the dynamic bits.

5. **Selector generality.** Parts only, or descendant selectors too? Recommendation: parts only in the core. Descendant-selector escape hatch under `extension web`. Keeps the model portable.

6. **Compile-time accessibility validation.** How aggressive? Contrast checks per (background, foreground) pair are cheap. Motion-sensitive interaction validation is harder. Recommendation: ship contrast + focus-ring checks in Phase 1; motion checks Phase 3.

7. **First adapter to ship.** Shoelace has the cleanest parts model and the most polished existing components — good proof-of-concept. Material Web is more widely deployed. Recommendation: Shoelace first (Phase 2), Material second (Phase 2+).

8. **Runtime theme swap without unmount.** Requires the CSS backend to emit `::part()` rules against custom-property tokens (not compiled values). This is a mild perf tradeoff (browsers re-cascade on custom-property change). Recommendation: accept the tradeoff; the alternative is per-theme bundles which explode with variants.

## Implementer directives

1. **Ship Phase 1 as one PR.** The MVP is a working `<vela-button>` under the IR + a light theme + form-workspace migration. Everything else is Phase 2+. Do not ship the full role catalog before Phase 1 lands — bake the pipeline against a small vocabulary first.
2. **The role catalog is a living document.** Adding a role is a doc-PR, not code. The compiler reads the catalog. This lets designers propose roles without touching the compiler.
3. **Adapters are separate packages.** Never bundle adapter code with the core. Every adapter lives at `packages/@vela/<library>/` with its own CI + versioning.
4. **Hydrate-safe output is non-negotiable in Phase 3.** If the SSR CSS bundle would cause even one style recomputation post-hydrate for the golden path, the phase is not done.
5. **Terminal backend before native backend.** Terminal is a good pressure test — if the abstraction survives ANSI + Unicode box-drawing, native toolkits are easy. If it doesn't survive terminal, the abstraction is CSS-in-disguise.
6. **No screenshot pixel-diffs in adapter tests.** Adapter conformance is "the theme's tokens reach every part," not "the pixels match." Adapters wrap third-party components — those components' rendering is not Vela's contract.

## Appendix: role catalog

The seed catalog lives at [`docs/styling-ir/roles.md`](./styling-ir/roles.md). Adopted formally by [D-011](./decisions.md#d-011); Phase 0 shipped it as 39 roles across 8 categories (surface, text/content, actions, status, borders, focus, selection, interactive scrim). Every row carries `id`, `intent` (≤10 words), `owner`, `reference-light-value`, and `contrast-target-role`.

Category coverage in the seed:

- **Surface** — `surface.application`, `surface.panel`, `surface.panel-alt`, `surface.overlay`, `surface.raised`, `surface.sunken`, `surface.inverse`
- **Text / content** — `text.primary`, `text.secondary`, `text.tertiary`, `text.disabled`, `text.inverse`, `text.on-accent`, `text.on-destructive`
- **Actions** — `action.primary`, `action.secondary`, `action.quiet`, `action.destructive`, `action.link`, `action.toggle`
- **Status** — `status.info`, `status.success`, `status.warning`, `status.error`, `status.neutral`
- **Borders** — `border.subtle`, `border.default`, `border.strong`, `border.focus`, `border.error`
- **Focus** — `focus.default`, `focus.strong`, `focus.inset`
- **Selection** — `selection.background`, `selection.text`, `selection.text-secondary`
- **Interactive scrim** — `scrim.overlay`, `scrim.modal`, `scrim.tooltip`

The roles-doc is the single source of truth. Adding a role is a docs-PR against that file; the process, required fields, and review criteria are documented in its "How to add a role" section.

---

*This document was a proposal; both gate (a) and (b) landed with Phase 0 (2026-08-05). The Phase 1 MVP shipped 2026-08-05 — see the Delivery-phases section for the shipped package list. See [D-011 follows-from](./decisions.md#d-011) for the "Phase 1 first delivery" note.*

## Phase 1 delivery notes

The Phase 1 implementation landed in this order (Conventional Commits):

1. `feat(styling-ir): Rust parser + AST for the IR grammar` — parser + AST + WCAG-conformant contrast; grammar-spec TBDs 1, 3, 4, 5, 6, 7, 9, 10 resolved.
2. `feat(styling-ir): compiler + validation` — role / part / axis validation, per-theme contrast, span-tagged errors.
3. `feat(styling-css): CSS backend` — deterministic ::part() emission with data-vela-state selectors + auto-generated transitions + focus-ring synthesis.
4. `feat(styling-runtime): JS runtime + backend selection` — two-<style>-elements-per-bundle shape that makes setTheme a single custom-property block rewrite.
5. `feat(theme): light + dark + high-contrast reference themes` — every token the light seed provides, present in all three; all shipped pairs pass their WCAG threshold under the compile-time validator.
6. `feat(components): @vela/components-core with vela-button` — the Phase 1 component set; hand-rolled `list-parts` contract mirroring what `#[vela::component]` will produce in Phase 2.
7. `refactor(form-workspace): migrate to <vela-button>` — the acceptance test consumer. Inline button CSS removed; theme picker added.
8. `test(styling): runtime theme swap spec` — Playwright coverage: colour change verified, form-field value survives, element identity survives.
9. `fix(styling): installCore explicitly activates its opts.theme` — small bug the browser suite exposed on first run.
10. `test(browser): wire Playwright screenshot snapshot infra` + `test(browser): pixel-diff form-workspace-styling spec` — replaced the bounding-box + computed-style fallback the initial `form-workspace-styling.spec.ts` shipped with (Playwright snapshot infra wasn't wired at Phase 1 landing) with real `toHaveScreenshot` compares against committed baselines under `tests/browser/screenshots/` for both the light theme and the runtime-swapped dark theme.

The paper compile's contrast numbers were approximations (e.g. "4.83:1" for white on #2563eb); the WCAG 2.1 implementation returns ~5.17:1 for the same pair. Both above the AA threshold — the pass verdict is unchanged. See `crates/wasmos-styling-ir/src/contrast.rs` for the reference implementation the compiler validates against.

Phase 2+ is unaffected by this delivery — the CSS backend is the only shipped backend, adapters aren't shipped, and the SSR emitter is untouched.

## Phase 2 delivery notes

Phase 2 kicks off with the third-party adapter path — first-party `<vela-*>` component set is still outstanding. Landed 2026-08-05:

1. `feat(shoelace-adapter): map Shoelace component parts onto Vela roles` — new `packages/shoelace/` (`@vela/shoelace`). Consumers call `installShoelaceAdapter({ bundles: [velaButtonBundle] })` after `installCore({ theme })`; every `<sl-*>` component on the page then resolves through the active Vela theme. Depth-first on `sl-button` (variant mapping `primary → primary`, `secondary → neutral`, `quiet → text`, `destructive → danger`; parts `base ← root`, `label ← label`, `prefix ← icon`, `spinner ← spinner`). Breadth-first minimum viable mapping on `sl-dialog`, `sl-input`, `sl-select`, `sl-checkbox` — obvious parts land, less-obvious parts (`form-control-*`, `listbox`, `expand-icon`, exported `close-button__base`, variant sub-parts like `control--checked`) documented as TODOs in the mapping table and omitted rather than mapped to invented roles. Peer dep on `@shoelace-style/shoelace ^2.0.0` — the adapter does not vendor Shoelace itself.
2. `feat(example): shoelace-parity example proving cross-vendor visual consistency` — new `examples/shoelace-parity/` on port 5196 (5195 was already taken by the pre-existing `jspi-sw-probe` example). Renders `<vela-button variant="primary">` next to `<sl-button variant="primary">` under the same theme, plus a destructive/danger pair and a theme picker.
3. `test(browser): shoelace-parity spec — same-theme both surfaces render consistently` — Playwright spec covering the primary + destructive/danger pairings and a live theme swap. Asserts computed `--vela-*` custom properties and computed `backgroundColor` / `color` on the surface-carrying part (`vela-button::part(root)` and `sl-button::part(base)`) match — the cross-vendor contract is that ROLES flow through both surfaces, not pixel-identical output (per Implementer directive 6).
4. `docs(styling-ir): mark Shoelace adapter shipped` — this note.

Adapter conformance is deliberately tokens-not-pixels: Shoelace's shipped stylesheet still owns the button's exact focus-ring geometry, letter-spacing, and padding rhythm; our contract is that the accent surface + on-accent content + focus colour resolve from the same theme tokens as `<vela-button>`. Visual parity was close on first try — the primary/destructive backgrounds and text colours land to the RGB, and the two buttons read as siblings in the paired example.

### Material Web adapter — Tier 2, shipped 2026-08-06

Second third-party adapter: `@vela/material` in `packages/material/`. Follows the same install shape as `@vela/shoelace` (`installMaterialAdapter({ bundles: [velaButtonBundle] })` after `installCore({ theme })`), plus a companion `installMaterialTokenAliases()` that does the primary reach.

**Tier 2 — Partial fit** (per [D-007](./decisions.md#d-007--framework-adapter-fit-tiers-clean--contested--shim)) because Material Web's public `part=""` surface is genuinely sparse: across the covered components (`md-*-button`, `md-dialog`, `md-outlined-text-field`, `md-outlined-select`, `md-checkbox`) only `focus-ring`, `ripple`, `elevation`, and `md-outlined-select`'s `field`/`menu` are `::part()`-reachable — none of the load-bearing surface atoms (button container, dialog container/headline, text-field container/outline, checkbox box/checkmark) expose parts. Material's shipped theming API is per-component custom properties (`--md-filled-button-container-color`, `--md-outlined-text-field-focus-outline-color`, ...) plus a system-level colour scheme (`--md-sys-color-primary`, `--md-sys-color-on-primary`, ...).

The adapter honours the split:
- **`installMaterialTokenAliases`** redirects every `--md-*` token the covered components read to `var(--vela-*)`. This is the WHOLE game for Material — a theme swap re-cascades every Material component in one step because the aliases are `:where(:root)` custom properties that inherit into every Shadow DOM.
- **`remapBundleForMaterial`** does the small `::part()` reach the parts surface actually supports (only `vela-select::part(root) → md-outlined-select::part(field)` today). Every other Vela part drops through with a documented `partsUnreachable` rationale in `MATERIAL_MAP` — no invented roles, no lies about what the adapter can theme.

`examples/material-parity/` on port 5197 puts a `<vela-button>` next to `<md-filled-button>` (and analogues) under the same active theme. `tests/browser/material-parity.spec.ts` asserts token flow across both surfaces — same theme, same `--md-sys-color-primary` = `var(--vela-color-accent)` computed values. Cross-vendor visual parity is looser than Shoelace's because Material's ripple + elevation shadows land through its own theming API, and neither reads exactly the same surface RGB as `<vela-button>` under every state — the honest assertion is "tokens flow", not "pixels match".

Adapter package count via `scripts/check-adapter-tiers.sh`: **8** (react, vue, svelte, angular, elena, htmx, shoelace, material).
