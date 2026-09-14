# @vela/material

Material Web design-system adapter for the Vela Styling IR. Second third-party design-system adapter shipped under [D-011](../../docs/vela-styling-ir.md) Phase 2. Adapter for WasmOS.

Every `<md-*>` component on a page that has installed the adapter resolves its visual layer through the active Vela theme instead of Material Web's shipped defaults. A `<vela-button variant="primary">` and a `<md-filled-button>` end up looking like siblings — same accent surface, same on-accent label — because both resolve their colours through the same Vela theme tokens.

## Fit tier

**Tier 2 — Partial fit** (per [D-007](../../docs/decisions.md#d-007--framework-adapter-fit-tiers-clean--contested--shim); styling tier per [D-011 follows-from](../../docs/vela-styling-ir.md#ties-to-existing-decisions)).

Material Web's public `part=""` surface is genuinely sparse: across the components this adapter covers (`md-*-button`, `md-dialog`, `md-outlined-text-field`, `md-outlined-select`, `md-checkbox`) only three atoms are `::part()`-reachable, and they're all decorative sub-components:

| Component               | Parts exposed                    | Parts NOT exposed                                          |
|-------------------------|----------------------------------|------------------------------------------------------------|
| `md-filled-button`      | `focus-ring`, `ripple`, `elevation` | container, label, icon, spinner                         |
| `md-outlined-button`    | `focus-ring`, `ripple`           | container, outline, label, icon                            |
| `md-text-button`        | `focus-ring`, `ripple`           | container, label, icon                                     |
| `md-dialog`             | *(none)*                         | container, headline, supporting text, actions, scrim       |
| `md-outlined-text-field`| *(none)*                         | container, outline, label, input, error indicator          |
| `md-outlined-select`    | `field`, `menu`                  | display-input, prefix, leading/trailing icons              |
| `md-checkbox`           | `focus-ring`                     | box, checkmark, outline, label                             |

Evidence: `part="…"` attribute usage in `material-components/material-web` under `button/internal/`, `dialog/internal/`, `textfield/internal/`, `select/internal/`, `checkbox/internal/`.

That's the "partial" in partial fit: the adapter can reach the button focus ring and the select's trigger surface via `::part()`, but the button's own surface — the atom the theme actually needs to colour to make the two vendors look like siblings — has no `::part()`. Material's design commitment is that theming happens through per-component custom properties instead (`--md-filled-button-container-color`, `--md-outlined-text-field-focus-outline-color`, `--md-dialog-container-color`, ...) plus a system-level colour scheme (`--md-sys-color-primary`, `--md-sys-color-surface`, ...).

The adapter honours that split:

1. **`installMaterialTokenAliases`** — the primary reach. Redirects every `--md-*` token the covered components read to `var(--vela-*)` so a theme swap re-cascades every Material component in one step. This block is substantially larger and structurally different from `@vela/shoelace`'s alias block — Shoelace's aliases were a belt-and-braces backstop, Material's are the whole game.
2. **`remapBundleForMaterial`** — the small ::part() reach the parts surface actually supports today (`vela-select::part(root)` → `md-outlined-select::part(field)`). Every other Vela part drops through with a documented rationale in `MATERIAL_MAP[…].partsUnreachable`.

The tier is Tier 2 **not** Tier 3 because both mechanisms exist and both land on real Vela tokens; nothing about the adapter is a shim over a shim. It's Tier 2 **not** Tier 1 because the primary reach is custom properties, not parts.

## Public surface

- `installMaterialAdapter({ bundles, ... })` — one-call setup. Registers a (usually near-empty) mirrored bundle whose styles target `md-*` components' exposed parts, then injects the token-alias block. Idempotent.
- `remapBundleForMaterial(velaBundle, mapping?)` — pure translator. Useful for tests and consumers that assemble runtime wiring by hand.
- `MATERIAL_MAP` — the mapping table. Extendable / overridable. Every entry declares `partsUnreachable` alongside `parts` so the coverage story is legible on inspection.
- `installMaterialTokenAliases(document)` — inject just the token-alias block. The load-bearing bit of the adapter — skipping it means the adapter delivers almost nothing.
- `MATERIAL_BUNDLE_NAME` — the bundle name the adapter registers under, so consumers can `applyBundle(name)` explicitly.

### Typical usage

```js
import "@material/web/button/filled-button.js";
import "@material/web/button/outlined-button.js";
import "@material/web/button/text-button.js";
import { installCore, velaButtonBundle } from "@vela/components-core";
import { installMaterialAdapter } from "@vela/material";
import { lightTheme } from "@vela/theme-light";

installCore({ theme: lightTheme });
installMaterialAdapter({ bundles: [velaButtonBundle] });
```

### Destructive-variant button

Material Web has no dedicated `danger` button tag. Vela's `<vela-button variant="destructive">` maps to `<md-filled-button>` in the tag mapping; to reach the destructive tint on the Material side, add the `vela-material-destructive` class:

```html
<md-filled-button class="vela-material-destructive">Delete</md-filled-button>
```

The alias block scopes the container-color / label-color / hover-color overrides under that class. This is deliberately opt-in per-instance — silently retinting every `<md-filled-button>` on the page would fight consumers who want the primary tint.

## Component coverage

Initial ship (per the delivery brief):

- `md-filled-button` — primary variant target. Container, label, hover, focus, and icon colours reach through the alias block. Container shape overridden to Vela's `radius.control` so Material's default pill shape doesn't diverge from Vela's rectangle.
- `md-outlined-button` — secondary variant target. Outline, label, and container shape reach through aliases.
- `md-text-button` — quiet variant target. Label + container shape reach through aliases.
- `md-dialog` — container, headline, supporting-text, container-shape all reach through aliases. Scrim (Material's `::backdrop`) reaches via the system-level `--md-sys-color-scrim` redirect.
- `md-outlined-text-field` — outline, focus outline, label, focus label, input text, caret, error outline all reach through aliases.
- `md-outlined-select` — the one component with a real ::part() reach (`root → field`), plus outline, focus outline, label, content colour aliased.
- `md-checkbox` — outline, selected container, selected icon, focus outline aliased.

Extensions the adapter does NOT cover today (deferred until the Vela role catalog or component set catches up):

- `md-filled-tonal-button`, `md-elevated-button`, `md-fab`, `md-icon-button` — no Vela role peer today.
- `md-radio`, `md-switch`, `md-slider` — no `<vela-*>` component peer today.
- `md-menu`, `md-list`, `md-chip*`, `md-tabs` — deferred until the role catalog defines listbox / chip / tab surfaces.

Additions land as MATERIAL_MAP entries + alias-block sections; no adapter-runtime changes are needed to grow coverage.

## Peer dependency

`@material/web` is a peer dep, not a direct dep. Consumers pick their Material Web version and register only the components they use. The adapter has no runtime dependency on Material's shipped code — it manipulates the CSS custom-property cascade that Material's shipped stylesheet reads from.

## What the adapter does NOT do

- Vendor Material Web's shipped CSS or JS. Consumers import whichever `@material/web/<component>/<component>.js` modules they need; those modules include their own styles.
- Attempt to override every Material atom. The mapping table + alias block name the tokens the adapter reaches; anything else falls through to Material's own defaults (which the system-level `--md-sys-color-*` aliases reshape into an on-theme palette so the fall-through still lands in a Vela-aligned direction).
- Assert pixel parity. Adapter conformance is "the theme's tokens reach every mapped atom," not "the two libraries render byte-identical output." That's the design doc's contract (Implementer directive 6, `docs/vela-styling-ir.md`) — doubly so under Tier 2 where whole atoms (button spinner, dialog close-button, text-field prefix icon) don't have Material peers.
- Introduce new roles for Material-specific primitives (elevation-tint, state-layer, tonal-container). If Material's design system needs a role Vela doesn't have, that's a role-catalog PR under D-011, not an adapter change.
