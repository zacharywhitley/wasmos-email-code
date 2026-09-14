# `@wasmos/example-vela-github-viewer`

Phase-3 read-only GitHub-viewer end-to-end demo — the **fourth
Phase-3 rewrite** per
[`docs/vela-phase-3-github-viewer.md`](../../docs/vela-phase-3-github-viewer.md).
First landing composing both the 2026-08-08 blob-store landing and
the 2026-08-09 `@vela/code-render` landing together, on top of the
already-shipped `@wasmos/dataset` + `@vela/router` + auth-reactive
+ D-017 policy DSL surface.

## What runs

- **Vite dev server on `:5317`.** No backend, no wasm, no real IdP.
- **Three repos, three fake users, ~21 seed commits, 6 tree entries
  in the flagship `wasmos/vela` repo.** Seed rows live under `seed/`
  as plain JSON: `users.json` (3), `repos.json` (3),
  `refs.json` (3), `commits.json` (21), `tree-entries.json` (12),
  `commit-changes.json` (4), `issues.json` (5),
  `issue-comments.json` (8), `repo-collaborators.json` (1),
  `blobs.json` (18).
- **Mock `Dataset` provider** — one `createMockDataset` handle per
  table (eight tables total: `users`, `repos`, `refs`, `commits`,
  `tree_entries`, `issues`, `issue_comments`, `repo_collaborators`)
  wrapped by a `resolve(table)` seam. Read-only — no writes to fan,
  no BroadcastChannel transport (unlike kanban / chat).
- **In-memory `BlobStore`** — a fresh
  `createInMemoryBlobStore()` seeded from `seed/blobs.json` at boot.
  Every file's bytes live under a `blob_key` looked up from
  `tree_entries`; the file view + diff view fetch through
  `blobStore.get(key)`. Blob keys follow the convention
  `<repo_id>@<sha>/<path>`.
- **In-page fake `AuthRuntime`** — three hardcoded users satisfying
  the same `{ getPrincipal, subscribe }` shape `@vela/auth-reactive`
  accepts. `alice` and `bob` are members; `carol` is admin and the
  sole collaborator on `wasmos/private-tools`.

## Run it

```sh
# From the repo root — build the peer packages first.
pnpm install
pnpm -F @wasmos/protocol build
pnpm -F @wasmos/dataset build
pnpm -F @wasmos/blob-store build
pnpm -F @vela/code-render build
pnpm -F @vela/reactive build
pnpm -F @vela/router build
pnpm -F @vela/auth-reactive build
pnpm -F @wasmos/auth build
pnpm -F @vela/identity-local build

# Then boot the demo.
pnpm -F @wasmos/example-vela-github-viewer dev
# → http://localhost:5317/
```

`pnpm start` and `pnpm dev` are aliases. `pnpm build` produces a
production bundle in `dist/`.

## What a developer sees

Open `http://localhost:5317/`. The page mounts signed in as
`alice` (member) by default. You'll see two repos in the list —
`wasmos/vela` and `wasmos/kernel` (both public). The private
`wasmos/private-tools` repo is absent because alice is not a
collaborator; it's deliberately hidden (404-shape — not-found
equals unauthorized, matching GitHub's UX).

Per the plan doc's [`§What a developer sees`](../../docs/vela-phase-3-github-viewer.md#what-a-developer-sees),
five flows exercise the whole stack end-to-end:

### (a) Repo landing page renders with file tree + README

Click `wasmos/vela` → the URL becomes `/wasmos/vela` (via
`@vela/router.navigate`); the file tree shows every entry at the
`main` branch's HEAD SHA (`README.md`, `src/greet.ts`,
`src/reactive/derive.ts`, `src/router/router.ts`,
`src/code-render/index.ts`, `wit/auth.wit`). The README fetch is:

```js
const { bytes } = await blobStore.get(readmeEntry.blob_key);
const text = new TextDecoder().decode(bytes);
container.innerHTML = await renderMarkdownToHtml(text);
```

The tiny Markdown renderer supports headings, paragraphs, lists,
inline code, and fenced code blocks. Fences with a language tag
run through `@vela/code-render`'s `highlight()`.

Below the tree + README is a compact recent-commits list and an
Issues link so both subroutes are one click away.

### (b) File view renders with syntax highlighting

Click any entry in the tree. The URL becomes
`/wasmos/vela/blob/main/src/greet.ts` (or similar); the router's
`*path` catch-all captures the multi-segment path suffix. The file
bytes are fetched from the blob-store; the language is detected
from the path extension via `detectLanguageFromPath()`; the text
is passed to `highlight()`:

```js
const html = await highlight(text, {
    language: "typescript",
    theme: "github-dark",
});
container.innerHTML = html;
```

The rendered HTML contains Shiki's per-token `<span
style="color:...">` markers under a `.shiki` wrapper. Different
extensions load different grammars lazily (Shiki v1's per-language
chunking) — visiting a `.rs` file after a `.ts` file loads the
Rust grammar on demand.

### (c) Commit view renders a unified diff with word-diff

Click a commit from the recent-commits list, or navigate directly
to `/wasmos/vela/commit/vela-c004`. The viewer looks up the changes
for that commit from the `commit_changes` seed table, fetches the
before + after blobs from the blob-store for each changed path,
and calls:

```js
const html = await diff(beforeText, afterText, {
    language: "typescript",
    theme: "github-dark",
    context: 3,
    wordDiff: true,
});
```

The rendered HTML contains `.diff-add` / `.diff-del` / `.diff-context`
class hooks; the CSS in `index.html` paints them green / red /
none. `wordDiff: true` layers intra-line `.diff-word-add` /
`.diff-word-del` runs where jsdiff detects paired removed/added
word boundaries.

Try `/wasmos/vela/commit/vela-c004` — it modifies `src/greet.ts`
from a string-concat implementation to a template-literal
implementation. The line diff shows the whole `return` statement
lit up; the word-diff picks out `"Hello, " + name + "!"` vs
`` `Hello, ${name}!` `` at the intra-line level.

### (d) Issue view renders a comment thread

Click Issues from the repo landing, or navigate directly to
`/wasmos/vela/issues`. The list shows every issue for that repo,
sorted by number; the state badge (open / closed) tints per
issue. Click one to open the single-issue view at
`/wasmos/vela/issues/1` — issue body + comment thread, each
rendered as Markdown → HTML with embedded code fences preserved
in `<pre>` blocks.

### (e) Private repo requires the "collaborator" relation

Try navigating directly to `/wasmos/private-tools` while signed
in as alice. The page shows:

> Repository not found
>
> The repository you're looking for doesn't exist, or you don't
> have access.

Same empty state a genuinely-nonexistent repo id would produce.
Now click **"Sign in as carol (admin, private-tools collaborator)"**
at the top of the page. Carol IS in the collaborator table for
`private-tools`. Navigate to `/wasmos/private-tools` again —
the repo renders normally, tree + README + subroutes all
accessible.

The rule lives at [`policy/github-viewer.policy`](./policy/github-viewer.policy):

```
allow repo.read(repo)
    if action.target_visibility == "public"
    or action.target_repo in principal.collaborator_repos
```

Because there's no shipped JS-side policy runtime yet, the JS-side
check in `src/main.mjs` `evaluateRepoRead` hard-codes the same
predicate with a `TODO` marker pointing at the `.policy` file.
Same pattern kanban + chat sanction. When a `@vela/policy`
compiled-record consumer lands, the JS function becomes a two-line
call into it and the `.policy` file becomes the sole authoring
surface.

## Bundle size

Vite production build (`pnpm build`) — measured 2026-08-09 in the
worktree. The Shiki grammar + theme chunks Shiki v1 loads lazily
dominate the total when a viewer navigates through several files
in different languages; the SHELL (loaded on cold boot before any
grammar) is what the ≤50 KB gzipped target covers.

| Asset | Notes |
|-------|-------|
| `dist/index.html` | Shell HTML + inline CSS. |
| `dist/assets/index-*.js` | App entry (main.mjs + demo-data.mjs). Includes @wasmos/dataset, @wasmos/blob-store, @vela/router glue. |
| `dist/assets/@vela_code-render-*.js` | Code-render barrel. Shiki v1's core + jsdiff. This is the dominant chunk. |
| Per-language grammars | Loaded on-demand — first visit to a `.ts` file pulls `typescript.mjs`, first visit to a `.rs` file pulls `rust.mjs`, etc. Each is a few tens of KB gzipped. |

**Shell target: ≤50 KB gzipped.** Actual size is recorded in the
landing note (`PLAN.md §14.11`) after the verifying build. The
code-render index chunk dominates and is shared across every view
(file + diff + Markdown-fence render); per-language grammars only
load when a file of that language is actually viewed.

## Non-goals for this landing

Per the plan doc's [`§Non-goals`](../../docs/vela-phase-3-github-viewer.md#non-goals),
none of the following ship here:

- Any editing surface — PR creation, issue authoring, comment
  posting, code review threads (deferred until the rich-text editor
  lands with the Notion / Linear rewrite).
- Forking, starring, watching.
- CI status display (Phase-4 observability shell territory).
- Cross-repo search (needs D-018 full-text-search enabler).
- Notifications, wiki, GitHub Pages, Discussions.
- A JS-side policy runtime.

## Deferred / follow-ups tracked against this demo

### JS-side policy runtime

Same story as kanban + chat. The `.policy` file is the source of
truth; the JS check in `evaluateRepoRead` is a hand-authored
mirror. A `@vela/policy` package that compiles the DSL to a
JS-side authorization-record consumer would replace the hand-
authored check with a `policy.check("repo.read", { target_repo,
target_visibility }, principal)` call.

### Real dataset provider + real blob-store provider

The demo ships an in-memory mock provider for both. A production
deployment would swap:

- `@wasmos/dataset`'s mock provider for a `duckdb-wasm` /
  IndexedDB-backed provider satisfying the same `Dataset`
  interface with zero runtime change.
- `@wasmos/blob-store`'s in-memory reference for a filesystem-
  backed / S3-shaped provider (each landing its own follow-up
  crate), optionally wrapped in a policy-gating provider integrated
  with D-016 / D-017 for per-blob authorization.

Both swaps are caller-side changes; the demo's render logic never
touches the concrete provider implementation.

### `@vela/identity-local` swap-in

Same shape as kanban / chat / dashboard. Fake in-page runtime
today; the same `{ getPrincipal, subscribe }` shape
`principalCell` accepts. A real deployment stands up the axum
backend and calls `createLocalProvider()` + `installAuth`.

### Write-side integration

Once the rich-text editor lands, this same shell composes an issue
comment surface + a PR review comment surface by adding `apply`-
shaped mutations to `issue_comments` (already a table in the
dataset) + a new `pull_requests` + `pull_request_reviews` table.
No new WIT — the same `wasmos:dataset` + `wasmos:auth` +
`wasmos:blob-store` interfaces cover the write half.

## Playwright

`tests/browser/vela-github-viewer.spec.ts` — one spec walking the
golden path (mount as alice → repo list filtered to publics →
navigate `wasmos/vela` → tree + README visible → click a `.ts`
file → syntax-highlighted code renders → navigate a specific
commit → diff hunks render with add/del class markers → navigate
`/wasmos/private-tools` as alice → not-found empty state → sign
in as carol → same navigation renders normally).

Runs via the standard browser matrix:

```sh
# From tests/browser/
TEST_SPECS=vela-github-viewer pnpm exec playwright test --project=chromium
```

Local `pnpm exec playwright test` OOMs match the D-019 JSPI landing
and the vela-kanban / vela-chat / vela-dashboard landing shape
(`exit 137` on the same test agent). Direct `chromium.launch()`
probing bypasses the runner and confirms every flow works.

## File tour

```
examples/vela-github-viewer/
├── README.md                       ← you are here
├── package.json
├── vite.config.mjs
├── index.html                      ← auth chrome + #main pane + CSS
├── policy/
│   └── github-viewer.policy        ← private-repo rule (source of truth)
├── seed/
│   ├── users.json                  ← 3 rows
│   ├── repos.json                  ← 3 rows
│   ├── refs.json                   ← 3 rows
│   ├── commits.json                ← 21 rows
│   ├── tree-entries.json           ← 12 rows
│   ├── commit-changes.json         ← 4 rows
│   ├── issues.json                 ← 5 rows
│   ├── issue-comments.json         ← 8 rows
│   ├── repo-collaborators.json     ← 1 row
│   └── blobs.json                  ← 18 blobs (README, .ts, .rs, .wit)
└── src/
    ├── main.mjs                    ← boot: subscribe, route, render six views
    └── demo-data.mjs               ← 8 mock datasets + blob-store seeder + lang detect
```

## Cross-links

- [Phase-3 GitHub-viewer plan](../../docs/vela-phase-3-github-viewer.md) —
  full landing plan + success criteria.
- [Phase-3 kanban plan](../../docs/vela-phase-3-kanban.md) — the
  sibling this demo's shape partially mirrors.
- [Phase-3 chat plan](../../docs/vela-phase-3-chat.md) — the
  sibling this demo's shape partially mirrors.
- [Phase-3 dashboard plan](../../docs/vela-phase-3-analytics-dashboard.md) —
  the first Phase-3 rewrite.
- [`@vela/code-render` README](../../packages/code-render/README.md) —
  the `highlight()` + `diff()` surface consumed by the file +
  commit views.
- [`@wasmos/blob-store` runtime](../../packages/blob-store/src/blob-store.ts) —
  the six-verb byte store the file contents live in.
- [D-017 policy DSL](../../docs/decisions.md#d-017) — the DSL
  the `.policy` file is authored in.
- [D-018 D3 integration](../../docs/decisions.md#d-018) — the
  read-side dataset landing every table subscription flows
  through.
