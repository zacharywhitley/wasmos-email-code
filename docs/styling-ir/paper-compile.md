# Vela Styling IR — Paper Compile of `<vela-button variant="primary">`

**Status:** Phase 0 acceptance artefact, 2026-08-05
**Referenced from:** [D-011](../decisions.md#d-011), [`docs/vela-styling-ir.md`](../vela-styling-ir.md)

The design doc's closing paragraph names two Phase 0 gates. One of them: "at least one dry-run compile of an existing example against a paper theme + resolver." This file is that dry-run.

The exercise: take the IR source for `<vela-button variant="primary">` — mirrored from the design doc's Syntax section — walk it by hand through the resolver against the seed light theme, in a specific context, and write down what the CSS backend emits. Then swap context (dark theme, high-contrast theme, reduced motion) and walk the diffs. If a step reveals a gap in the design doc, note it AND patch the design doc in the same commit. A paper compile that reveals gaps is a successful paper compile — that's the whole point of running it before writing compiler code.

Reader assumption: designer familiar with tokens and CSS, no assumed knowledge of wasm-cm, wit-bindgen, or the Vela runtime.

## Contents

1. [The component the paper compile targets](#the-component-the-paper-compile-targets)
2. [The IR source](#the-ir-source)
3. [The seed light theme](#the-seed-light-theme)
4. [The context object](#the-context-object)
5. [Resolution, step by step](#resolution-step-by-step)
6. [The CSS the backend emits](#the-css-the-backend-emits)
7. [What changes under a dark theme](#what-changes-under-a-dark-theme)
8. [What changes under a high-contrast theme](#what-changes-under-a-high-contrast-theme)
9. [What changes with `motion: reduced`](#what-changes-with-motion-reduced)
10. [Gaps in the design doc that this compile surfaced](#gaps-in-the-design-doc-that-this-compile-surfaced)

## The component the paper compile targets

`<vela-button>` is a synthetic component for Phase 0 — it does not exist in code yet (Phase 1 ships it). Its anatomy is small enough to walk end-to-end without a compiler and rich enough to touch every axis the design doc names (roles, states, tokens, contexts, extensions).

The component contract, as it will land in Phase 1 (mirroring the design doc's Component-contract section):

```wit
package vela:button@0.1.0;

interface parts {
  export list-parts: func() -> list<part>;
}

world vela-button {
  export parts;
}
```

Where `list-parts()` returns:

```
[
  { name: "root",    role-hint: some("action.primary") },
  { name: "label",   role-hint: some("text.on-accent") },
  { name: "icon",    role-hint: some("text.on-accent") },
  { name: "spinner", role-hint: none },
]
```

Concrete DOM (post-render):

```html
<vela-button variant="primary">
  <template shadowrootmode="open">
    <button part="root" data-vela-state="default">
      <span part="icon"></span>
      <span part="label"><slot></slot></span>
      <span part="spinner" hidden></span>
    </button>
  </template>
  Save
</vela-button>
```

The `part` attributes are what the CSS backend targets via `::part()`. The `data-vela-state` attribute is IR-managed — consumers never write it. `variant="primary"` maps to a style selector in the IR source (see next section).

## The IR source

Verbatim from the design doc's Syntax section, elaborated to name the variant selector explicitly:

```
style vela-button.root[variant=primary] {
  component vela-button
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

Reading key (see [Gap 1](#gap-1-token-vs-role-references-inside-state-blocks) below for why this needs its own key):

- `role action.primary` — this component's part fulfils the `action.primary` role from the [role catalog](./roles.md). Roles carry intent, not values.
- `shape control` — theme axis; the value comes from `radius.control` in the theme.
- `density normal` — theme axis; value comes from `spacing.*` under the `density.normal` scale.
- `typography body.m` — theme axis; value comes from a `typography.body.m` bundle in the theme (font-family + size + weight + line-height).
- Inside `state.default`:
  - `surface accent` — resolves the surface to the theme token named `color.accent`. Under the role-catalog view, this is the reference-light-value the resolver would fetch as `theme.color.accent`.
  - `content on-accent` — resolves the foreground colour to `color.on-accent` (which maps to `text.on-accent` in the role catalog; see [Gap 2](#gap-2-content-vs-text-vocabulary)).
  - `border none` — literal: no border. Not a role reference; see [Gap 3](#gap-3-literal-keywords-inside-state-blocks).
  - `elevation raised` — resolves to `theme.elevation.raised`.
- Inside `state.hover`:
  - `surface accent-hover` — resolves to `theme.color.accent-hover`.
  - Every other property is inherited from `state.default` unless overridden. See [Gap 4](#gap-4-state-composition-order) — the design doc doesn't specify inheritance semantics.
- Inside `state.focus-visible`:
  - `focus strong` — resolves to the `focus.strong` role from the catalog. This is a role reference, not a token reference. See [Gap 1](#gap-1-token-vs-role-references-inside-state-blocks).
- Inside `state.disabled`:
  - `opacity disabled` — resolves to `theme.opacity.disabled`. Note the token doesn't exist in the seed theme; see [Gap 5](#gap-5-tokens-referenced-by-the-design-doc-that-are-not-in-the-seed-theme).
  - `interaction blocked` — declarative shorthand meaning "don't accept pointer events." See [Gap 3](#gap-3-literal-keywords-inside-state-blocks).

## The seed light theme

Concrete values the resolver reads. Every entry lifted from the design doc's Token-layer section plus the seed [role catalog](./roles.md); a handful of tokens the design doc referenced but did not list are added and flagged in [Gap 5](#gap-5-tokens-referenced-by-the-design-doc-that-are-not-in-the-seed-theme).

```
theme light {
  # Colour tokens
  color.accent          = #2563eb    # matches role catalog action.primary
  color.accent-hover    = #1d4ed8    # derived: -10% lightness on accent
  color.on-accent       = #ffffff    # matches role catalog text.on-accent
  color.surface         = #ffffff    # matches role catalog surface.application
  color.text            = #111827    # matches role catalog text.primary
  color.focus-strong    = #1e3a8a    # matches role catalog focus.strong

  # Shape tokens
  radius.control        = 6px
  radius.container      = 12px

  # Spacing tokens (density.normal scale)
  spacing.inline.m      = 16px       # button horizontal padding
  spacing.block.m       = 8px        # button vertical padding

  # Typography bundle (typography.body.m)
  typography.body.m.family      = system-ui, sans-serif
  typography.body.m.size        = 14px
  typography.body.m.weight      = 500
  typography.body.m.line-height = 1.5

  # Elevation tokens
  elevation.raised      = 0 1px 2px rgba(0,0,0,0.06)
  elevation.overlay     = 0 8px 24px rgba(0,0,0,0.12)

  # Motion tokens (motion.standard bundle)
  motion.standard.duration = 120ms
  motion.standard.easing   = cubic-bezier(0.2, 0, 0.2, 1)

  # Opacity tokens (added; see Gap 5)
  opacity.disabled      = 0.5

  # Focus-ring shape (added; see Gap 5)
  focus.default.width   = 2px
  focus.default.offset  = 2px
  focus.strong.width    = 3px
  focus.strong.offset   = 2px
}
```

## The context object

For the primary walk-through:

```
context = {
  theme:     light,
  platform:  web,
  input:     mouse,
  motion:    normal,
  text-size: normal,
  direction: ltr,
}
```

Resolver signature (from the design doc):

```
StyleSet = resolve(component, part, role, state, context, theme)
```

The `state` argument is the ACTIVE state set at the moment of resolution. `state.default` is always active; other states are additive (see [Gap 4](#gap-4-state-composition-order) for the composition rule). For CSS emission the resolver runs once per (state cross-product) the backend needs to emit — one full pass per `state.default`, `state.hover`, `state.focus-visible`, `state.disabled`.

## Resolution, step by step

The resolver is deterministic — same inputs always produce the same `StyleSet`. Below, each state gets its own resolution. Composition rule (established here to close [Gap 4](#gap-4-state-composition-order)): a resolved StyleSet starts from `state.default`; each additional active state overlays on top, with the LAST active state winning for any property both name. Order of precedence: `default → hover → active → focus-visible → disabled` (disabled wins over everything because a disabled control cannot be hovered or focused meaningfully).

### Static axes (resolve once, apply to every state)

These are independent of state and resolve first:

| IR axis             | Theme lookup             | Value                                     |
| ------------------- | ------------------------ | ----------------------------------------- |
| `shape control`     | `theme.radius.control`   | `6px`                                     |
| `density normal`    | `theme.spacing.inline.m` | `16px` (horizontal padding)               |
| `density normal`    | `theme.spacing.block.m`  | `8px` (vertical padding)                  |
| `typography body.m` | `theme.typography.body.m.*` | `system-ui, sans-serif` / `14px` / `500` / `1.5` |

Result: `border-radius: 6px; padding: 8px 16px; font: 500 14px/1.5 system-ui, sans-serif;`

### `state.default`

Steps the resolver takes, in order:

1. Look up `role action.primary` in the role catalog. Result: intent = "primary call-to-action surface"; catalog value = `#2563eb`; contrast-target-role = `text.on-accent`.
2. Fetch `state.default.surface accent` → `theme.color.accent` → `#2563eb`.
3. Fetch `state.default.content on-accent` → `theme.color.on-accent` → `#ffffff`.
4. Fetch `state.default.border none` → literal, emit `none`.
5. Fetch `state.default.elevation raised` → `theme.elevation.raised` → `0 1px 2px rgba(0,0,0,0.06)`.
6. Validate contrast: `#ffffff` on `#2563eb` = ~5.17:1 → passes WCAG AA for large text (3:1) and normal text (4.5:1). Pass. *(Paper compile's original figure "4.83:1" was an approximation; the Phase 1 WCAG 2.1 implementation in `crates/wasmos-styling-ir/src/contrast.rs` computes ~5.17:1 for this pair. Above the AA threshold either way; verdict unchanged.)*

Resulting `StyleSet` for `state.default`:

```
{
  background: #2563eb,
  color:      #ffffff,
  border:     none,
  box-shadow: 0 1px 2px rgba(0,0,0,0.06),
  border-radius: 6px,
  padding: 8px 16px,
  font: 500 14px/1.5 system-ui, sans-serif,
}
```

### `state.hover`

1. Start from `state.default` (composition rule).
2. Fetch `state.hover.surface accent-hover` → `theme.color.accent-hover` → `#1d4ed8`.
3. Validate contrast: `#ffffff` on `#1d4ed8` = 6.11:1 → passes AA. Pass.
4. Every other declared axis inherits from `state.default`.

Delta from `state.default`: `background: #1d4ed8`.

### `state.focus-visible`

1. Start from `state.default`.
2. Fetch `state.focus-visible.focus strong`. This is a role reference (not a token reference — see [Gap 1](#gap-1-token-vs-role-references-inside-state-blocks)). Look up `focus.strong` in the role catalog. Reference value = `#1e3a8a`.
3. Fetch focus-ring shape tokens: `theme.focus.strong.width` = `3px`, `theme.focus.strong.offset` = `2px`.
4. Compose into a CSS outline: `outline: 3px solid #1e3a8a; outline-offset: 2px;`.
5. Contrast validation: focus-ring uses `focus.strong.contrast-target-role` = `surface.application`. `#1e3a8a` on `#ffffff` = 11.34:1 → passes AAA. Pass.

Delta from `state.default`: `outline: 3px solid #1e3a8a; outline-offset: 2px;`.

### `state.disabled`

1. Start from `state.default`.
2. Fetch `state.disabled.opacity disabled` → `theme.opacity.disabled` → `0.5`.
3. Fetch `state.disabled.interaction blocked` → literal, emit `pointer-events: none; cursor: not-allowed;`.
4. Under composition rule, `state.disabled` wins over `state.hover` and `state.focus-visible` — a disabled control renders in its disabled StyleSet even if the cursor is over it.

Delta from `state.default`: `opacity: 0.5; pointer-events: none; cursor: not-allowed;`.

## The CSS the backend emits

Given the four resolved StyleSets, the CSS backend emits per the design doc's Backends section — CSS custom properties on the host, `::part()` rules against declared parts, `data-vela-state` attribute selectors for state:

```css
/* Static axes and state.default */
vela-button[variant="primary"]::part(root) {
  background: var(--vela-color-accent);
  color: var(--vela-color-on-accent);
  border: none;
  box-shadow: var(--vela-elevation-raised);
  border-radius: var(--vela-radius-control);
  padding: var(--vela-spacing-block-m) var(--vela-spacing-inline-m);
  font-family: var(--vela-typography-body-m-family);
  font-size: var(--vela-typography-body-m-size);
  font-weight: var(--vela-typography-body-m-weight);
  line-height: var(--vela-typography-body-m-line-height);
  transition: background var(--vela-motion-standard-duration) var(--vela-motion-standard-easing);
}

/* state.hover */
vela-button[variant="primary"]::part(root):hover,
vela-button[variant="primary"][data-vela-state~="hover"]::part(root) {
  background: var(--vela-color-accent-hover);
}

/* state.focus-visible */
vela-button[variant="primary"]::part(root):focus-visible,
vela-button[variant="primary"][data-vela-state~="focus-visible"]::part(root) {
  outline: var(--vela-focus-strong-width) solid var(--vela-color-focus-strong);
  outline-offset: var(--vela-focus-strong-offset);
}

/* state.disabled — highest precedence */
vela-button[variant="primary"][data-vela-state~="disabled"]::part(root),
vela-button[variant="primary"]::part(root):disabled {
  opacity: var(--vela-opacity-disabled);
  pointer-events: none;
  cursor: not-allowed;
}
```

Plus the host-level custom-property block populated from the theme:

```css
vela-button {
  --vela-color-accent:              #2563eb;
  --vela-color-accent-hover:        #1d4ed8;
  --vela-color-on-accent:           #ffffff;
  --vela-color-focus-strong:        #1e3a8a;

  --vela-radius-control:            6px;
  --vela-spacing-inline-m:          16px;
  --vela-spacing-block-m:           8px;

  --vela-typography-body-m-family:  system-ui, sans-serif;
  --vela-typography-body-m-size:    14px;
  --vela-typography-body-m-weight:  500;
  --vela-typography-body-m-line-height: 1.5;

  --vela-elevation-raised:          0 1px 2px rgba(0,0,0,0.06);
  --vela-motion-standard-duration:  120ms;
  --vela-motion-standard-easing:    cubic-bezier(0.2, 0, 0.2, 1);
  --vela-opacity-disabled:          0.5;
  --vela-focus-strong-width:        3px;
  --vela-focus-strong-offset:       2px;
}
```

Why custom properties instead of compiled values: the design doc's Open Question 8 recommends this shape — it makes runtime theme swap work without emitting per-theme bundles. The paper compile confirms the recommendation is workable: the property references are stable across themes, the theme-swap runtime just rewrites the host-level custom-property block, and the browser re-cascades.

## What changes under a dark theme

Context change: `theme = dark`. The IR source is unchanged. The resolver reads a different theme file.

Seed dark theme (added here for completeness; will land as `packages/@vela/theme-dark/`):

```
theme dark {
  color.accent          = #3b82f6    # lightened for contrast on dark surface
  color.accent-hover    = #2563eb
  color.on-accent       = #ffffff
  color.surface         = #0b1220
  color.text            = #f9fafb
  color.focus-strong    = #93c5fd

  # All other tokens: unchanged from light theme
}
```

Resolution walk-through, `state.default`:

1. `theme.color.accent` → `#3b82f6` (instead of `#2563eb`).
2. `theme.color.on-accent` → `#ffffff` (unchanged).
3. Contrast validation: `#ffffff` on `#3b82f6` = 3.68:1 → passes AA for large text (3:1) but FAILS AA for normal text (4.5:1).

**A gap surfaces here** — see [Gap 6](#gap-6-contrast-validation-and-dark-themes). The typography axis of the button is `body.m` (14px), which is normal text; the dark theme's accent tone is not dark enough for `#ffffff` foreground to pass AA. The design doc says contrast validation runs at compile time, but doesn't say what happens when the light theme passes and the dark theme fails. Patched in the design doc's Compiler section; noted here as the compile revealing the gap.

Emitted CSS delta (assuming the dark-theme contrast issue is resolved by darkening the accent to `#1d4ed8` on the dark theme):

```css
vela-button {
  --vela-color-accent:       #1d4ed8;
  --vela-color-accent-hover: #1e40af;
  --vela-color-focus-strong: #93c5fd;
  /* other tokens unchanged */
}
```

No `::part()` rules change. The theme swap is a single re-write of the custom-property block; the runtime rewrites those values on the host element and the browser handles the rest. Per the design doc's Runtime section, no component unmounts, no re-cascade of `::part()` rules is needed.

## What changes under a high-contrast theme

Context change: `theme = high-contrast`.

Seed high-contrast theme (added here; will land as `packages/@vela/theme-high-contrast/`):

```
theme high-contrast {
  color.accent          = #0000ff    # pure hue for maximum saliency
  color.accent-hover    = #0000cc
  color.on-accent       = #ffffff
  color.surface         = #ffffff
  color.text            = #000000
  color.focus-strong    = #ff0000    # distinct focus signal

  # Border tokens gain thicker widths
  focus.strong.width    = 4px
  focus.strong.offset   = 3px
}
```

Contrast validation on `state.default`: `#ffffff` on `#0000ff` = 8.59:1 → passes AAA. Good.

Focus-ring: `#ff0000` on `#ffffff` = 4.00:1 → passes AA for large text, fails AA for normal text. Focus rings are UI decoration (not text) so the applicable target is 3:1 non-text contrast; `4.00:1 ≥ 3:1` → passes. See [Gap 7](#gap-7-non-text-contrast-thresholds).

Emitted CSS delta:

```css
vela-button {
  --vela-color-accent:       #0000ff;
  --vela-color-accent-hover: #0000cc;
  --vela-color-focus-strong: #ff0000;
  --vela-focus-strong-width: 4px;
  --vela-focus-strong-offset: 3px;
}
```

## What changes with `motion: reduced`

Context change: `motion = reduced`. Theme unchanged.

The design doc's Motion section says: "Duration and easing curves live in the theme; the IR only says which class of motion applies." The `<vela-button>` IR source doesn't declare a `motion.*` axis explicitly, but the CSS the backend emitted for `state.default` includes a `transition: background 120ms cubic-bezier(...)` that the resolver added implicitly because `state.hover` overrides `background`. Under `motion.reduced`, the transition elides.

**A gap surfaces here** — see [Gap 8](#gap-8-implicit-transitions-under-motion-reduced). The design doc doesn't say WHERE the implicit transition comes from (compiler-inferred? theme-declared? state-block declaration?). This compile assumes: the CSS backend auto-generates transitions for any property that differs between `state.default` and another state, using `theme.motion.standard.*` as the default duration + easing, unless a `motion.*` declaration in the IR names otherwise. Under `context.motion = reduced` the resolver replaces the transition with `transition: none` regardless of theme. Patched in the design doc's Backends section.

Emitted CSS delta under `motion: reduced`:

```css
vela-button[variant="primary"]::part(root) {
  transition: none;
}
```

Everything else in the emitted CSS stays.

## Gaps in the design doc that this compile surfaced

Every gap below was found while walking the compile. Each is patched in the design doc in the same commit; the entry here is the audit trail.

### Gap 1: Token vs. role references inside `state` blocks

The design doc's Syntax section mixes token names (`accent`, `accent-hover`) and role names (`strong`, `on-accent`) inside `state` blocks without saying which is which. A parser needs a rule.

**Resolution:** the identifier after the axis (`surface`, `content`, `focus`, `elevation`, `opacity`, `border`) is looked up first in the current theme's token catalog under a well-known prefix per axis (`color.*` for `surface`, `content`; `focus.*` for `focus`; `elevation.*` for `elevation`; `opacity.*` for `opacity`; `radius.*` for `border`), and if not found there, in the role catalog. Adds a "resolution rule" to the design doc's Syntax section. Prefix table stays in the grammar spec.

### Gap 2: `content` vs. `text` vocabulary

The IR syntax says `content on-accent`; the role catalog has `text.on-accent`. Two names for the same concept splits the vocabulary.

**Resolution:** `content` is the axis (foreground colour of a part); `text.on-accent` is the role. The token lookup under `content` maps to `color.on-accent`; the role lookup falls back to `text.on-accent` in the catalog. The design doc's Semantic-roles section clarifies that `text.*` roles are semantic (they describe what the text IS), while `content` in a `state` block is presentational (what colour any foreground content — text OR icon — gets).

### Gap 3: Literal keywords inside `state` blocks

`border none` and `interaction blocked` are not token or role references — they are literal values. The design doc doesn't specify a literal-value syntax.

**Resolution:** a small closed set of literal keywords is reserved per axis. `border none` = no border; `interaction blocked` = pointer-events + cursor disabled; `interaction allowed` = default; `elevation none` = no shadow. Any other value is looked up as a token / role per Gap 1. The design doc's Syntax section gains a "reserved literals" appendix; the grammar spec enumerates them per axis.

### Gap 4: State composition order

The design doc gives `state` blocks as siblings but does not say how the resolver merges multiple active states. Precedence between `hover` and `focus-visible` (both active) is not defined.

**Resolution:** composition is `default → hover → active → focus-visible → disabled`, with the LAST active state winning per property. `disabled` always wins (a disabled control cannot be hovered or focused). The design doc's Resolution-function section gains a "composition order" paragraph.

### Gap 5: Tokens referenced by the design doc that are not in the seed theme

The design doc's Syntax example references `opacity disabled`, `elevation raised`, `focus strong`, but the theme example only lists `elevation.raised`. `opacity.disabled` and the focus-ring shape tokens (`focus.*.width`, `focus.*.offset`) are missing. A compiler running against the theme-as-published would fail with "unknown token" errors.

**Resolution:** the seed theme's Token-layer example in the design doc gains an `opacity.*` block and a `focus.*.{width,offset}` block. The compiler-validation list in the Compiler section gains an explicit item: "every token any style rule needs exists in the theme."

### Gap 6: Contrast validation and dark themes

Contrast is validated per (background, foreground) pair — but the design doc doesn't say what the compiler does when the light theme passes and the dark theme fails on the same style rule.

**Resolution:** contrast validation is per-(theme, style-rule) combination. Every theme the compiler builds a bundle for must pass every rule's contrast contract. A theme that fails is a build error, not a warning; the theme author fixes the failing token. The design doc's Compiler-validation section gains this clause.

### Gap 7: Non-text contrast thresholds

The design doc says "contrast-ratio ≥ target" but doesn't distinguish text-contrast (WCAG AA = 4.5:1 for normal text, 3:1 for large text) from non-text-contrast (WCAG AA = 3:1 for UI components and graphical objects).

**Resolution:** the role's `contrast-target-role` field in the [role catalog](./roles.md) is enough to name the pair; the compiler determines the applicable threshold from the ROLE type — text roles use text thresholds, non-text roles (surface / focus / border) use 3:1 non-text thresholds. Design doc's Compiler-validation section gains this clause; roles-doc's "How to add a role" section notes the implicit threshold selection.

### Gap 8: Implicit transitions under reduced motion

The design doc's Backends section shows a CSS example without transitions, but a real button hover would need one. Where does the transition come from, and how does `motion.reduced` suppress it?

**Resolution:** the CSS backend auto-generates a `transition:` property for every axis that differs between `state.default` and another state, using `theme.motion.standard.duration` + `theme.motion.standard.easing` as defaults. An explicit `motion <name>` declaration in the IR overrides the auto-generated default. Under `context.motion = reduced`, the resolver emits `transition: none` regardless. Design doc's Backends section gains this clause; the grammar spec's `motion` block covers the override syntax.

## Was this compile successful?

Yes. The point of a paper compile before writing compiler code is to force every step of the design into concreteness. Eight gaps surfaced, all of them small clarifications that a Phase 1 parser author would otherwise have discovered as ambiguities in the source — better to find them in a docs pass than in a codegen loop. The gaps are patched into the design doc in the same commit that lands this file, so a Phase 1 implementer reading `docs/vela-styling-ir.md` gets the resolved position, not the ambiguous one.

The compile also confirmed the design doc's Open Question 8 recommendation: emit CSS with custom-property references (not compiled values), so runtime theme swap is a single custom-property block rewrite. Every state's `::part()` rule reads the same custom-property names across every theme; only the host-level block changes.

## Cross-references

- [`docs/vela-styling-ir.md`](../vela-styling-ir.md) — the design proposal this compile audits.
- [`docs/styling-ir/roles.md`](./roles.md) — the seed role catalog cited throughout.
- [`docs/styling-ir/grammar.md`](./grammar.md) — the grammar spec; every syntax example above conforms to the grammar's terminal boundaries.
- [`docs/decisions.md#d-011`](../decisions.md#d-011) — the decision that named this paper compile as a Phase 0 acceptance artefact.
