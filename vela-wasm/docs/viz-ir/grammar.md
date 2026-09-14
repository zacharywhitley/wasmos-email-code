# Vela Visualization IR — Grammar Spec

**Status:** Phase 3 baseline, 2026-08-08
**Adopted by:** [D-018 §Follows-from](../decisions.md#d-018) Phase-3 candidate
**Implemented by:** `crates/wasmos-viz-ir/`
**Referenced from:** [`docs/vela-d3-integration.md §10`](../vela-d3-integration.md), [`docs/viz-ir/marks.md`](./marks.md), [`docs/viz-ir/roles.md`](./roles.md)

This is the surface grammar of the visualization IR — the declarative source / marks / interactions / style shape D-018 §Follows-from Phase-3 calls for. Parallels the [Styling IR grammar spec](../styling-ir/grammar.md); reviewers reading both should recognise the same shape.

Notation is EBNF-flavoured:
- `|` alternation
- `[X]` optional
- `X*` zero-or-more
- `X+` one-or-more
- `"literal"` terminal text
- `<name>` a token defined elsewhere in this file or in the terminals section
- Comments follow `#`

Whitespace is insignificant between tokens; block boundaries are `{` and `}`; list elements are comma-or-newline separated. This differs from the Styling IR's newline-significant rule — the viz IR reads more like Vega-Lite than CSS, so comma-separated fields inside a block are the ergonomic choice. See [TBD-4 (resolved)](#tbd-4-resolved-field-separator).

## Top-level structure

A viz-IR source file contains exactly one top-level block — either a `visualization` block (the shipped shape) or a `dashboard` block (added 2026-08-08; see [`dashboards.md`](./dashboards.md) for the container's semantics). Multiple top-level blocks per file would require an import shape that Phase-3 defers.

```
<file>            ::= <visualization> | <dashboard>
<visualization>   ::= "visualization" <string-literal> "{" <viz-body> "}"
<viz-body>        ::= <source-block>+ [ <marks-block> ] [ <interactions-block> ] [ <style-block> ]
```

Every child block appears at most once except `source` — the grammar accepts multiple source blocks for forward compatibility with the Phase-4 cross-source federation shape, but the Phase-3 semantic layer expects one primary source.

## Source block

Declares a dataset and its column schema. The `query` is opaque SQL passed to the underlying `wasmos:dataset/query-spec` consumer verbatim; the IR does not analyse it (per the D-018 Phase-2 non-goal "LSP for the SQL grammar").

```
<source-block>   ::= "source" <identifier> "{" <source-field>* "}"
<source-field>   ::= "query" ":" <string-literal>
                  |  "columns" ":" "[" <column-list> "]"
<column-list>    ::= <column-spec> [ "," <column-spec> ]*
<column-spec>    ::= <identifier> ":" <column-type>
<column-type>    ::= "string" | "number" | "boolean" | "temporal"
```

Both fields are required. A source without a `query` or a source without a `columns` list is rejected at parse time — the compiler has no way to lower a mark encoding without a schema. Duplicate column names within a source are a validate-time error; duplicate names across sources are legal (two sources may share a schema shape).

Column-type extensibility: the four Phase-3 types map 1:1 onto `wasmos:viz/visualization#column-type`'s scalar quartet. `list-type` / `blob-type` / `decimal-type` (the Phase-3 dataset extensions) are DELIBERATELY absent from the IR surface — a chart-shaped `.viz` file that binds a list or decimal column to an `x` axis has no natural visual semantics until a mark type consumes them. Adding a viz-IR column-type variant is a paired change against the WIT surface.

## Marks block

The data-to-visual mapping. One or more mark declarations; each mark carries channel bindings.

```
<marks-block>     ::= "marks" "{" <mark>* "}"
<mark>            ::= <mark-type> "{" <mark-body> "}"
<mark-type>       ::= "bar" | "line" | "scatter" | "area" | "point" | "arc"
<mark-body>       ::= <mark-binding> [ ( "," | <newline> ) <mark-binding> ]*
<mark-binding>    ::= <channel-name> ":" <mark-value>
<channel-name>    ::= "x" | "y" | "fill" | "stroke" | "size"
                   |  "shape" | "angle" | "radius"
<mark-value>      ::= <column-ref>
                   |  <role-fn>
<column-ref>      ::= <identifier>              # references a declared column
<role-fn>         ::= <role-name> "(" <identifier> ")"
<role-name>       ::= "chart-categorical" | "chart-sequential" | "chart-diverging"
                   |  <TBD-5>
```

The compiler validates `<channel-name>` against the mark type's channel set (`docs/viz-ir/marks.md` is the authoritative catalog). `<column-ref>` and the argument to a role function must reference a column declared in some source.

**No hex literals.** The grammar deliberately does not accept `fill: "#ff0000"` or `stroke: "rgb(0,0,0)"`. Chart-palette roles are the ONLY way to specify colours (see the [design constraint in D-018 property 3](../decisions.md#d-018) — theme-swap compatibility depends on it). Passing a raw hex through would let a viz source silently ignore the bound theme.

## Interactions block

Intent-shaped interaction declarations. Every event → action pair is intent (`hover → highlight-mark`, `click → emit-selection`), not implementation (no `d3-brush`, no `dispatch-custom-event`).

```
<interactions-block> ::= "interactions" "{" <interaction>* "}"
<interaction>        ::= <event-name> ":" <action-name>
<event-name>         ::= "hover" | "click" | "brush"
<action-name>        ::= "highlight-mark" | "emit-selection"
```

`emit-selection` produces a first-class relational selection payload — D-018 property 3. The runtime writes the targeted rows to the visualization's selection relation; every linked view (any renderer subscribed to the same runtime) sees the write and reacts.

`highlight-mark` is cosmetic — a hover state that renders without touching the selection relation. A design that highlights on hover AND emits on click is the common Phase-3 shape.

A `brush` event without `emit-selection` is a validate-time error — a brush that doesn't record its rectangle is a no-op.

## Style block

Non-colour scaffolding: padding, axes. Colours travel with marks via chart-palette role functions, per the D-018 property 1 split (WasmOS owns everything beneath the visual layer, chart-palette roles included via D-011).

```
<style-block>     ::= "style" "{" <style-field>* "}"
<style-field>     ::= "padding" ":" <number>
                   |  "axes" "{" <axis-role-list> "}"
<axis-role-list>  ::= <role-name> [ "," <role-name> ]*
```

The `axes { ... }` block lists the chart-palette roles that render the axis + gridlines. The renderer looks each name up in its bound palette and colours the axis stroke / tick / gridline accordingly. Unknown role names are validate-time errors.

Extension escape hatches (per-backend `extension web { ... }` blocks the Styling IR ships) are DEFERRED — no Phase-3 consumer needed one. When the first canvas / WebGL / static PNG renderer needs a backend-specific tweak, an `extension <backend> { ... }` block lands here mirroring the Styling IR shape verbatim.

## Dashboard block

The dashboard container composes multiple visualizations under one shell with shared filter cells + selection linking. Shipped 2026-08-08 as an extension to the shipped visualization IR. Full semantics live in [`dashboards.md`](./dashboards.md); the grammar is:

```
<dashboard>       ::= "dashboard" <string-literal> [ "version" <string-literal> ] "{" <dashboard-body> "}"
<dashboard-body>  ::= ( <require-role> | <dashboard-import> | <filter> | <panel> )*
<require-role>    ::= "require" "role" "in" "(" <string-literal> [ "," <string-literal> ]* ")"
<dashboard-import> ::= "import" <string-literal> "as" <identifier>
<filter>          ::= "filter" <identifier> "{" <filter-body> "}"
<filter-body>     ::= <filter-field>*
<filter-field>    ::= "default" ":" <string-literal>
                   |  "options" ":" "[" <string-literal> [ "," <string-literal> ]* "]"
<panel>           ::= "panel" <string-literal> "{" <panel-body> "}"
<panel-body>      ::= ( <require-role> | <panel-viz-ref> | <selection-link> )*
<panel-viz-ref>   ::= "visualization" <identifier>
<selection-link>  ::= "link" "selection" "to" <string-literal>
```

Semantic rules:

- Panels are declared in source order — a renderer picks the layout policy.
- Every `visualization <name>` reference resolves against a compiler-supplied resolver merged with the dashboard's own `import` aliases.
- Filter `default` must appear in the filter's `options` list.
- Panel titles are unique inside a dashboard (they double as `link selection to` identities).
- A `link selection to` target must be another panel's title in the same dashboard (self-links are rejected).
- `require role in (...)` clauses compile to policy-shape authorization records that mirror the [D-017](../decisions.md#d-017) policy DSL's `AuthorizationRequest` predicate — no new authz mechanism.

## Terminals

```
<identifier>     ::= [a-zA-Z] [a-zA-Z0-9_-]*
<string-literal> ::= '"' <string-body> '"'
<string-body>    ::= (any char except unescaped ")*
<number>         ::= "-"? [0-9]+ [ "." [0-9]+ ]
<newline>        ::= '\n'
```

String-literal escapes: `\n`, `\t`, `\r`, `\"`, `\\`. Unknown escapes are parse errors. Multi-line string literals are supported (a `\n` in the content is preserved literally, no line-continuation syntax).

Comments: `#` to end of line, at any point except inside a string literal.

## Resolved TBDs

Design decisions this parser resolves — mirrors the "Resolved TBDs" section of the styling-IR grammar spec.

### TBD-1 (resolved): file organisation

Exactly one `visualization` block per file. Multi-visualization files are a Phase-4+ concern that would land alongside a cross-file `import` shape.

### TBD-2 (resolved): required blocks

`visualization` requires at least one `source` block AND at least one `mark` inside the `marks` block. A visualization with no source or no marks renders nothing and is a validate-time error. `interactions` and `style` are optional.

### TBD-3 (resolved): column-type vocabulary

Fixed to `string / number / boolean / temporal` — the four `wasmos:viz/visualization#column-type` scalar variants. Extending this set requires the paired WIT change per the D-018 §Consequences ABI clause.

### TBD-4 (resolved): field separator

Fields inside a block are separated by comma OR newline (either is accepted). Whitespace is otherwise insignificant. The mixed grammar matches the shape a consumer coming from Vega-Lite JSON reads naturally, while still letting a hand-editor use one-declaration-per-line.

### TBD-5 (partially resolved): role-function vocabulary

Phase-3 accepts the three chart-palette scale roles (`chart-categorical` / `chart-sequential` / `chart-diverging`) as role-function names. Adding a role-function variant is a docs-first process — extend `docs/styling-ir/roles.md`'s "Chart palette" section first, then wire the compiler.

### TBD-6 (deferred): extension escape hatch

Per-backend `extension <backend> { ... }` blocks are deferred until the first non-D3 renderer needs one. Shape mirrors the styling-IR extension block verbatim.

### TBD-7 (deferred): multi-source federation

Phase-3 accepts multiple source blocks syntactically but the semantic layer only lowers the first primary source into the compiled shape. Cross-source `from: <other-source>` federation lands with Phase-4.

## Cross-references

- [`docs/vela-d3-integration.md §10`](../vela-d3-integration.md) — the design sketch this grammar realises.
- [`docs/viz-ir/marks.md`](./marks.md) — mark catalog + per-mark channel contract.
- [`docs/viz-ir/roles.md`](./roles.md) — the chart-palette role catalog this IR consumes verbatim (owned by D-011's role catalog per D-018 §Consequences).
- [`docs/styling-ir/grammar.md`](../styling-ir/grammar.md) — sibling IR grammar; shares the multi-backend + role-catalog pattern.
- [`docs/decisions.md#d-018`](../decisions.md#d-018) — the decision that adopts this IR as the Phase-3 candidate landing.
- [`docs/decisions.md#d-011`](../decisions.md#d-011) — the Styling IR precedent for the multi-backend + role-catalog pattern.
