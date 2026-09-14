# Vela Ecosystem Strategy

## Proving the Programming Model

The next phase for Vela is less about adding more machinery and more about proving the programming model. The core insight is that the web stack has accumulated layers because the browser, JavaScript runtime, server, database, and deployment environment evolved separately. Vela's job is to collapse those boundaries.

So the ecosystem should be built around showing developers that things become simpler, not just showing that it can render a page.

The strategy breaks into five layers.

---

## 1. Vela Component Standard (the foundation)

Before building lots of components, define what a "Vela component" actually is.

The key question:

> Is a Vela component just a UI widget, or is it a complete application capability?

The answer should be the latter.

A Vela component should ideally encapsulate:

```
component/
  component.wit
  state/
  ui/
  events/
  capabilities/
  persistence/
  permissions/
```

Something like:

```
user-profile/
    user-profile.wit
    user-profile.wasm
    user-profile.html
    user-profile.css
    schema.sql
```

The component owns:

* rendering
* state transitions
* persistence
* events
* capabilities

The browser should not know if it is talking to:

* local WASM
* server WASM
* a distributed actor
* a database-backed service

That is the WasmOS abstraction.

---

## 2. Build a Canonical Component Library

Yes, write custom components.

But not a "button component library."

The world does not need another Material UI.

Build components that demonstrate the architectural difference.

### Authentication

Today:

```
React
 |
Auth0 SDK
 |
JWT
 |
API
 |
Database
```

Vela:

```
<Login />
capability:
    authenticate(user)
```

The component owns the flow.

---

### Data table

The modern web version:

```
React table
 |
REST API
 |
pagination
 |
sorting
 |
filtering
 |
state synchronization
```

Vela:

```
<DataTable source="customers"/>
```

The table component knows:

* query
* pagination
* sorting
* caching
* permissions

Because it has database access through WasmOS services.

---

### File browser

This one is almost made for Vela.

The demo:

```
<FileExplorer />
```

and behind it:

* ZeroFS
* S3
* local filesystem
* WebMachine filesystem

Same component.

---

### Terminal

Obviously.

This is probably the "holy shit" demo.

```
<Terminal machine="my-app"/>
```

Because Vela can expose WasmOS itself.

---

### Notifications

**Shipped 2026-08-09 — see [`packages/notifications/`](../packages/notifications/).**

Every recent Vela demo spun a bespoke "toast" or "activity feed" surface: the dashboard emits panel-error alerts through ad-hoc DOM writes; the CMS publish workflow fires a one-off alert; the chat rewrite fans mention notifications through a hard-coded BroadcastChannel; the kanban board would benefit from a "card-moved-into-review" ping the reviewer sees at any tab. The notifications component collapses those bespoke surfaces into one shared six-verb ABI:

```
<Toaster principal="alice"/>
```

capability:

```
notifications:
    post(request)
    subscribe(principal)
    listNotifications(principal, options)
    markRead(id) / markAllRead(principal)
    deleteNotification(id)
```

The toaster component owns rendering + subscription lifecycle; every producer (a dashboard panel emitting an alert, a CMS publish workflow, a chat mention, a kanban card-moved handler) calls `notifications.post(...)` against the same store — directed at a principal or broadcast to every subscriber (`targetPrincipal: undefined`). One JS package (`@wasmos/notifications`) + one Rust reference crate (`wasmos-notifications`) + one WIT interface (`wasmos:notifications@0.1.0/notifications`) satisfy every Phase-3 demo's toast surface.

Small worked example:

```js
import { createInMemoryNotifications } from "@wasmos/notifications";

const store = createInMemoryNotifications({ enableCrossTab: true });

// Component A — post from a workflow.
await store.post({
    severity: "success",
    title: "Deploy shipped",
    body: "vela-notifications is live on production.",
    source: "ci",
    targetPrincipal: "alice",
    actionUrl: "/deploys/latest",
});

// Component B — subscribe from a toast surface.
const sub = store.subscribe("alice");
while (true) {
    const n = await sub.next();
    toast.show(n);   // n.severity + n.title + n.body + n.actionUrl
}
```

Cross-tab fan via BroadcastChannel is opt-in (`enableCrossTab: true`); an optional `@vela/reactive` adapter (`@wasmos/notifications/reactive-adapter`) shares one underlying subscribe across N ref-counted cells so a toast surface + an inbox pane + a badge count pay for one subscribe. See [`docs/vela-strategy.md §5` "Impossible Today"](#5-build-impossible-today-examples) for the future push-transport story.

---

## 3. Rewrite Famous Web Applications

This is where you prove the point.

Do not make toy demos.

Rewrite things developers recognize.

**Choose rewrites whose essence is what Vela is for.** Not every well-known app makes a good first rewrite. Hacker News (originally on this list) is a table of links that reloads on vote — cloning it in Vela would prove "we can do what a 1996 CGI script did," which sells nothing. Similarly, a static blog or a marketing page trivializes the demonstration. Lead with apps whose everyday operation demands the specific things Vela built infrastructure for: live data subscriptions, cross-view synchronization, capability-gated writes, role-differentiated views, portable component boundaries.

The two rewrites below are the strongest first Phase-3 targets by that criterion. A third rewrite (chat / channel — Slack-shaped) also shipped 2026-08-08 with the same infrastructure, called out at "Example 2b" below and in the Realistic Roadmap Phase-3 bullets. Later Phase-3 rewrites (Notion, GitHub, CMS) each need additional infrastructure that has not yet landed, and are called out below with the specific gap.

### Example 1: Analytics / observability dashboard (Grafana-shaped) — first rewrite

Every company builds these, and they are already reactive — no one squints at "why use Vela for this?"

The current stack:

```
Chart library (D3 / Recharts / ECharts)
Fetch layer + polling
Backend query API
Query planner
Auth middleware
Row-level security
Warehouse (Snowflake / DuckDB / Postgres)
```

Vela:

```
<Dashboard>
   <Panel title="Revenue by region" query="sales-region"/>
   <Panel title="Latency p99"       query="latency-p99"/>
   <Panel title="Errors"            query="errors-rate"/>
</Dashboard>
```

The demo carries load because every subsystem Vela built shows up:

- Live SQL via [`wasmos:dataset`](./decisions.md#d-018) — panels resubscribe on filter change; deltas propagate through the visualization IR.
- [`<vela-chart>`](./vela-d3-integration.md) + the [visualization IR](./viz-ir/) do rendering; the same IR compiles to canvas / WebGL later without changing the panels.
- [D-018 §property 3](./decisions.md#d-018) — brushing a chart writes to a relational selection namespace that every panel subscribes to; linked-view sync is not custom event-bus code.
- [D-011 chart-palette roles](./styling-ir/roles.md#chart-palette) do color; light + dark + high-contrast themes swap without touching panels.
- [D-014 progressive reactivity](./decisions.md#d-014) drives derived KPIs on top of the panel data (change filter → all dependent tiles recompute).
- [D-015 auth](./decisions.md#d-015) + [D-017 policy DSL](./decisions.md#d-017) gate which panels each role sees; the DSL compiles to authorization records, not manual middleware.
- [D-008 SSR](./decisions.md#d-008) makes share-a-link URLs render immediately for onboarding, then hydrate.
- [D-013 mount-time capabilities](./decisions.md#d-013) + [revocation channel](./decisions.md#d-013) enforce that a viewer whose grant expires mid-session loses the panel cleanly.

Full plan lives at [vela-phase-3-analytics-dashboard.md](./vela-phase-3-analytics-dashboard.md).

---

### Example 2: Kanban board (Trello-shaped) — second rewrite

**Shipped 2026-08-08 — see [`docs/vela-phase-3-kanban.md`](./vela-phase-3-kanban.md).**

Smaller surface, single legible reactive interaction (drag-drop), clean policy-DSL use case (per-column permissions), and the shortest bridge to demonstrating dataset writes.

The current stack:

```
React DnD
Redux / Zustand state
REST or GraphQL endpoint
Realtime layer (websockets / SSE)
Backend service
Database
Permission middleware
```

Vela:

```
<Board id="engineering-q3">
   <Column id="backlog"    role="anyone-may-drop"/>
   <Column id="in-progress" role="anyone-may-drop"/>
   <Column id="in-review"   role="admin-only-may-drop"/>
   <Column id="shipped"     role="admin-only-may-drop"/>
</Board>
```

- Live subscription per column via `wasmos:dataset` (needs write-side dataset — see infrastructure gaps below).
- Optimistic drag via `@vela/reactive` — commit fires when the write completes; the local delta rolls back on a policy denial.
- D-017 policy DSL owns the "admin-only-may-drop" rule; a non-admin card drop is rejected at the dataset write, not by hidden-in-CSS UI.
- Live cross-tab sync via [D-014 cross-document sync](./decisions.md#d-014) — a teammate moving a card shows up immediately in the other viewer without any custom WebSocket glue.

Kanban stays smaller than dashboard by design so a first-pass rewrite can ship faster; it's the "small polished proof" while the dashboard is the "everything at once" story.

---

### Example 2b: Chat / channel (Slack-shaped) — third rewrite

**Shipped 2026-08-08 — see [`docs/vela-phase-3-chat.md`](./vela-phase-3-chat.md).**

Small surface, highest reactive density of the three Phase-3 rewrites so far: every user action fans changes to N other users' views in real time (message send + presence heartbeat + typing indicator + unread-count bookkeeping). Exercises the same shipped surface kanban did — `@wasmos/dataset` write side, `@vela/reactive/cross-doc` BroadcastChannel transport, the auth-reactive principal + role cells, `@vela/router`, the D-017 policy DSL — with one additional D-014 Phase-2 primitive: `eventCell` from `@vela/reactive/event-input` driving the typing indicator's delegated `input`-event pipeline.

The current stack:

```
React / Vue frontend
Redux / Zustand state store
Message send REST + Websocket push
Presence service + Redis heartbeat
Typing indicator ephemeral channel
Backend chat service
Message database
Membership + policy middleware
```

Vela:

```
<Chat>
   <ChannelList/>
   <MessageStream channel="general"/>
   <Compose channel="general"/>
   <Presence/>
</Chat>
```

- Live subscription per channel via `wasmos:dataset` — sends flow through `dataset.apply(insert)` and fan across tabs via BroadcastChannel.
- Presence + typing are dataset upserts; the reactive substrate treats them like any other subscription so a sidebar re-renders on delta.
- D-017 policy DSL owns the "member of channel to send" rule; the admin-only channel drops out of a non-admin's compose flow because they're not in its membership.
- Cross-tab sync via [D-014 cross-document sync](./decisions.md#d-014) — no bespoke WebSocket glue.

Chat stays as small on the outside as kanban does; the internal reactive density is what earns it a slot in the sequence. Full plan lives at [vela-phase-3-chat.md](./vela-phase-3-chat.md).

---

### Example 3: Notion / Linear / Jira style application — later Phase-3

**Shipped 2026-08-09 — see [`docs/vela-phase-3-notion.md`](./vela-phase-3-notion.md).**

The sixth Phase-3 rewrite. Composes the rich-text editor (A2, shipped 2026-08-09) with a new browser-side Loro-backed provider of `wasmos:rich-text-doc` (`@wasmos/rich-text-doc-loro`, shipped 2026-08-09 as part of this landing) for real-time collaborative editing. The Loro-backed browser provider IS honest CRDT semantics — same Loro library the sibling `wasmos-crdt` Rust registry's default provider wraps; bytes would sync across the WIT boundary if a transport bridged them. Same-origin cross-tab transport via BroadcastChannel; cross-node peer transport (WebRTC / WebTransport per D-010) is a future landing.

Both single-user (via the CMS rewrite that composes the same A2 editor) AND collaborative (via this landing) paths are covered. Original blockers:

- ~~A rich-text / block-based editor component lands.~~ **Shipped 2026-08-09** as [`@vela/rich-text`](../packages/rich-text/) (A2) + [`crates/wasmos-rich-text-doc-crdt`](../crates/wasmos-rich-text-doc-crdt/) (B1). See [`docs/vela-rich-text-editor.md`](./vela-rich-text-editor.md).
- ~~A blob-store WIT interface lands (attachments, embedded images).~~ **Shipped 2026-08-08** — see [`wit/deps/wasmos-blob-store/blob-store.wit`](../wit/deps/wasmos-blob-store/blob-store.wit) + `crates/wasmos-blob-store/` in-memory reference + `@wasmos/blob-store` JS package.

The composition is:

```
<Workspace/>
```

because:

* state lives in components
* persistence is native (via write-side dataset)
* sync is WasmOS infrastructure (Zenoh / Girder overlay)

---

### Example 4: GitHub repository viewer — later Phase-3

**Shipped 2026-08-09 (read-only scope) — see [`docs/vela-phase-3-github-viewer.md`](./vela-phase-3-github-viewer.md).**

Read-only viewer (repos, file trees, files, commits, unified diffs, issues, issue comments) shipped as the fourth Phase-3 rewrite. All three infrastructure blockers this rewrite gated on had landed by 2026-08-09; the demo composes them end-to-end:

- ~~Diff-rendering component (adaptable from OSS libraries; not blocking).~~ **Shipped 2026-08-08** — jsdiff-based unified-diff renderer emitting `.diff-add` / `.diff-del` / `.diff-context` class hooks the styling layer selects, optional intra-line word-diff. See [`packages/code-render/`](../packages/code-render/) (`@vela/code-render`). First in-application consumer 2026-08-09 (GitHub-viewer commit view).
- ~~Syntax-highlighting component (adaptable).~~ **Shipped 2026-08-08** — Shiki v1 wrapper with per-theme highlighter caching, lazy per-language grammar loading, plain-text fallback for unknown languages. Same [`packages/code-render/`](../packages/code-render/) package. First in-application consumer 2026-08-09 (GitHub-viewer file view + Markdown fence render).
- ~~Blob / attachment upload for PR comments.~~ **Blob-store WIT + in-memory reference shipped 2026-08-08** — see [`wit/deps/wasmos-blob-store/blob-store.wit`](../wit/deps/wasmos-blob-store/blob-store.wit). A production PR-attachment path would layer a filesystem-backed or S3-shaped provider (follow-up crates) with a D-016 / D-017 policy-wrapping provider gating writes; the six-verb WIT + JS + Rust references are the seams that unblock. First in-application consumer 2026-08-09 (GitHub-viewer file bytes for tree entries + diff-view before/after blobs).

**Write-side deferred.** Issue comment posting, PR creation, code-review threads, and every other authoring surface are deferred until the rich-text editor lands with the Notion / Linear rewrite; the strategy doc's [§3 Example 3](#example-3-notion--linear--jira-style-application--later-phase-3) gates the same rich-text component.

The composition once shipped:

```
<RepositoryPage repo="wasmos"/>
```

directly composes repository metadata, file tree, issues, commits, permissions — but each of those is a distinct dataset query today, so the read-only walkthrough is achievable in a Phase-3 landing that skips the write side (issue comments, PR reviews) until the rich-text infrastructure ships alongside Notion.

---

### Example 5: CMS — later Phase-3

**Shipped 2026-08-09** — see [`docs/vela-phase-3-cms.md`](./vela-phase-3-cms.md). The fifth Phase-3 rewrite; row A3 of [`docs/vela-rich-text-editor.md`](./vela-rich-text-editor.md). First Vela demo whose surface is content authoring rather than content viewing. Article list + block-based editor (`@vela/rich-text`) over an in-memory `wasmos:rich-text-doc` store + drag-drop image upload through `@wasmos/blob-store` + publish workflow gated by the D-017 policy DSL rule. First landing that composes ALL FOUR of the recent authoring-infrastructure landings in one shell (rich-text editor, rich-text-doc, blob-store, write-side dataset). See `examples/vela-cms/` on `:5319`.

Blocked by (all resolved):

- ~~Rich-text editor (shared with Notion).~~ **`@vela/rich-text` shipped 2026-08-09** (A2) — see [`docs/vela-rich-text-editor.md`](./vela-rich-text-editor.md).
- ~~Blob / file upload interface.~~ **Blob-store WIT + in-memory reference shipped 2026-08-08** — see [`wit/deps/wasmos-blob-store/blob-store.wit`](../wit/deps/wasmos-blob-store/blob-store.wit). Media + file uploads for a CMS would consume the six-verb interface (put / put-strict / get / head / delete / list) behind a filesystem or S3-shaped provider; a preview-mode workflow layers a `preview/` key-prefix convention on top.
- ~~Preview / publish workflow modeling.~~ **Publish workflow shipped 2026-08-09** — a `dataset.apply` update on `articles.status`; the JS mirror of `cms.policy`'s `article.publish` rule gates the button; the router navigates to the article's slug URL after the write commits. Preview mode is a documented non-goal for the initial landing (see the plan-doc §Non-goals) — no infrastructure gap prevents a follow-up.

---

### Dropped from the roadmap: Hacker News

HN was originally on this list as "the classic benchmark." It has been removed because its essence — a table of links that reloads on vote — doesn't exercise anything Vela was built to enable. Cloning it plainly wouldn't be a demo of the programming model; adding reactive features to it just to have something to demo produces "HN plus features," not HN. The dashboard and kanban rewrites cover what HN would have showcased (authentication, threading, live counts) inside apps that genuinely need reactivity.

---

## 4. Build Developer Tooling

The ecosystem dies without this.

You need:

### Vela CLI

Something like:

```
vela create myapp
vela dev
vela deploy
vela inspect
```

**Shipped 2026-08-09** — as `@vela/cli` (see `packages/cli/`,
PLAN.md §14.17). Five of the six sketch subcommands land in v0.1:

```
vela create <name> --template <t>   # scaffold from one of seven templates
vela dev                            # thin wrapper around vite dev
vela add <name>                     # append canonical Vela deps
vela inspect                        # text ASCII component graph
vela version
vela init                           # legacy auth-showcase scaffold (§14.4.B)
```

`vela deploy` intentionally didn't land in v0.1 — no deployment
target has stabilised in the ecosystem yet; a future landing will
plug it into Cloudflare Workers / a bare Vite-build S3 upload / etc.

Templates: `minimal | kanban | dashboard | chat | github-viewer |
cms | notion` — each mirrors the shape of the corresponding
`examples/vela-*/` reference implementation.

---

### Component registry

Think:

```
npm + Docker Hub + WASM component registry
```

Example:

```
vela add auth
vela add datatable
vela add terminal
vela add postgres
```

**Shipped 2026-08-09 as an in-repo catalog.** `@vela/cli`'s
`vela add` reads a compiled-in `CATALOG` (see
`packages/cli/src/catalog.ts`) covering `auth`, `passkeys`, `oidc`,
`enterprise-sso`, `dataset`, `datatable`, `router`, `rich-text`,
`rich-text-collab`, `dashboard`, `visualization`, `blob-store`,
`terminal`, `code-render`. Each entry declares the transitive Vela
deps to append to the project's `package.json`. `--install` shells
out to `pnpm install` for the network round-trip; without the flag
it's pure package.json mutation.

`postgres` ships as a documented stub — the DB provider hasn't
landed yet. A real "npm + Docker Hub + WASM component registry"
(fetched manifests, semver ranges, WASM-component-shaped entries) is
future work; v0.1 seeds the shape with a hand-authored catalog.

---

### Visual inspector

This is a huge opportunity.

Imagine browser devtools but for the WasmOS model.

You can see:

```
Application Graph
Dashboard
 |
 +-- Chart Component
 |      |
 |      +-- SQL capability
 |
 +-- User Component
        |
        +-- Identity capability
```

That would immediately communicate the architecture.

**Text `vela inspect` shipped 2026-08-09** as the first step:

```
$ cd examples/vela-kanban && vela inspect
@wasmos/example-vela-kanban
+-- @wasmos/auth  (auth runtime)
|   `-- @vela/identity-local  (identity provider)
+-- @wasmos/dataset  (data primitive)
+-- @vela/auth-reactive  (reactive runtime)
+-- @vela/reactive  (reactive runtime)
`-- @vela/router  (URL binding)
```

The browser-devtools shape sketched above is a separate landing —
same underlying data (dep graph over `@vela/*` + `@wasmos/*`), a
richer projection (component instances + capabilities + open
subscriptions per view). v0.1 delivers the CLI-side text renderer
so the shape of the graph is committed to now; the browser view
plugs in on the same source of truth.

---

## 5. Build "Impossible Today" Examples

The best demos are where Vela makes something that is awkward today trivial.

### Example: Offline-first application

Today:

* service worker
* IndexedDB
* sync logic
* conflict resolution

Vela:

```
<Notes/>
storage:
   local + remote
sync:
   CRDT
```

---

### Example: Collaborative editor

Today:

* websocket server
* operational transforms
* backend coordination

Vela:

```
<Editor/>
actor:
   document-session
state:
   CRDT
```

because you already have:

* Continuity
* Girder
* Zenoh
* Arborist

---

### Example: Personal server

This might be the strongest differentiator.

The application is not:

```
client -> server
```

It is:

```
my application instance
      |
    WasmOS
      |
 browser / cloud / edge
```

The same Vela app can move.

---

## A Realistic Roadmap

### Phase 1 — "Hello Vela"

* component model
* lifecycle
* state
* events
* CSS integration
* browser runtime

### Phase 2 — "Vela Standard Library"

* forms
* tables
* authentication
* filesystem
* charts
* terminal
* **notifications** — shipped 2026-08-09 as [`@wasmos/notifications`](../packages/notifications/) + [`crates/wasmos-notifications/`](../crates/wasmos-notifications/) + [`wit/deps/wasmos-notifications/notifications.wit`](../wit/deps/wasmos-notifications/notifications.wit). Six verbs (`post` / `markRead` / `markAllRead` / `listNotifications` / `deleteNotification` / `subscribe`), in-memory reference + cross-tab BroadcastChannel fan + optional `@vela/reactive` adapter. See §2 "Notifications" above for the worked example and [`PLAN.md §14.17`](../PLAN.md) for the full landing writeup.

### Phase 3 — "Rewrite the Web"

Ordered by infrastructure readiness — the first two rewrites use only what's shipped today; the last three each need additional infrastructure (rich-text editor, blob upload, diff rendering) that has not yet landed. See §3 for the full targeting rationale and [vela-phase-3-analytics-dashboard.md](./vela-phase-3-analytics-dashboard.md) for the first-rewrite plan.

* **analytics / observability dashboard** — first rewrite; needs write-side dataset + routing + full-text search enabler landings, then the app itself. **Shipped 2026-08-08** — see [`docs/vela-phase-3-analytics-dashboard.md`](./vela-phase-3-analytics-dashboard.md).
* **kanban board** — second rewrite; same enablers minus full-text search. **Shipped 2026-08-08** — see [`docs/vela-phase-3-kanban.md`](./vela-phase-3-kanban.md).
* **chat / channel** — third rewrite; highest per-second write density of the three (message send + presence heartbeat + typing indicator + unread bookkeeping), same shipped infrastructure. **Shipped 2026-08-08** — see [`docs/vela-phase-3-chat.md`](./vela-phase-3-chat.md).
* **Notion clone** — ~~later; needs rich-text editor + blob-store WIT.~~ **Shipped 2026-08-09** — see [`docs/vela-phase-3-notion.md`](./vela-phase-3-notion.md). Sixth Phase-3 rewrite. Both single-user (via the CMS Phase-3 rewrite composing the same A2 editor) AND collaborative (via this Notion rewrite composing A2 + a new browser-side Loro-backed provider) paths are covered. Same-origin cross-tab collab via BroadcastChannel; cross-node peer transport (WebRTC / WebTransport per D-010) is a future landing.
* **GitHub viewer** — read-only scope; ~~needs diff-render + syntax-highlight components~~ **shared code-render components shipped 2026-08-08** as `@vela/code-render` (see [`packages/code-render/`](../packages/code-render/)); ~~still needs GitHub-shape data modelling~~ **shipped 2026-08-09** — see [`docs/vela-phase-3-github-viewer.md`](./vela-phase-3-github-viewer.md). Write-side (PR comments, review threads, issue authoring) deferred until the rich-text editor lands with Notion.
* **CMS** — fifth rewrite; first landing that composes rich-text + blob-store + write-side dataset + policy DSL in one shell. **Shipped 2026-08-09** — see [`docs/vela-phase-3-cms.md`](./vela-phase-3-cms.md).

Hacker News was previously on this list; removed because its essence doesn't exercise anything Vela was built for. See §3's "Dropped from the roadmap" note.

### Phase 4 — "The WasmOS Advantage"

* migration
* persistence
* actors
* distributed components
* capability security

---

## The Key Strategic Point

Do not compete with React by making a better React.

React solved:

> "How do I keep UI state synchronized?"

Vela solves:

> "Why do I have a frontend, backend, API, deployment system, and synchronization layer for what is one application?"

The killer demo is probably not a prettier webpage. It is taking a full-stack application that currently requires 20 technologies and showing it collapse into a graph of Vela components running on WasmOS.
