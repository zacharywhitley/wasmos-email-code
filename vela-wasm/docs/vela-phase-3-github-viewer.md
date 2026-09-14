# Phase-3 rewrite plan — GitHub repository viewer (read-only)

**Status:** planning, 2026-08-09
**Depends on:** [D-013](./decisions.md#d-013), [D-014](./decisions.md#d-014), [D-015](./decisions.md#d-015), [D-016](./decisions.md#d-016), [D-017](./decisions.md#d-017), [D-018](./decisions.md#d-018)
**Positions:** [vela-strategy.md §3 Example 4](./vela-strategy.md#example-4-github-repository-viewer--later-phase-3), the fourth Phase-3 rewrite

## Preamble

A GitHub-shaped repository viewer is the fourth Phase-3 rewrite
because it composes two distinct pieces of shared infrastructure
that landed together on 2026-08-08/09 — [`@vela/code-render`](../packages/code-render/)
(the shipped syntax-highlight + unified-diff renderer) and
[`@wasmos/blob-store`](../packages/blob-store/) (the key-addressable
byte store the file-tree entries reference) — on top of the same
`@wasmos/dataset` + `@vela/router` + auth-reactive + D-017 policy
DSL surface every prior Phase-3 rewrite exercised. It's the first
Phase-3 landing whose "the app is impossible without this
infrastructure" story spans TWO fresh landings composed at the same
time — file-tree entries live in the dataset, but the actual bytes
they reference live in the blob-store, and the file-view + diff-view
routes fetch through the blob-store before handing the payload to
`@vela/code-render` for highlight or diff.

**Scope is deliberately READ-ONLY.** Repos, file trees, files,
commits, unified diffs, issues, and issue comments render — none of
them accept authoring or editing. PR review comments, PR creation,
code-review threads, and issue authoring are all deferred until the
[rich-text editor lands](./vela-rich-text-editor.md); the strategy
doc's [§3 Example 3 (Notion / Linear / Jira)](./vela-strategy.md#example-3-notion--linear--jira-style-application--later-phase-3)
gates the same rich-text component and lands first. This landing
proves that the read half of a GitHub-shape application composes
cleanly on the current infrastructure with no new WIT interfaces,
no new packages, and one policy rule for the private-repo gate.

The strategy doc's [§3 preamble](./vela-strategy.md#3-rewrite-famous-web-applications)
frames the criterion: pick rewrites whose essence is what Vela is
for. A repository viewer's essence — subscribed reads over shared
tables (repos / commits / tree entries / issues), capability-gated
row visibility (private repos), byte content behind an addressable
store (blobs), and text-rendering that is theme-aware and
tree-shakable (highlight + diff) — maps 1:1 onto shipped
infrastructure with two fresh components at its heart. Nothing new
to ship infrastructure-wise; the demo composes what's there.

## What a developer sees

Open the demo at `http://localhost:5317/`. The page mounts signed
in as `alice` (member role) by default. You'll see the repo list
chrome: three repositories (two public, one private). Alice can
see the two public repos; the private `wasmos/private-tools` is
absent from her list (deliberately 404-shaped — private repos are
not "there but forbidden", they simply don't exist for
non-collaborators, matching GitHub's real behavior). Five flows
exercise the whole stack end-to-end:

- **(a) Repo landing page renders with file tree + README.** Click
  into `wasmos/vela` → the file tree lists `README.md`, a few
  `.ts`, `.rs`, `.wit` entries, and directories; the README is
  fetched from the blob-store by its `blob_key` and rendered
  inline (headings, paragraphs, and any embedded code blocks the
  Markdown parser detects). The `@wasmos/dataset` `tree_entries`
  subscription drives the tree; `blobStore.get(readmeKey)` fetches
  the bytes; a tiny Markdown-to-HTML pass renders headings +
  paragraphs, with code fences routed through `@vela/code-render`
  `highlight()`.

- **(b) File view renders with syntax highlighting.** Click a
  `.ts` file in the tree → route matches
  `/:owner/:repo/blob/:branch/:path*`; the file content is fetched
  from the blob-store by its `blob_key`; the file's language is
  detected from the path extension; `highlight(text, { language })`
  from `@vela/code-render` returns Shiki-shaped HTML; the file
  view injects it. `.rs`, `.wit`, `.md`, `.json` all detect
  through the same table.

- **(c) Commit view renders a unified diff with word-diff.**
  Click a commit → route matches `/:owner/:repo/commit/:sha`; for
  each changed path the viewer fetches parent-blob + current-blob
  from the blob-store, calls `diff(before, after, { language,
  wordDiff: true })` from `@vela/code-render`, and injects the
  colored diff HTML. `.diff-add` / `.diff-del` / `.diff-context`
  class hooks (from the shared package) drive the coloring. The
  first commit in the history shows only the added file (no
  parent blob to diff against).

- **(d) Issue view renders a comment thread.** Click an issue
  from `/:owner/:repo/issues` → route matches
  `/:owner/:repo/issues/:number`; issue body + comments render as
  Markdown → HTML with embedded code fences routed through
  `@vela/code-render`'s `highlight()` for language-tagged blocks.
  The comment thread orders by `created_at`; author + timestamp
  render above each comment body.

- **(e) Private repo requires the "collaborator" relation.**
  Navigate directly to `/wasmos/private-tools` as alice (not a
  collaborator) → the page shows the same "repository not found or
  you don't have access" state a genuinely-missing repo would
  produce (deliberately 404-shaped per GitHub's UX; not-found ≡
  unauthorized). Sign in as `carol` (the sole collaborator) via
  the top-of-page button → same navigation renders the repo,
  file tree, and all subroutes normally. The rule is one line in
  `examples/vela-github-viewer/policy/github-viewer.policy`; the
  JS-side check reads verbatim from that source of truth.

## Components

Enumerating what this composes. **Every dependency is already
shipped;** no infrastructure gaps.

- **`@vela/code-render`** (shipped 2026-08-09) — `highlight()` +
  `diff()`. Language auto-detected from path extension for both;
  `github-dark` theme by default; per-language grammar chunks
  lazy-load on first use. The file view + diff view are the first
  in-application composition; the code-render-demo example is a
  fixture-only exercise.
- **`@wasmos/blob-store`** (shipped 2026-08-08) — `createInMemoryBlobStore()`
  wraps the in-memory reference. Every file's bytes live under a
  `blob_key` looked up from `tree_entries`. The seed loader
  `put()`s every entry at boot; the file view + diff view fetch
  through `blobStore.get(key)`, mirroring what a filesystem-backed
  or S3-shaped provider would do behind the same interface.
- **`@wasmos/dataset`** — six `createMockDataset` handles behind
  a `resolve(table)` seam: `repos`, `refs`, `commits`,
  `tree_entries`, `issues`, `issue_comments`, `repo_collaborators`.
  Subscribe fans deltas to every render; the demo is read-only so
  the `apply` write side is not exercised (that landing's shape is
  proven by kanban + chat).
- **`@vela/reactive`** — `derive` + `effect` for the sidebar
  filter + repo-visibility gate. No cross-doc sync in this demo —
  read-only, no cross-tab writes to fan.
- **`@vela/auth-reactive`** — `principalCell` + `roleCell` gate
  the visible-repo list + the private-repo access check. Same
  fake in-page runtime the sibling demos use.
- **`@vela/router`** — six route patterns spanning the read-only
  navigation graph:
  - `/` — repo list (visible-to-principal filter)
  - `/:owner/:repo` — repo landing (file tree + README render)
  - `/:owner/:repo/blob/:branch/:path*` — file view
  - `/:owner/:repo/commit/:sha` — commit diff view
  - `/:owner/:repo/issues` — issue list
  - `/:owner/:repo/issues/:number` — single issue with comment
    thread
- **`@vela/identity-local`** — dependency-only in this landing;
  the demo's fake in-page runtime matches the same shape the swap
  a real deployment would use.
- **`@wasmos/auth`** — the `Principal` shape the runtime consumes.
- **`crates/wasmos-policy`** — the DSL the repo-access rule is
  authored in. The `.policy` file lives in the example tree; the
  JS-side runtime hard-codes the equivalent evaluation because
  there is no JS-side policy runtime yet (see Non-goals) — same
  pattern kanban + chat sanctioned.

## Data model

The viewer runs a mock provider — same shape as kanban's / chat's,
one `createMockDataset` handle per table wrapped by a
`resolve(table)` seam. Seven tables live in the dataset, plus the
blob-store carries the file content bytes. Sketched as a DuckDB
fixture:

```
repos
  id                TEXT PRIMARY KEY
  owner             TEXT
  name              TEXT
  visibility        TEXT   -- 'public' | 'private'
  default_branch    TEXT
  description       TEXT

refs
  repo_id           TEXT
  name              TEXT   -- 'main', 'v1.0', etc.
  kind              TEXT   -- 'branch' | 'tag'
  head_sha          TEXT
  -- (repo_id, name) forms the effective key

commits
  sha               TEXT PRIMARY KEY
  repo_id           TEXT
  parent_sha        TEXT   -- '' for initial commit
  author_id         TEXT
  message           TEXT
  ts                TEMPORAL

tree_entries
  repo_id           TEXT
  sha               TEXT   -- the tree SHA (commit's tree or a subtree)
  path              TEXT   -- e.g. 'README.md', 'src/main.rs'
  type              TEXT   -- 'blob' | 'tree'
  blob_key          TEXT   -- key into the blob-store when type='blob'
  -- (repo_id, sha, path) forms the effective key

issues
  id                TEXT PRIMARY KEY
  repo_id           TEXT
  number            INTEGER
  title             TEXT
  body              TEXT
  author_id         TEXT
  state             TEXT   -- 'open' | 'closed'
  created_at        TEMPORAL

issue_comments
  id                TEXT PRIMARY KEY
  issue_id          TEXT
  author_id         TEXT
  body              TEXT
  created_at        TEMPORAL

repo_collaborators
  repo_id           TEXT
  user_id           TEXT
  -- (repo_id, user_id) forms the effective key
```

Seed rows: 3 users (`alice`, `bob` — members; `carol` — admin),
3 repos (`wasmos/vela` and `wasmos/kernel` public;
`wasmos/private-tools` private, carol the sole collaborator),
1-2 branches per repo, ~8-15 commits per repo with parent SHAs
threading a linear history, ~10-20 tree entries per repo
(README.md + a handful of `.ts` / `.rs` / `.wit` files + one or
two files with paired commit-to-commit changes to exercise the
diff view), 4-6 issues across the public repos with 2-4 comments
each. The blob-store carries the actual file contents (README
Markdown text, source code) keyed by `<repo_id>/<sha>/<path>` —
seeded at boot by the loader.

**The blob-store is the source of truth for file contents.**
`tree_entries.blob_key` references into it; the file view + diff
view fetch through `blobStore.get(key)`, not through the dataset.
This preserves the shape a production deployment would take —
`@wasmos/dataset` for structured relational rows, `@wasmos/blob-store`
for opaque byte payloads.

## Policy

The private-repo access rule — the one D-017 rule this landing
enforces. Full source lives at `examples/vela-github-viewer/policy/github-viewer.policy`:

```
policy "github-viewer" version "0.1.0" {
    # Anyone can read public repos; private repos require the
    # caller to be a listed collaborator.
    # `principal.collaborator_repos` is a caller-populated list
    # facet materialized from the `repo_collaborators` dataset
    # table at sign-in.
    allow repo.read(repo)
        if action.target_visibility == "public"
        or action.target_repo in principal.collaborator_repos

    # Reading any subresource of a repo transitively requires the
    # repo itself to be readable. The runtime packs the containing
    # repo id into action.target_repo before evaluation.
    allow issue.read(issue)
        if action.target_visibility == "public"
        or action.target_repo in principal.collaborator_repos

    allow commit.read(commit)
        if action.target_visibility == "public"
        or action.target_repo in principal.collaborator_repos

    allow file.read(file)
        if action.target_visibility == "public"
        or action.target_repo in principal.collaborator_repos
}
```

The runtime consults this rule client-side on every route
navigation. Because there is no shipped JS-side policy runtime,
the demo hard-codes the equivalent evaluation in `src/main.mjs`
with a comment pointing at the `.policy` file as the source of
truth we'd compile from once the JS-side policy runtime lands.
Same pattern kanban + chat sanctioned.

**Deliberate 404-shape.** A denied `repo.read` produces the same
"repository not found or you don't have access" empty state a
genuinely-nonexistent repo id would produce — the UI doesn't
distinguish nonexistent from unauthorized, matching GitHub's
real behavior (which prevents an attacker from enumerating the
existence of private repos by URL-guessing).

## Success criteria

The Phase-3 GitHub-viewer rewrite is done when three concrete
assertions hold end-to-end:

1. **File view renders with syntax highlighting.** Navigate to
   `/wasmos/vela/blob/main/src/main.ts` → the file bytes are
   fetched from the blob-store via `blobStore.get(...)` → the
   text is passed to `@vela/code-render`'s `highlight(text, {
   language: "typescript" })` → the rendered HTML contains
   Shiki's per-token `<span style="color:...">` markers under a
   `.shiki` wrapper.

2. **Commit view renders the unified diff correctly.** Navigate
   to `/wasmos/vela/commit/<sha>` for a commit that touches a
   file with a paired parent blob → both blobs are fetched → the
   diff HTML contains `.diff-add` and `.diff-del` class markers
   on the expected changed lines, and `.diff-context` markers on
   unchanged surrounding lines. `wordDiff: true` composes intra-
   line word runs (`.diff-word-add` / `.diff-word-del`).

3. **Private repo shows a 404-like empty state for non-collaborators.**
   Navigate to `/wasmos/private-tools` as `alice` (not a
   collaborator) → the page shows the "repository not found or
   you don't have access" empty state; NOT a distinct "you don't
   have access" toast. Sign in as `carol` (the sole
   collaborator) → same navigation renders the repo landing,
   file tree, and all subroutes normally.

## Non-goals

- **No editing.** Issue creation, issue comment posting, PR
  creation, PR review comments, code review threads, and every
  other write path against a repo — all deferred until the
  [rich-text editor lands](./vela-rich-text-editor.md). This
  demo is read-only.
- **No forking, no starring, no watching.** No user-relationship
  actions against repos. Fork would need a full copy of the
  repo's dataset + blob-store contents; starring would need a
  `stars` table. Both are trivial follow-ups but out of scope
  here.
- **No CI status display.** No build badges, no PR check
  aggregates, no Actions runs. A shipped WasmOS observability
  shell (§Phase-4 in the strategy doc) is the natural home for
  the status surface.
- **No repository search.** Cross-repo full-text search needs
  the D-018 full-text-search enabler landing that hasn't shipped
  for the browser context. Same gap chat had for message search.
- **No notifications.** No unread issue-comment counter, no
  cross-tab notification fan-out. The read-only scope makes
  notifications a low-value addition here.
- **No wiki, no GitHub Pages, no Discussions.** All are their own
  document surfaces GitHub layered on top; each is its own future
  demo shape.
- **No new WIT interfaces.** Everything composes on shipped
  interfaces — `wasmos:dataset` (read side only), `wasmos:blob-store`,
  `wasmos:auth/identity`. Same discipline the prior Phase-3
  landings committed to.
- **No new packages.** All under `examples/vela-github-viewer/`
  plus this plan doc + a docs sweep. The strategy commits to
  demonstrating what the shipped surface can already do.
- **No JS-side policy runtime.** The `.policy` file lives in the
  example tree as the source of truth; the JS evaluation is
  hard-coded with a `TODO: swap for compiled record once the JS-
  side policy runtime lands` marker. Same rationale kanban +
  chat gave.

## Cross-links

- [vela-strategy.md §3 Example 4](./vela-strategy.md#example-4-github-repository-viewer--later-phase-3) —
  the sketch this plan makes concrete.
- [vela-strategy.md §3 preamble](./vela-strategy.md#3-rewrite-famous-web-applications) —
  the "choose rewrites whose essence is what Vela is for"
  rationale.
- [vela-phase-3-analytics-dashboard.md](./vela-phase-3-analytics-dashboard.md) —
  the first Phase-3 rewrite; this plan doc mirrors its shape.
- [vela-phase-3-kanban.md](./vela-phase-3-kanban.md) — the
  second Phase-3 rewrite; parallel plan doc.
- [vela-phase-3-chat.md](./vela-phase-3-chat.md) — the third
  Phase-3 rewrite; parallel plan doc.
- [vela-rich-text-editor.md](./vela-rich-text-editor.md) — the
  infrastructure gating the write-side follow-up (issue comment
  posting, PR review comments).
- [`packages/code-render/README.md`](../packages/code-render/README.md) —
  the `highlight()` + `diff()` surface the file view + commit
  view consume.
- [`packages/blob-store/src/blob-store.ts`](../packages/blob-store/src/blob-store.ts) —
  the six-verb byte store the file contents live in.
- [`packages/dataset/README.md`](../packages/dataset/README.md) —
  the subscribe + query surface every table read flows through.
- [`packages/router/README.md`](../packages/router/README.md) —
  URL ↔ view mapping (six patterns in this demo).
- [D-017 policy DSL](./decisions.md#d-017) — the DSL the private-
  repo rule is authored in.
- [D-018 D3 integration](./decisions.md#d-018) — the read-side
  dataset landing every table subscription flows through.
- [PLAN.md §14.10 @vela/code-render](../PLAN.md#1410-velacode-render-syntax--diff--shipped-2026-08-08) —
  the shared syntax + diff renderer this demo is the first in-
  application consumer of.
- [PLAN.md §14.9 wasmos:blob-store](../PLAN.md#149-wasmosblob-store-wit--in-memory-reference--shipped-2026-08-08) —
  the shared byte store this demo is the first in-application
  consumer of.
