# Vela Visualization IR — Dashboard Container

**Status:** Phase 3 baseline, 2026-08-08
**Adopted by:** [D-018 §Follows-from](../decisions.md#d-018) Phase-3 candidate
**Implemented by:** `crates/wasmos-viz-ir/` and `packages/visualization-ir/`
**Referenced from:** [`docs/vela-phase-3-analytics-dashboard.md`](../vela-phase-3-analytics-dashboard.md), [`docs/viz-ir/grammar.md`](./grammar.md)

The `dashboard { ... }` container composes multiple visualizations into a single dashboard shell with shared filter cells and cross-panel selection linking. It ships as an extension to the visualization IR that landed 2026-08-08 — every existing `.viz` file that declares a top-level `visualization "..."` block continues to compile byte-identically; the dashboard construct is a sibling top-level production, not a replacement.

## Design commitments

- **Renderer-agnostic composition.** The dashboard IR knows nothing about DBSP, DuckDB, D3, or any specific renderer. It composes visualization refs + filter cells + selection linking; every referenced piece compiles through the same renderer-agnostic surface the shipped `wasmos-viz-ir` emits.
- **Selection linking is a compile-time declaration.** `link selection to "Error rate"` is not a runtime discovery — the compiler flattens it into a directed edge in the manifest's selection graph. A runtime consuming the manifest gets the topology up front.
- **Policy DSL alignment.** `require role in (...)` clauses at dashboard and panel scope compile to policy-shape authorization records that mirror the [D-017](../decisions.md#d-017) policy DSL's `AuthorizationRequest` predicate shape (`(in principal.role (role-set "a" "b"))`). A runtime evaluator consumes these directly against a principal supplied by `wasmos:auth/identity`; no new authz mechanism is invented here.
- **Backwards compatible.** Existing `.viz` files that don't use `dashboard` compile byte-identically. The legacy `parse()` entry point continues to return a `Visualization`; dashboard-aware consumers use the new `parse_top_level` / `parseTopLevel` entry.
- **No dashboard runtime here.** The manifest is the wire; the `@vela/dashboard` package (landing sequence row 4 in `docs/vela-phase-3-analytics-dashboard.md`) is where a runtime consumes it. This landing ships the IR + compiler + docs only.

## What a developer writes

```
dashboard "engineering-metrics" version "1.0.0" {
    require role in ("engineer", "manager", "admin")

    filter time-range {
        default: "last-24h"
        options: ["last-1h", "last-24h", "last-7d", "last-30d"]
    }

    panel "Revenue" {
        require role in ("manager", "admin")
        visualization revenue-by-region
    }

    panel "Latency p99" {
        visualization latency-p99
    }

    panel "Error rate" {
        visualization error-rate
    }

    panel "Top errors" {
        visualization top-errors-table
        link selection to "Error rate"
    }
}
```

Every `visualization <name>` reference resolves against a compiler-supplied resolver — the Rust `DashboardResolver` trait, the JS `DashboardResolver` interface, or a `MapDashboardResolver` for the common case. The `vela-viz-ir` CLI auto-populates the resolver by discovering sibling `.viz` files in the dashboard file's directory (indexing them by the visualization's declared name); explicit `import "path/to/panel.viz" as name` clauses take precedence and are the only mechanism for stdin input.

## Semantic rules

The validator surfaces the following rejections in one pass:

| kind | trigger |
|---|---|
| `UndefinedVisualizationRef` | Panel `visualization <name>` where `<name>` is neither a resolver-registered name nor an import alias. |
| `UndefinedSelectionTarget` | `link selection to "..."` where the target is not a panel title in the same dashboard; also fires on self-links. |
| `DuplicatePanelTitle` | Two panels sharing a title. Titles double as selection-linking identities, so duplicates would make the graph ambiguous. |
| `EmptyFilterOptions` | `filter f { default: "x", options: [] }` — a filter with no options is inert. |
| `FilterDefaultNotInOptions` | Default value not present in the `options` list. |
| `NoPanels` | Dashboard body with no `panel { ... }` blocks. |

## Compiled manifest shape

`CompiledDashboard` — the type both `wasmos_viz_ir::CompiledDashboard` (Rust) and the `CompiledDashboard` TypeScript interface expose — carries:

- `name` — dashboard identity.
- `version` — optional metadata; mirrors the D-017 Phase-2 `policy "..." version "..."` shape.
- `dashboardAuthorization` — dashboard-scope `require role in (...)` clauses, compiled to policy-shape records.
- `filters` — shared filter cells (`name` / `default` / `options`).
- `panels` — each panel's `title` / `visualizationRef` / fully compiled `visualization` (identical shape to a standalone `CompiledVisualization`) / panel-scope `authorization`.
- `selectionGraph` — one directed edge per `link selection to "..."` clause.
- `referencedVisualizations` — deterministic + deduplicated + sorted list of every referenced ref name.

The manifest is JSON-serialisable and round-trip stable; the CLI emits `.dashboard.compiled.json` for build-time consumers, and the JS `loadDashboard(json)` helper hydrates one back at runtime.

## Composition with the D-017 policy DSL

Each `require role in (...)` clause compiles to a `CompiledAuthorization` record with:

- `kind` — the originating DSL clause tag (currently the string `"require role in"`).
- `roles` — the role-set in source order.
- `predicate` — a stable prefix-form s-expression matching the [D-017](../decisions.md#d-017) caveat wire format: `(in principal.role (role-set "engineer" "manager" "admin"))`.

A downstream FortuneCookie verifier — or any runtime that already parses D-017 caveats — evaluates the predicate string directly; the parsed `roles` field is the hot-path representation for a native Rust evaluator that doesn't want to re-parse.

**Design note.** Multiple `require role in (...)` clauses at the same scope compile to a list of independent records; the runtime evaluator ANDs them semantically. This mirrors the D-017 pattern where multiple caveats attach to one `Authority` and all must hold.

## Selection linking

Each `link selection to "TargetPanelTitle"` clause inside a panel produces one `CompiledSelectionEdge { from: "SourcePanelTitle", to: "TargetPanelTitle" }` in the manifest. The runtime is free to interpret this however it likes; the manifest is a coordination structure, not a runtime protocol. In the reference `@vela/dashboard` design (landing sequence row 4):

- The source panel writes its brushed rows to a shared selection namespace.
- The target panel subscribes to that namespace and re-queries its dataset filtered by the selection.

Self-links (a panel linking to itself) are rejected at validate time — the intent would be ambiguous.

## CLI usage

```
# Compile a visualization file (unchanged behaviour).
vela-viz-ir dashboards/revenue.viz > revenue.compiled.json

# Compile a dashboard file. Sibling `.viz` files in the same
# directory are auto-discovered and indexed by their visualization
# name.
vela-viz-ir dashboards/engineering-metrics.dashboard.viz --pretty > engineering-metrics.dashboard.compiled.json

# Explicit imports work too — required when reading from stdin.
cat dashboards/engineering-metrics.dashboard.viz | vela-viz-ir -
```

## Non-goals (deferred beyond this landing)

- **`@vela/dashboard` runtime.** Landing sequence row 4 in `docs/vela-phase-3-analytics-dashboard.md`. This landing ships the IR + compiler + docs; the runtime that mounts panels + wires filter cells + walks the selection graph is a separate package.
- **Grid layout metadata.** No `grid`, `row`, `column`, `span` keywords in the grammar. Panels are declared in source order; a renderer picks a layout policy. Adding structured layout is a follow-up if a consumer's design language needs it.
- **Filter type variants beyond string options.** Numeric ranges, date pickers, freeform text — the shipped filter shape is a discrete option-set. Richer filter types compose orthogonally.
- **Cross-dashboard imports.** `import "../other-dashboard.dashboard.viz" as other` — a dashboard-of-dashboards. No consumer yet.
- **Full workspace-wide dependency graph.** The compiler resolves each panel ref against the caller-supplied resolver; it does not walk transitive `.viz` imports across a workspace. A build tool that wants that layers on top.

## Cross-references

- [D-018 §Consequences](../decisions.md#d-018) — this landing's D-018 clause.
- [D-017 policy DSL](../decisions.md#d-017) — the authorization-record shape `require role in (...)` compiles to.
- [`docs/viz-ir/grammar.md`](./grammar.md) — the top-level grammar spec (extended to add the dashboard production).
- [`docs/vela-phase-3-analytics-dashboard.md`](../vela-phase-3-analytics-dashboard.md) — the Phase-3 rewrite plan this container enables (landing sequence row 3).
