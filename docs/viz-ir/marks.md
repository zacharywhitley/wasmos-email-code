# Vela Visualization IR — Mark Catalog

**Status:** Phase 3 baseline, 2026-08-08
**Adopted by:** [D-018 §Follows-from](../decisions.md#d-018) Phase-3 candidate
**Referenced from:** [`docs/viz-ir/grammar.md`](./grammar.md)

The Phase-3 mark vocabulary — the six mark types the grammar accepts, each with a declared channel set the compiler validates against.

## Design commitments

- **Intent, not implementation.** A mark type names what the visualization encodes, not how the renderer draws it. `bar` is a rectangular category-vs-value mark; whether the D3 backend draws it as an `<rect>`, the canvas backend as a `fillRect`, and the terminal backend as a box-drawing glyph is per-renderer.
- **Channel set is closed per mark.** Each mark declares which channels it accepts. Binding an unknown channel (`arc { x: ... }`) is a compile-time error — the mark type has no natural interpretation for it. Extending a mark's channel set is a docs-first process: update this catalog, update the Rust `validate::channels_for_mark` table, extend the D3 renderer.
- **Colour flows through role functions.** No mark's channel accepts a hex literal. `fill: chart-categorical(col)` and `stroke: chart-categorical(col)` are the shape.

## The mark types

### `bar`

Rectangular mark for category-vs-value encoding. The D3 backend picks `scaleBand` for `x` (or `y` for horizontal bars); the height / width scales the value channel.

| channel  | intent                                          | value shapes                     |
| -------- | ----------------------------------------------- | -------------------------------- |
| `x`      | category axis (or value axis for horizontal)    | column ref                       |
| `y`      | value axis (or category axis for horizontal)    | column ref                       |
| `fill`   | mark colour                                     | column ref, `chart-categorical(col)` |
| `stroke` | mark border colour                              | column ref, role fn              |

Typical: `bar { x: category, y: value, fill: chart-categorical(category) }`.

### `line`

Continuous line mark. The D3 backend picks `scaleLinear` (or `scaleTime` for temporal columns) on both axes; the line is drawn by `d3.line()` interpolating between rows in `x` order.

| channel  | intent                     | value shapes                     |
| -------- | -------------------------- | -------------------------------- |
| `x`      | horizontal axis            | column ref                       |
| `y`      | vertical axis              | column ref                       |
| `stroke` | line colour                | column ref, `chart-categorical(col)` |
| `size`   | line thickness             | column ref (numeric) or literal number |

Typical: `line { x: bucket, y: latency, stroke: chart-categorical(service) }`.

Multi-series line charts (one line per distinct value of a categorical column) are the expected shape when `stroke` is a `chart-categorical` role function — the renderer groups rows by the domain column and draws one line per group.

### `scatter`

Discrete point mark for a numeric x-vs-y encoding. Distinct from `point` in that `scatter` implies a numeric bivariate encoding; `point` accepts categorical axes.

| channel  | intent                        | value shapes                     |
| -------- | ----------------------------- | -------------------------------- |
| `x`      | horizontal position           | column ref (numeric)             |
| `y`      | vertical position             | column ref (numeric)             |
| `fill`   | point colour                  | column ref, role fn              |
| `stroke` | point border colour           | column ref, role fn              |
| `size`   | point diameter                | column ref (numeric) or literal number |
| `shape`  | point glyph                   | column ref, literal identifier   |

Typical: `scatter { x: x, y: y, fill: chart-categorical(group), size: magnitude }`.

### `area`

Filled area between a baseline and a value curve. `area` shares `line`'s axis conventions but fills the region.

| channel  | intent                     | value shapes                     |
| -------- | -------------------------- | -------------------------------- |
| `x`      | horizontal axis            | column ref                       |
| `y`      | vertical axis              | column ref                       |
| `fill`   | area colour                | column ref, `chart-categorical(col)` |
| `stroke` | area border colour         | column ref, role fn              |

### `point`

General-purpose point mark. Accepts categorical or numeric axes — use `scatter` when both axes are numeric to signal intent; use `point` for one-axis / categorical-axis encodings.

| channel  | intent                        | value shapes                     |
| -------- | ----------------------------- | -------------------------------- |
| `x`      | horizontal position           | column ref                       |
| `y`      | vertical position             | column ref                       |
| `fill`   | point colour                  | column ref, role fn              |
| `stroke` | point border colour           | column ref, role fn              |
| `size`   | point diameter                | column ref, literal number       |
| `shape`  | point glyph                   | column ref, literal identifier   |

### `arc`

Polar mark for pie / donut / radial encodings. Distinct channel set — no `x` / `y`, instead `angle` and `radius`.

| channel  | intent                                          | value shapes                     |
| -------- | ----------------------------------------------- | -------------------------------- |
| `angle`  | angular extent (mapped from a numeric column)   | column ref                       |
| `radius` | radial extent (mapped from a numeric column, or a literal for uniform-radius pie / donut) | column ref |
| `fill`   | slice colour                                    | column ref, `chart-categorical(col)` |
| `stroke` | slice border colour                             | column ref, role fn              |

Typical: `arc { angle: magnitude, radius: magnitude, fill: chart-categorical(slice) }`.

## Channel semantics

- **`x` / `y`.** Position on the corresponding axis. Ambiguity: swapped `x` / `y` mounts a horizontal bar / vertical line — the grammar does not model orientation explicitly; a renderer picks the axis role by the column type + mark type. A future `orientation` style-field may make this explicit.
- **`fill` / `stroke`.** Colour channels. `fill` is the interior; `stroke` is the border / line colour. On line / area marks, `stroke` is the line colour (there's no interior for a bare line — `area`'s fill is separate).
- **`size`.** Numeric-scaled dimension: point diameter, line thickness. A column-ref value scales per-row; a literal-number value applies uniformly.
- **`shape`.** Point glyph. A column-ref value picks a distinct glyph per distinct domain value (circle, square, triangle, …); a literal-identifier value applies uniformly.
- **`angle` / `radius`.** Polar counterparts of `x` / `y`. Only `arc` accepts them today.

## Adding a new mark type

Docs-first process, mirroring the styling-IR "How to add a role" pattern:

1. **Design the intent.** Which existing renderer draws it? What columns does it consume? What channels does it need? A new mark type without a Phase-3 renderer wired up should NOT land — it would compile but never render.
2. **Add the row here** — a new subsection under "The mark types" with the channel table.
3. **Extend the parser + AST** — `MarkType::from_str`, `MarkType::as_str`, the `MarkType` enum.
4. **Extend `validate::channels_for_mark`** — the channel-set table the compiler validates against.
5. **Extend the renderer** — `<vela-chart>` gains a `renderNewMark` function alongside `renderBars` / `renderLine` / `renderScatter`.
6. **Add tests** — parser happy + rejection cases, compile round-trip, one integration test against the renderer.

Adding a channel to an existing mark follows the same steps, minus steps 2 and 3 (the row and enum stay; the channel table extends).

## Non-goals

- **No layered / composite marks.** A Vega-Lite `layer` construct (stacking multiple marks in one plot area with a shared coordinate system) is a Phase-4+ concern. Today, a multi-mark visualization declares multiple sibling marks in the same `marks { … }` block; the renderer draws them in declaration order in the same plot area, but no explicit layer semantics are guaranteed.
- **No faceting / trellis.** Splitting a chart into sub-plots by a categorical column (Vega-Lite `facet`) is a Phase-4+ concern.
- **No axis-title / axis-tick-count style fields.** Deferred until a consumer wants to customise the axis presentation from IR source.

## Cross-references

- [`docs/viz-ir/grammar.md`](./grammar.md) — the grammar that references these mark type names.
- [`docs/viz-ir/roles.md`](./roles.md) — the chart-palette roles the mark colour channels consume.
- [`packages/visualization/src/vela-chart.ts`](../../packages/visualization/src/vela-chart.ts) — the D3 renderer that implements the Phase-3 subset (`bar` / `line` / `scatter` today; `area` / `point` / `arc` render as placeholders until their renderer lands).
- [`docs/vela-d3-integration.md`](../vela-d3-integration.md) — the design outline this catalog realises.
