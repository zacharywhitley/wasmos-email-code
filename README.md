# elena-wasm

WasmOS–Elena Reactive UI Integration. A progressively enhanced, reactive
browser UI whose application logic executes as portable WebAssembly
components. HTML is rendered before JavaScript initialises; authoritative
application state lives in Wasm components, not in the DOM; incremental
patches update a native-DOM projection driven by framework-native adapters.

## Status snapshot

Phase 1 delivered end-to-end: a browser reactive view running from a Wasm
guest component through `@wasmos/sdk` primitives to framework-native
adapters. Multi-framework parity, multi-view + multi-tab shared instances,
capsule browser-restore via `wasm-continuity`, and one shim-tier peer
(HTMX) have all landed.

### Decisions shipped this session

Seven architectural decisions land in [docs/decisions.md](docs/decisions.md):

- **D-001** — capsule ↔ browser boundary: capsule lives away, browser is thin.
- **D-002** — Vela component on-disk shape: split UI/capsule sides with a WIT wire.
- **D-003** — `@wasmos/sdk` API shape: WIT-generated typed clients + convenience root.
- **D-004** — reactive integration: SDK-owned `Projection<T>`, thin adapter wrappers.
- **D-005** — component lifecycle: idempotent session keys with refcounted release.
- **D-006** — instance identity: caller-supplied logical name, capsule-scoped authority.
- **D-007** — framework adapter fit tiers: clean / contested / shim. Datastar was
  shipped, evaluated as contested, and removed.

### Package stability tiers

Per D-007, peer-framework adapters sort into fit tiers. Non-adapter packages
are marked "core":

| Package | Kind | Tier / status |
| --- | --- | --- |
| `@wasmos/sdk` | core | shipped — boot + primitives + reactive helpers |
| `@wasmos/protocol` | core | shipped — WIT-generated bindings (regen via `just gen-protocol`) |
| `@wasmos/codec` | core | shipped — wasm-cm value-frame codec |
| `@wasmos/dom-patcher` | core | shipped — framework-neutral patch applier |
| `@wasmos/elena` | adapter | Tier 1 (clean fit) — first-party Elena mixin |
| `@wasmos/react` | adapter | Tier 1 (clean fit) |
| `@wasmos/vue` | adapter | Tier 1 (clean fit) |
| `@wasmos/svelte` | adapter | Tier 1 (clean fit) |
| `@wasmos/angular` | adapter | Tier 1 (clean fit) — see `packages/angular/README.md` for a JIT wart |
| `@wasmos/htmx` | adapter | Tier 3 (shim fit) — see `packages/htmx/README.md` |
| `@wasmos/test-harness` | core | dev-only — Playwright fixtures |

Contested-fit (Tier 2) adapters do not ship; Datastar was the only occupant
and was removed. See D-007.

### Browser test coverage

18 Playwright test cases spread across 12 spec files under `tests/browser/`.
`just test-browser` runs the whole matrix.

- `counter.spec.ts` (2) — Phase 1 exit criteria: mount/increment/snapshot/patch;
  decrement + reset round-trip.
- `counter-elena.spec.ts` — Elena mixin disconnect/reconnect within retain window.
- `counter-react.spec.ts`, `counter-vue.spec.ts`, `counter-svelte.spec.ts`,
  `counter-angular.spec.ts`, `counter-htmx.spec.ts` — one apiece: mount +
  increment through each framework's adapter idiom. Cross-framework parity
  over the same guest component.
- `counter-multi-view.spec.ts` — D-006 shared-instance across two views in the
  same tab.
- `counter-multi-tab.spec.ts` — D-006 cross-tab clause: SSE relay bridges
  tab-local capsules (Phase-1 stand-in; see PLAN.md §14).
- `data-table.spec.ts` (4) — capsule-owned data table: initial render, sort,
  filter, sort+filter composition.
- `terminal.spec.ts` (3) — help/echo/unknown, in-memory FS persistence, rm
  safety checks.
- `continuity-browser.spec.ts` — `wasm-continuity` restore into the browser:
  Substrate::restore + Counter::hydrate matches a snapshot fixture.

## Getting started (90 seconds)

Requirements:
- **Rust stable** matching `~/git/wasmos` (`wasm32-unknown-unknown` target).
- **Node 22 LTS** and **pnpm 9**.
- **`wit-js-bindgen`** built from `~/git/wit-js-bindgen`.
- Sibling checkouts: `~/git/wasmos`, `~/git/wit-js-bindgen`,
  `~/git/wasm-continuity` (for the continuity-browser demo).
- **`wasm-tools`** on `PATH`.

```
just check              # cargo check --workspace
just test               # cargo test --workspace
just js-build           # pnpm -r build
just gen-protocol       # regenerate @wasmos/protocol bindings
just test-browser       # build every example's wasm, then run 18-case matrix
```

Try the auth showcase (PLAN.md §14.4.B — one app per Phase-1 identity
provider):

```
# examples/auth-local (shipped end-to-end):
pnpm -F @wasmos-examples/auth-local server        # axum backend on :8090
pnpm -F @wasmos-examples/auth-local dev           # Vite frontend on :5301
# → visit http://localhost:5301, sign in as alice/sekret, hit the
#   protected demo route (require! gated).

# examples/auth-{passkeys,oidc,enterprise-sso} (Vite skeletons —
# backend wire-up is a PR-7 follow-up; each README has the outline):
pnpm -F @wasmos-examples/auth-passkeys dev        # :5302
pnpm -F @wasmos-examples/auth-oidc dev            # :5303
pnpm -F @wasmos-examples/auth-enterprise-sso dev  # :5304

# scaffold a fresh app from the auth-showcase shape (legacy `init` cmd):
pnpm -F @vela/cli build
node packages/cli/dist/bin.js init my-app --provider local --authz dev
```

## Quick start with the Vela CLI

`@vela/cli` (PLAN.md §14.17) is the developer-tooling on-ramp — the
`vela create → vela dev → vela add → vela inspect` flow from
docs/vela-strategy.md §4. From inside this workspace:

```
pnpm install
pnpm -F @vela/cli build
alias vela="node $(pwd)/packages/cli/dist/bin.js"

# Scaffold a new project from one of seven templates:
vela create my-app --template minimal
vela create my-board --template kanban
vela create my-docs --template notion

# Append canonical Vela deps (in-workspace uses `workspace:*`):
cd my-app
vela add auth               # @wasmos/auth + @vela/identity-local + @vela/authz-dev + @vela/auth-reactive
vela add dataset router
vela add --list             # see the catalog

# Run the dev server (thin wrapper around `vite dev`):
vela dev

# Text ASCII component graph of the current project:
vela inspect
```

Templates: `minimal`, `kanban`, `dashboard`, `chat`, `github-viewer`,
`cms`, `notion` — each mirrors the shape of the corresponding
`examples/vela-*/` reference implementation. See
`packages/cli/README.md` for the full command reference.

Try a specific counter / component example:

```
just example-counter              # 5178 — Elena counter (Phase 1 exit criterion)
just example-counter-react        # 5180 — same guest, React adapter
just example-counter-vue          # 5181
just example-counter-svelte       # 5182
just example-counter-multi-view   # 5183 — D-006 within-tab shared instance
just example-counter-multi-tab    # 5190 — D-006 across-tab (SSE-relay stand-in)
just example-counter-angular      # 5186
just example-counter-htmx         # 5187
just example-terminal             # 5179 — capsule-owned in-memory FS
just example-data-table           # 5184 — capsule-owned table with sort/filter
just example-continuity-browser   # 5185 — snapshot-restore into the browser
```

## Known-open work

- **PLAN.md §11** — Phase 2–6 skeleton hooks left in place for later phases
  to fill in (SSR, continuation descriptor, snapshot-source seam, etc.).
- **PLAN.md §14** — deferred follow-through:
  - migrate tab-local capsule state to an out-of-tab home (closes D-006's
    cross-tab clause properly);
  - Phase-3 mount-time capability policy layer (surfaces the TODO in
    `crates/wasmos-ui-runtime/src/capability.rs`).
- **D-003, D-006, D-007 "Follows-from"** sections — deferred design items
  (attach-without-name variants, cross-scope instance export, tier upgrade
  paths, and instance-registry inspection primitives).
- **Angular packaging wart** — `@wasmos/angular` ships tsc-compiled decorator
  metadata, so consumers must `import "@angular/compiler";` at entry. Design
  is fine at Tier 1; the packaging step (ng-packagr AOT) is future work.

## Layout

```
wit/                — wasmos:ui@0.1.0 WIT package + browser-ui world
crates/             — Rust crates (view runtime, provider, projection helpers,
                      generated types, guest test/demo components)
packages/           — JS packages (@wasmos/sdk + protocol + codec + dom-patcher
                      + framework adapters)
examples/           — runnable demos (counter, counter-*, data-table, terminal,
                      continuity-browser, counter-multi-view, counter-multi-tab)
tests/browser/      — Playwright matrix — one spec per demo where applicable
docs/               — decisions.md (D-001..D-007), ecosystem strategy, Vela
                      strategy, generator design, vision, continuity demo notes
PLAN.md             — living implementation plan
SESSION-NOTES.md    — day-by-day session log
```

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at
your option — matching `~/git/wasmos`.
