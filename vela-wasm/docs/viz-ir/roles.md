# Vela Visualization IR — Role Catalog Pointer

**Status:** Phase 3 baseline, 2026-08-08
**Adopted by:** [D-018 §Follows-from](../decisions.md#d-018) Phase-3 candidate
**Referenced from:** [`docs/viz-ir/grammar.md`](./grammar.md), [`docs/viz-ir/marks.md`](./marks.md)

## Where the roles live

The visualization IR does **not** define its own role catalog. Every role the IR references lives in the Styling IR's catalog at [`docs/styling-ir/roles.md`](../styling-ir/roles.md), under the **Chart palette** category. This is a deliberate choice, established by [D-018 §Consequences](../decisions.md#d-018):

> **The Styling IR's role catalog gains chart-palette roles.** Categorical / sequential / diverging / axis-line / grid — added via D-011's "How to add a role" process. Not part of THIS decision's landing; a follow-up role catalog PR.

The follow-up landed on 2026-08-08 as a docs-first D-011 process PR. Consumer of record: the D-018 Phase-1 `<vela-chart>` renderer (attachTheme / attachPalette / getPalette methods) — and, as of this document, the Phase-3 visualization IR that compiles against those same roles.

## The Phase-3 seed role set

The five roles the visualization IR references (all under the "Chart palette" heading in the styling-IR catalog):

| id in styling-IR    | surface name in viz-IR    | intent                                                          |
| ------------------- | ------------------------- | --------------------------------------------------------------- |
| `chart.categorical` | `chart-categorical(col)`  | palette of ≥8 hues for series colouring, cycled when N>8         |
| `chart.sequential`  | `chart-sequential(col)`   | two-anchor ramp for ordered scalar encoding                     |
| `chart.diverging`   | `chart-diverging(col)`    | three-anchor ramp (warm / neutral midpoint / cool)              |
| `chart.axis-line`   | `chart-axis-line`         | axis stroke + tick colour, low-contrast to recede               |
| `chart.grid`        | `chart-grid`              | plot-area gridlines, even lower-contrast than the axis          |

The dotted styling-IR id (`chart.categorical`) and the hyphenated viz-IR surface name (`chart-categorical`) are aliases — the compiler normalises both spellings against the catalog. This matches the file convention across Vela: dotted names in role catalogs / theme tokens (`color.accent`, `chart.categorical`), hyphenated names in DSL surfaces the developer types (`chart-categorical`, `chart-axis-line`).

## Backend contract

Backends resolve palette roles by reading the theme tokens the role's reference-value column cites — the contract is documented in the styling-IR roles doc's "Backend contract" paragraph. From the visualization IR's perspective:

- **`chart-categorical(col)`** — the renderer builds a categorical scale keyed on `col`'s distinct values; each key gets the i-th palette hue (`i % palette.categorical.length`). `<vela-chart>`'s `attachPalette` accepts an `ordinal` slot at exactly this shape.
- **`chart-sequential(col)`** — the renderer builds a sequential scale keyed on `col`'s numeric extent; the ramp interpolates from `chart.sequential.start` to `chart.sequential.end`. Consumers of a heatmap or choropleth mark type (Phase-4+) read this shape.
- **`chart-diverging(col)`** — the renderer builds a diverging scale keyed on `col`'s numeric extent centred at zero; the ramp interpolates `warm → neutral → cool`. Consumers of a diverging bar chart or a signed-heatmap read this shape.
- **`chart-axis-line` / `chart-grid`** — single-value roles; the axis stroke and gridline stroke read from these tokens verbatim.

## Adding a new chart-palette role

Follow the D-011 "How to add a role" process (documented in `docs/styling-ir/roles.md`'s own header). The viz IR's compiler picks up any role the styling-IR catalog names without a code change on this side — the role list is data.

Steps summary:

1. Add the role entry to the "Chart palette" table in `docs/styling-ir/roles.md`.
2. Add the token slot(s) to `@vela/theme-light`, `@vela/theme-dark`, `@vela/theme-high-contrast`.
3. Add the Rust IR mirror in `crates/wasmos-styling-ir/src/roles.rs`.
4. Update the viz-IR seed set in `crates/wasmos-viz-ir/src/validate.rs` (`ChartPaletteRoles::seed`) so the compiler recognises the new name.

## Non-goals

- The viz IR does not own a role catalog of its own. Every colour reference flows through the styling-IR catalog. This preserves the D-011 invariant that chart palettes are **theme data**, not markup.
- No visualization-specific roles for non-colour concerns land here. Padding is a bare number (a scaffolding measurement, not a colour); axis stroke width is a Phase-4+ style-field candidate, not a role.

## Cross-references

- [`docs/styling-ir/roles.md`](../styling-ir/roles.md) — the authoritative catalog. Look under "Chart palette".
- [`docs/viz-ir/grammar.md`](./grammar.md) — the surface grammar this IR compiles.
- [`docs/decisions.md#d-011`](../decisions.md#d-011) — the Styling IR decision that owns the catalog.
- [`docs/decisions.md#d-018`](../decisions.md#d-018) — the D3-integration decision that assigns chart-palette to the D-011 process.
