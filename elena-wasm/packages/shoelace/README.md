# @vela/shoelace

Shoelace design-system adapter for the Vela Styling IR. First third-party design-system adapter shipped under [D-011](../../docs/vela-styling-ir.md) Phase 2. Adapter for WasmOS.

Every `<sl-*>` component on a page that has installed the adapter resolves its visual layer through the active Vela theme instead of Shoelace's shipped defaults. A `<vela-button variant="primary">` and a `<sl-button variant="primary">` end up looking like siblings, not distant cousins.

## Fit tier

**Tier 1 — Clean fit** (per [D-007](../../docs/decisions.md#d-007--framework-adapter-fit-tiers-clean--contested--shim); styling tier per [D-011 follows-from](../../docs/vela-styling-ir.md#ties-to-existing-decisions)).

Shoelace exposes real Shadow DOM `::part()` names for every atom the adapter needs to reach (`base`, `label`, `prefix`, `panel`, `header`, `body`, `footer`, `input`, `control`, ...). External `::part()` rules cascade over Shoelace's internal component stylesheet by ordinary specificity — no shim, no fork, no monkey-patch. The adapter reuses the Vela CSS backend directly by remapping bundles.

## Public surface

- `installShoelaceAdapter({ bundles, ... })` — one-call setup. Registers a mirrored bundle whose styles target `sl-*` components + Shoelace parts, then injects a token-alias block so Shoelace's own `--sl-*` custom properties resolve to Vela's `--vela-*` values. Idempotent.
- `remapBundleForShoelace(velaBundle, mapping?)` — pure translator. Useful for tests and consumers that assemble runtime wiring by hand.
- `SHOELACE_MAP` — the mapping table. Extendable / overridable.
- `installShoelaceTokenAliases(document)` — inject just the token-alias block.
- `SHOELACE_BUNDLE_NAME` — the bundle name the adapter registers under, so consumers can `applyBundle(name)` explicitly after e.g. registering additional bundles.

### Typical usage

```js
import "@shoelace-style/shoelace/dist/components/button/button.js";
import { installCore, velaButtonBundle } from "@vela/components-core";
import { installShoelaceAdapter } from "@vela/shoelace";
import { lightTheme } from "@vela/theme-light";

installCore({ theme: lightTheme });
installShoelaceAdapter({ bundles: [velaButtonBundle] });
```

## Scope

Shoelace's part vocabulary is stable but not identical across every component. Coverage in this initial ship:

- `sl-button` — depth-first. Every variant (`primary`, `neutral`, `text`, `danger`) is remapped from Vela's `primary` / `secondary` / `quiet` / `destructive`; every part with a Vela peer (`base`, `label`, `prefix`, `spinner`) is mapped.
- `sl-dialog`, `sl-input`, `sl-select`, `sl-checkbox` — breadth-first minimum viable mapping. The obvious parts land now; less-obvious ones (e.g. Shoelace's `form-control-*` composition, `listbox`, chip-shaped tag internals, exported `close-button__base`) are documented as TODOs on the mapping entries and omitted rather than mapped to invented roles under time pressure.

## Peer dependency

`@shoelace-style/shoelace` is a peer dep, not a direct dep. Consumers pick their Shoelace version and register only the components they use.

## What the adapter does NOT do

- Vendor Shoelace's shipped CSS. The consumer imports whichever `@shoelace-style/shoelace/dist/components/<name>/<name>.js` they need; those component modules include their own styles.
- Attempt to override every Shoelace atom. The mapping table names the parts the adapter reaches; anything else falls through to Shoelace's own stylesheet (which the token-alias block reshapes via `--sl-*` custom properties so the fall-through still lands in a Vela-aligned palette).
- Assert pixel parity. Adapter conformance is "the theme's tokens reach every mapped part," not "the two libraries render byte-identical output." That's the design doc's contract (Implementer directive 6, `docs/vela-styling-ir.md`).
