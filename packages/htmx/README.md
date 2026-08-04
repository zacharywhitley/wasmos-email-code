# @wasmos/htmx

HTMX adapter for WasmOS. Peer to `@wasmos/react`, `@wasmos/vue`, `@wasmos/svelte`, `@wasmos/angular`, `@wasmos/datastar`, `@wasmos/elena`. Same substrate (`@wasmos/sdk` primitives, `@wasmos/dom-patcher` patch pump, `subscribePatches` stream); HTMX contributes attribute vocabulary and event delegation.

## Fit tier

**Tier 3 — Shim fit** (per [D-007](../../docs/decisions.md#d-007--framework-adapter-fit-tiers-clean--partial--shim)).

HTMX's model is "server sends HTML fragments over HTTP on user event." WasmOS's model is "guest sends a patch stream over a subscription, driven by `UiCommand`s." These aren't the same primitive — there's no shared reactive substrate to bridge. This adapter is a pragmatic shim: HTMX's declarative attribute ergonomics survive, the transport swaps HTTP for `@wasmos/sdk`, and `DomPatcher` remains authoritative over the wasmos-owned subtree.

### Workaround: don't translate `hx-get` → `UiCommand`

A "proper" HTMX extension would translate `hx-get` / `hx-post` / etc. into `UiCommand`s and wait for the resulting patch. This adapter deliberately does not — that path would force HTMX consumers to author WIT components instead of server routes, defeating the reason they picked HTMX. Instead, use the `hx-wasmos-*` vocabulary below on elements you want the wasmos runtime to drive; keep normal `hx-get` / `hx-post` for the parts of your page that really do talk to a server.

## Public surface

- `registerWasmosExtension(htmx?)` — install the `wasmos` HTMX extension into the `htmx.org` global (or a passed-in reference). Idempotent. Elements carrying `hx-ext="wasmos"` plus `hx-wasmos-component` + `hx-wasmos-projection` get a session mounted on `htmx:load`.
- `mountWasmosView(root, config)` — imperative escape hatch that skips the extension machinery and drives the session directly. Returns a handle with `dispose()`.

### Attribute vocabulary

- `hx-ext="wasmos"` — opt in to the extension on this element.
- `hx-wasmos-component="<sha256:…>"` — component identifier.
- `hx-wasmos-projection="<name>"` — projection to mount.
- `hx-wasmos-param:<key>="<value>"` — mount parameters.
- `hx-wasmos-command="<name>"` — declarative command dispatch on `click`. `data-wasmos-command` is also accepted for consumers who prefer the DOM-standard prefix.
- `hx-wasmos-arg:<key>="<value>"` — payload fields for the command. Integer-shaped values (`^-?\d+$`) are wired as `integer`; everything else as `text`.

Peer dep: `htmx.org` `^2.0.0` (optional).
