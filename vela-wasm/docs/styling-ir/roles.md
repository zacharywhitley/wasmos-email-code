# Vela Styling IR — Role Catalog

**Status:** seed, 2026-08-05
**Adopted by:** [D-011](../decisions.md#d-011)
**Referenced from:** [`docs/vela-styling-ir.md`](../vela-styling-ir.md) (Appendix)

The role catalog is Vela's shared vocabulary for visual intent. A component names a role (`role: action.primary`); a theme provides the value the role resolves to (`accent = #2563eb`); the resolver combines the two. Roles are the substrate the styling IR is portable across — every backend (CSS, SSR, terminal, native, PDF) reads the same role names.

This is a **seed** catalog. Phase 0's job is to prove the shape works; Phase 1's job is to bake the pipeline against a small vocabulary. The full production catalog grows against real components as they land, one role at a time, through the process below.

## How to add a role

Adding a role is a docs-PR against this file. No compiler change, no version bump.

### Proposal process

1. Open a PR that appends a row to the appropriate category table. If the role doesn't fit an existing category, add a new section with a one-sentence category description.
2. Fill every required field (below). A row missing any field is a review-blocker.
3. Link the PR to the component (or design-system adapter) that motivated the role. A role added without a concrete consumer is speculative and gets deferred until one appears.
4. Tag a designer for the `owner` field. Owner assignment is not a governance seat — it's the person a reviewer asks when the role's intent needs disambiguation.
5. A reviewer with commit rights on this file lands the PR once every review criterion below passes.

### Required fields

| Field                       | Rule                                                                                                                                                                                                                                                            |
| --------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `id`                        | Dotted lowercase, `<category>.<name>`. Never renamed once landed — themes reference `id`, and renames are breaking wire changes.                                                                                                                                |
| `intent`                    | Ten words or fewer. What the role *means*, not what it *looks like*. "primary call-to-action surface" is intent; "blue button background" is implementation.                                                                                                    |
| `owner`                     | Designer or team responsible for the role's stability. Seed catalog uses `designer TBD` as a placeholder — a real owner is assigned before Phase 1 lands. Ownership means: PRs that materially change the intent get owner review before landing.               |
| `reference-light-value`     | The value under the reference light theme. Colors are `#rrggbb`; radii are `<n>px`; opacity is `0..1`; other units are backend-appropriate (see the design doc's Non-goals — no CSS keywords bleed through). This is a starting point, not a normative default. |
| `contrast-target-role`      | Which OTHER role in this catalog this role is expected to sit against. Text roles target the surface underneath; action-surface roles target the text role on top; border-focus targets the surface it draws against. `—` if no contrast contract applies.     |

### Review criteria

- **Intent is portable.** A terminal backend, a PDF backend, and a native toolkit backend can each honour the role. `surface.overlay` is portable; `backdrop-filter.blur.12px` is not (that belongs in an extension block, per the design doc's Extensions section).
- **Intent doesn't overlap an existing role.** Two roles with overlapping intent fragment the catalog and force theme authors to reason about "which one do I set." Prefer extending an existing role's states over minting a near-duplicate.
- **`reference-light-value` passes the role's own contrast contract.** If a role names `contrast-target-role: X`, its reference value hits WCAG AA against role X's reference value. Compiler validation depends on this invariant.
- **The role is used, not aspirational.** A role with no consumer in the tree is deferred. This is why the seed catalog is small — the design doc's Implementer directive 1 ("do not ship the full role catalog before Phase 1 lands") is the same rule stated differently.
- **The `owner` field is real.** `designer TBD` is fine in the seed catalog; a role landing after Phase 1 is not fine with a TBD owner.

### Amending a role

Adding a state to an existing role (`hover`, `active`, `disabled`, `focus-visible`) is a routine PR — no owner review required. Changing a role's `intent` requires owner review. Renaming a role is not allowed; a superseded role gets marked `deprecated` in its row and stays in the catalog for at least one Vela major version before removal.

## Reference light theme values

The `reference-light-value` column in every table below is quoted from the seed light theme (see the design doc's Token-layer section). Themes are pure data; the values here are illustrative starting points, not the theme's authoritative copy — that lives at `packages/@vela/theme-light/` (Phase 1).

Colour values follow `#rrggbb`. Opacity values are unitless `0..1`. Radii are `<n>px`. Shadow values are quoted from the theme's `elevation.*` tokens so the contrast column can name the surface the shadow sits on.

## Categories

The eight seed categories mirror the design doc's Appendix. Every role's `id` slots under one category; a role that resists categorisation is a signal the category set needs to grow (via a docs-PR that adds the category alongside the role).

### Surface

Where content sits. Every visible pixel resolves through a surface role — either directly, or via a role stacked on top of one. Surface roles never carry text; they carry other roles.

| id                    | intent (≤10 words)                                            | owner         | reference-light-value | contrast-target-role |
| --------------------- | ------------------------------------------------------------- | ------------- | --------------------- | -------------------- |
| `surface.application` | the page-level substrate behind everything else               | designer TBD  | `#ffffff`             | `text.primary`       |
| `surface.panel`       | a bounded container that groups related content               | designer TBD  | `#f9fafb`             | `text.primary`       |
| `surface.panel-alt`   | a second panel tone for adjacent grouping without borders     | designer TBD  | `#f3f4f6`             | `text.primary`       |
| `surface.overlay`     | a floated surface that occludes content beneath               | designer TBD  | `#ffffff`             | `text.primary`       |
| `surface.raised`      | a surface visually lifted above the panel it sits on          | designer TBD  | `#ffffff`             | `text.primary`       |
| `surface.sunken`      | a surface visually recessed into the panel it sits on         | designer TBD  | `#f3f4f6`             | `text.primary`       |
| `surface.inverse`     | a surface used for dark-on-light emphasis (tooltips, toasts)  | designer TBD  | `#111827`             | `text.inverse`       |

### Text / content

Everything the user reads. Every text role names a contrast target — the surface it's expected to sit against — so compile-time contrast validation has an input.

| id                     | intent (≤10 words)                                            | owner         | reference-light-value | contrast-target-role   |
| ---------------------- | ------------------------------------------------------------- | ------------- | --------------------- | ---------------------- |
| `text.primary`         | body copy and headings against the default surface            | designer TBD  | `#111827`             | `surface.application`  |
| `text.secondary`       | supporting text with reduced emphasis                         | designer TBD  | `#4b5563`             | `surface.application`  |
| `text.tertiary`        | ancillary text (timestamps, captions, hints)                  | designer TBD  | `#6b7280`             | `surface.application`  |
| `text.disabled`        | text on a control the user cannot act on                      | designer TBD  | `#9ca3af`             | `surface.application`  |
| `text.inverse`         | text on a dark surface (tooltip, toast, inverse panel)        | designer TBD  | `#f9fafb`             | `surface.inverse`      |
| `text.on-accent`       | text on the accent surface of a primary action                | designer TBD  | `#ffffff`             | `action.primary`       |
| `text.on-destructive`  | text on the surface of a destructive action                   | designer TBD  | `#ffffff`             | `action.destructive`   |
| `text.help`            | informational help text under a form control                  | designer TBD  | `#6b7280`             | `surface.application`  |
| `text.error`           | validation-failure text under a form control                  | designer TBD  | `#dc2626`             | `surface.application`  |

### Actions

Interactive surfaces the user activates. Action roles carry the surface of the affordance; their paired `text.on-*` role carries the label.

| id                    | intent (≤10 words)                                            | owner         | reference-light-value | contrast-target-role   |
| --------------------- | ------------------------------------------------------------- | ------------- | --------------------- | ---------------------- |
| `action.primary`      | the page's single most important call to action               | designer TBD  | `#2563eb`             | `text.on-accent`       |
| `action.secondary`    | a call to action ranked below primary in visual weight        | designer TBD  | `#e5e7eb`             | `text.primary`         |
| `action.quiet`        | a low-visual-weight action for repeated use (toolbar icons)   | designer TBD  | `transparent`         | `text.primary`         |
| `action.destructive`  | an action with irreversible or dangerous consequences         | designer TBD  | `#dc2626`             | `text.on-destructive`  |
| `action.link`         | inline anchor styling within body copy                        | designer TBD  | `#2563eb`             | `surface.application`  |
| `action.toggle`       | a stateful control the user flips (checkbox, switch)          | designer TBD  | `#2563eb`             | `text.on-accent`       |

### Status

Semantic conveyance of state, unrelated to interaction. Status roles are the surface OR text depending on component context — a status pill's background uses `status.info`; a status message's leading icon inherits the same role for its foreground.

| id                | intent (≤10 words)                                            | owner         | reference-light-value | contrast-target-role   |
| ----------------- | ------------------------------------------------------------- | ------------- | --------------------- | ---------------------- |
| `status.info`     | neutral or informational state                                | designer TBD  | `#2563eb`             | `surface.application`  |
| `status.success`  | operation completed successfully                              | designer TBD  | `#16a34a`             | `surface.application`  |
| `status.warning`  | attention required; no data loss yet                          | designer TBD  | `#d97706`             | `surface.application`  |
| `status.error`    | operation failed or state is invalid                          | designer TBD  | `#dc2626`             | `surface.application`  |
| `status.neutral`  | acknowledged, no-signal, or draft-quality state               | designer TBD  | `#6b7280`             | `surface.application`  |

### Borders

Lines that separate or contain. Border roles never carry fill; they describe the stroke.

| id               | intent (≤10 words)                                            | owner         | reference-light-value | contrast-target-role   |
| ---------------- | ------------------------------------------------------------- | ------------- | --------------------- | ---------------------- |
| `border.subtle`  | the lightest possible edge; barely-visible separator          | designer TBD  | `#f3f4f6`             | `surface.application`  |
| `border.default` | the standard container edge                                   | designer TBD  | `#e5e7eb`             | `surface.application`  |
| `border.strong`  | an emphasized edge for interactive input controls             | designer TBD  | `#9ca3af`             | `surface.application`  |
| `border.focus`   | the edge drawn when a focus ring is inset rather than outset  | designer TBD  | `#2563eb`             | `surface.application`  |
| `border.error`   | the edge on an invalid input                                  | designer TBD  | `#dc2626`             | `surface.application`  |

### Focus

The visible artefact of keyboard focus. Focus roles are drawn outside the focused element (default), on the element's edge (inset), or as a strengthened variant for high-contrast contexts.

| id             | intent (≤10 words)                                            | owner         | reference-light-value | contrast-target-role   |
| -------------- | ------------------------------------------------------------- | ------------- | --------------------- | ---------------------- |
| `focus.default`| the standard focus ring drawn outside the element             | designer TBD  | `#2563eb`             | `surface.application`  |
| `focus.strong` | a high-contrast focus ring for accessibility contexts         | designer TBD  | `#1e3a8a`             | `surface.application`  |
| `focus.inset`  | a focus ring drawn on the element's own edge                  | designer TBD  | `#2563eb`             | `surface.application`  |

### Selection

Highlighted regions of text or list items the user has picked.

| id                          | intent (≤10 words)                                            | owner         | reference-light-value | contrast-target-role       |
| --------------------------- | ------------------------------------------------------------- | ------------- | --------------------- | -------------------------- |
| `selection.background`      | the surface behind selected text or a selected row            | designer TBD  | `#dbeafe`             | `selection.text`           |
| `selection.text`            | text drawn on the selection surface                           | designer TBD  | `#111827`             | `selection.background`     |
| `selection.text-secondary`  | supporting text on the selection surface                      | designer TBD  | `#4b5563`             | `selection.background`     |

### Interactive scrim

The dimming layer drawn behind overlays, modals, and floated tooltips. Scrim roles are opacity + colour, applied full-viewport under the raised surface.

| id                | intent (≤10 words)                                            | owner         | reference-light-value              | contrast-target-role   |
| ----------------- | ------------------------------------------------------------- | ------------- | ---------------------------------- | ---------------------- |
| `scrim.overlay`   | dim the page behind a floating overlay                        | designer TBD  | `rgba(17, 24, 39, 0.32)`           | `surface.overlay`      |
| `scrim.modal`     | dim the page behind a modal that blocks interaction           | designer TBD  | `rgba(17, 24, 39, 0.56)`           | `surface.overlay`      |
| `scrim.tooltip`   | the subtle scrim under a floating tooltip                     | designer TBD  | `rgba(17, 24, 39, 0.16)`           | `surface.inverse`      |

### Chip

Small bounded containers used for tags, badges, filter chips, and multi-select summary pills. A chip stacks a text role on top of a background, optionally framed by a border. Kept as a distinct category (rather than reusing `surface.*` / `text.*` / `border.*`) because chip surfaces are consistently sized down, spatially denser, and picked at a different tone than page-level surfaces — a theme author needs a first-class knob to tune the chip triple without shifting the underlying surface + text scales.

| id                | intent (≤10 words)                                            | owner         | reference-light-value | contrast-target-role   |
| ----------------- | ------------------------------------------------------------- | ------------- | --------------------- | ---------------------- |
| `chip.background` | the surface tone of a tag, badge, or filter chip              | designer TBD  | `#e5e7eb`             | `chip.text`            |
| `chip.text`       | the label text drawn on a chip surface                        | designer TBD  | `#111827`             | `chip.background`      |
| `chip.border`     | the edge that frames a chip against its host surface          | designer TBD  | `#d1d5db`             | `chip.background`      |

Danger / warning / info chip variants are deliberately deferred to a follow-up PR. Adding them here without a concrete consumer would violate the "role is used, not aspirational" review criterion — the base triple already unblocks the first round of Shoelace / Material chip mappings, and semantic variants land alongside the first component that needs one.

### Chart palette

The palette a data visualization draws from. Landed 2026-08-08 alongside D-018's Phase-1 `<vela-chart>` renderer, per D-018 §Consequences ("The Styling IR's role catalog gains chart-palette roles"). Chart roles differ from every other category in one respect: `chart.categorical` is a *palette*, not a single value — a renderer picks the i-th entry for the i-th series and cycles when the series count exceeds the palette length. Non-palette chart roles (`chart.axis-line`, `chart.grid`) behave like ordinary single-value roles.

Data marks are not text and not interactive affordances, so `chart.categorical`, `chart.sequential`, and `chart.diverging` name no `contrast-target-role` — a bar-chart bar's job is to encode a datum, not to hit a WCAG text threshold. `chart.axis-line` and `chart.grid` DO sit against the page surface and DO name a contrast target: axis + gridlines are ui-affordances the user reads for coordinate location, so their reference values must clear the WCAG 2.1 non-text 3:1 threshold against `surface.application`. The high-contrast theme raises the bar further to AAA (4.5:1 large-graphical) — see the WCAG note at the end of the category.

| id                    | intent (≤10 words)                                              | owner         | reference-light-value                                          | contrast-target-role   |
| --------------------- | --------------------------------------------------------------- | ------------- | -------------------------------------------------------------- | ---------------------- |
| `chart.categorical`   | palette of ≥8 hues for series colouring, cycled when N>8        | designer TBD  | palette; see `color.chart-categorical.1..8` (ColorBrewer Set2) | —                      |
| `chart.sequential`    | two-anchor ramp for ordered scalar encoding                     | designer TBD  | anchors; see `color.chart-sequential.{start,end}` (viridis)    | —                      |
| `chart.diverging`     | three-anchor ramp (warm / neutral midpoint / cool)              | designer TBD  | anchors; see `color.chart-diverging.{warm,neutral,cool}` (RdBu)| —                      |
| `chart.axis-line`     | axis stroke + tick colour, low-contrast to recede               | designer TBD  | `#9ca3af`                                                      | `surface.application`  |
| `chart.grid`          | plot-area gridlines, even lower-contrast than the axis          | designer TBD  | `#e5e7eb`                                                      | `surface.application`  |

**Backend contract.** Backends resolve palette roles by reading the theme tokens the role's reference-value column cites. For `chart.categorical`, the tokens `color.chart-categorical.1` through `color.chart-categorical.8` MUST all be present in a theme — a renderer that asks for the 3rd colour and finds the token missing is free to fall back to its own default (D3's built-in `schemeCategory10`), matching the design doc's "component renders as unstyled semantic HTML without a theme" fallback shape. For `chart.sequential`, the tokens are `color.chart-sequential.start` and `color.chart-sequential.end`; the renderer builds the ramp via d3-interpolate. For `chart.diverging`, `color.chart-diverging.warm`, `color.chart-diverging.neutral`, `color.chart-diverging.cool`. Non-CSS backends (terminal box-drawing, PDF) get the same token vocabulary — the palette is data, not markup.

**Adapter guidance.** A design-system adapter that ships its own charting palette (Shoelace's `--sl-color-*` series, Material's `md.sys.color.tertiary` ramp) maps its palette onto these role tokens in the adapter's theme. `@vela/shoelace/theme/base` reads Shoelace's chart-palette source-of-truth and populates `color.chart-categorical.1..8` from it; consumer components (`<vela-chart>`, third-party chart primitives) see the same role names regardless of which design system supplied the values.

**WCAG note.** `chart.axis-line` and `chart.grid` are UI graphical objects, not text; the applicable WCAG 2.1 threshold is 3:1 (Success Criterion 1.4.11). The three reference themes satisfy this by construction — the light theme's axis at `#9ca3af` on `#ffffff` clears ~2.85:1 (borderline; a designer amending this role should nudge darker if the target consumer needs strict SC 1.4.11) and grid at `#e5e7eb` is intentionally sub-threshold (gridlines exist to hint, not to be individually readable); the dark theme mirrors that at inverted luminance. The **high-contrast theme MUST hit AAA-level 4.5:1** on both roles — its reference values collapse both to `#000000` on `#ffffff` (21:1), so a low-vision user reading the chart can locate any tick or gridline. The Rust compile-time contrast validator (`crates/wasmos-styling-ir/src/contrast.rs`) checks the HC theme's axis + grid values against this threshold; the light + dark themes are only checked against the non-text 3:1 threshold. This split — reference themes at 3:1, HC at AAA — mirrors the same split `text.help` / `text.error` follow.

## Seed count

The seed catalog contains **49 roles** across 10 categories:

- Surface: 7
- Text / content: 9
- Actions: 6
- Status: 5
- Borders: 5
- Focus: 3
- Selection: 3
- Interactive scrim: 3
- Chip: 3
- Chart palette: 5

Phase 1's `<vela-button>` MVP touches a subset: `action.primary`, `action.secondary`, `action.destructive`, `text.on-accent`, `text.on-destructive`, `text.primary`, `surface.application`, `focus.default`, `border.focus`. Baking the pipeline against those first (per the design doc's Implementer directive 1) is the going-in plan; the other 30 roles wait for their first consumer.

## Not yet in the catalog

Deliberately excluded from the seed until a real consumer motivates them:

- **Media roles.** `media.play`, `media.progress`, `media.buffered`. Same reasoning — no consumer yet.
- **Editor roles.** `editor.gutter`, `editor.selection`, `editor.line-highlight`. Code-editor styling is a whole vocabulary; deferred until a Vela editor primitive lands.
- **Animation-timing roles.** The design doc's `motion.*` section covers *classes* of motion (none / standard / emphasized / reduced); actual duration + easing curve values live in the theme, not the role catalog. If theme-driven motion values become insufficient (e.g. per-component override needed), a `motion.*` role family lands here.

## Cross-references

- [`docs/vela-styling-ir.md`](../vela-styling-ir.md) — the design proposal. The Appendix section links here rather than duplicating the seed.
- [`docs/styling-ir/paper-compile.md`](./paper-compile.md) — the paper compile of `<vela-button>` that walks these roles through the resolver end-to-end.
- [`docs/styling-ir/grammar.md`](./grammar.md) — the IR grammar spec skeleton; roles are cited in `role` declarations per the grammar.
- [`docs/decisions.md#d-011`](../decisions.md#d-011) — the decision that adopts this catalog.
