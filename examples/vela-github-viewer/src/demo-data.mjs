// examples/vela-github-viewer/src/demo-data.mjs
//
// The GitHub-viewer demo's dataset + blob-store providers. Serves
// seven relational tables (users, repos, refs, commits, tree_entries,
// issues, issue_comments, repo_collaborators) via one
// `createMockDataset` handle per table (behind one `resolve(table)`
// seam), plus a `createInMemoryBlobStore()` instance seeded with the
// file contents from `seed/blobs.json` at boot.
//
// Read-only: the demo never issues `dataset.apply`. Nothing to fan
// across tabs, so no BroadcastChannel transport wrapper (unlike
// kanban / chat, which fan `apply` results). Reads flow through
// `subscribe` + `query` from `@wasmos/dataset`; file bytes flow
// through `blobStore.get(key)` from `@wasmos/blob-store`.

import { createMockDataset } from "@wasmos/dataset/mock";
import { createInMemoryBlobStore } from "@wasmos/blob-store";

// ---------------------------------------------------------------------------
// Cell helpers — wire shape @wasmos/dataset consumes for rows +
// parameter binds.
// ---------------------------------------------------------------------------
const str = (val) => ({ tag: "string-cell", val });
const num = (val) => ({ tag: "number-cell", val });
const tsc = (isoOrMs) => ({
    tag: "temporal-cell",
    val: BigInt(
        typeof isoOrMs === "number"
            ? isoOrMs
            : Date.parse(isoOrMs),
    ),
});
const row = (...cells) => ({ cells });

// ---------------------------------------------------------------------------
// Column schemas — kept in sync with docs/vela-phase-3-github-viewer.md
// §"Data model". Column order matters — the `subscribe` callers index
// cells by position (via the column-name lookup baked into
// createMockDataset).
// ---------------------------------------------------------------------------
const COLS_USERS = [
    { name: "id", type: { tag: "string-type" } },
    { name: "display_name", type: { tag: "string-type" } },
    { name: "role", type: { tag: "string-type" } },
];
const COLS_REPOS = [
    { name: "id", type: { tag: "string-type" } },
    { name: "owner", type: { tag: "string-type" } },
    { name: "name", type: { tag: "string-type" } },
    { name: "visibility", type: { tag: "string-type" } },
    { name: "default_branch", type: { tag: "string-type" } },
    { name: "description", type: { tag: "string-type" } },
];
const COLS_REFS = [
    { name: "repo_id", type: { tag: "string-type" } },
    { name: "name", type: { tag: "string-type" } },
    { name: "kind", type: { tag: "string-type" } },
    { name: "head_sha", type: { tag: "string-type" } },
];
const COLS_COMMITS = [
    { name: "sha", type: { tag: "string-type" } },
    { name: "repo_id", type: { tag: "string-type" } },
    { name: "parent_sha", type: { tag: "string-type" } },
    { name: "author_id", type: { tag: "string-type" } },
    { name: "message", type: { tag: "string-type" } },
    { name: "ts", type: { tag: "temporal-type" } },
];
const COLS_TREE_ENTRIES = [
    { name: "repo_id", type: { tag: "string-type" } },
    { name: "sha", type: { tag: "string-type" } },
    { name: "path", type: { tag: "string-type" } },
    { name: "type", type: { tag: "string-type" } },
    { name: "blob_key", type: { tag: "string-type" } },
];
const COLS_ISSUES = [
    { name: "id", type: { tag: "string-type" } },
    { name: "repo_id", type: { tag: "string-type" } },
    { name: "number", type: { tag: "number-type" } },
    { name: "title", type: { tag: "string-type" } },
    { name: "body", type: { tag: "string-type" } },
    { name: "author_id", type: { tag: "string-type" } },
    { name: "state", type: { tag: "string-type" } },
    { name: "created_at", type: { tag: "temporal-type" } },
];
const COLS_ISSUE_COMMENTS = [
    { name: "id", type: { tag: "string-type" } },
    { name: "issue_id", type: { tag: "string-type" } },
    { name: "author_id", type: { tag: "string-type" } },
    { name: "body", type: { tag: "string-type" } },
    { name: "created_at", type: { tag: "temporal-type" } },
];
const COLS_REPO_COLLABORATORS = [
    { name: "repo_id", type: { tag: "string-type" } },
    { name: "user_id", type: { tag: "string-type" } },
];

// ---------------------------------------------------------------------------
// Row constructors — lift JSON seed objects into Row shape.
// ---------------------------------------------------------------------------
function userRow(u) {
    return row(str(u.id), str(u.display_name), str(u.role));
}
function repoRow(r) {
    return row(
        str(r.id),
        str(r.owner),
        str(r.name),
        str(r.visibility),
        str(r.default_branch),
        str(r.description ?? ""),
    );
}
function refRow(r) {
    return row(str(r.repo_id), str(r.name), str(r.kind), str(r.head_sha));
}
function commitRow(c) {
    return row(
        str(c.sha),
        str(c.repo_id),
        str(c.parent_sha ?? ""),
        str(c.author_id),
        str(c.message),
        tsc(c.ts),
    );
}
function treeEntryRow(t) {
    return row(
        str(t.repo_id),
        str(t.sha),
        str(t.path),
        str(t.type),
        str(t.blob_key ?? ""),
    );
}
function issueRow(i) {
    return row(
        str(i.id),
        str(i.repo_id),
        num(i.number),
        str(i.title),
        str(i.body),
        str(i.author_id),
        str(i.state),
        tsc(i.created_at),
    );
}
function issueCommentRow(c) {
    return row(
        str(c.id),
        str(c.issue_id),
        str(c.author_id),
        str(c.body),
        tsc(c.created_at),
    );
}
function repoCollaboratorRow(r) {
    return row(str(r.repo_id), str(r.user_id));
}

// ---------------------------------------------------------------------------
// Row readers — turn a Row back into a JS-friendly object. Renderers
// consume these; keeping the readers here means the render side never
// touches raw cell tags.
// ---------------------------------------------------------------------------
export function readUserRow(r) {
    const [id, displayName, role] = r.cells;
    return { id: id.val, display_name: displayName.val, role: role.val };
}
export function readRepoRow(r) {
    const [id, owner, name, visibility, defaultBranch, description] = r.cells;
    return {
        id: id.val,
        owner: owner.val,
        name: name.val,
        visibility: visibility.val,
        default_branch: defaultBranch.val,
        description: description.val,
    };
}
export function readRefRow(r) {
    const [repoId, name, kind, headSha] = r.cells;
    return {
        repo_id: repoId.val,
        name: name.val,
        kind: kind.val,
        head_sha: headSha.val,
    };
}
export function readCommitRow(r) {
    const [sha, repoId, parentSha, authorId, message, ts] = r.cells;
    return {
        sha: sha.val,
        repo_id: repoId.val,
        parent_sha: parentSha.val,
        author_id: authorId.val,
        message: message.val,
        ts: Number(ts.val),
    };
}
export function readTreeEntryRow(r) {
    const [repoId, sha, path, type, blobKey] = r.cells;
    return {
        repo_id: repoId.val,
        sha: sha.val,
        path: path.val,
        type: type.val,
        blob_key: blobKey.val,
    };
}
export function readIssueRow(r) {
    const [id, repoId, number, title, body, authorId, state, createdAt] = r.cells;
    return {
        id: id.val,
        repo_id: repoId.val,
        number: Number(number.val),
        title: title.val,
        body: body.val,
        author_id: authorId.val,
        state: state.val,
        created_at: Number(createdAt.val),
    };
}
export function readIssueCommentRow(r) {
    const [id, issueId, authorId, body, createdAt] = r.cells;
    return {
        id: id.val,
        issue_id: issueId.val,
        author_id: authorId.val,
        body: body.val,
        created_at: Number(createdAt.val),
    };
}
export function readRepoCollaboratorRow(r) {
    const [repoId, userId] = r.cells;
    return { repo_id: repoId.val, user_id: userId.val };
}

// ---------------------------------------------------------------------------
// The provider. Wraps eight independent createMockDataset handles
// behind a `get(table)` seam. No BroadcastChannel — read-only demo,
// nothing to fan.
// ---------------------------------------------------------------------------
export function createGithubProvider(seed) {
    const handles = {
        users: createMockDataset({
            tableName: "users",
            columns: COLS_USERS,
            rows: seed.users.map(userRow),
        }),
        repos: createMockDataset({
            tableName: "repos",
            columns: COLS_REPOS,
            rows: seed.repos.map(repoRow),
        }),
        refs: createMockDataset({
            tableName: "refs",
            columns: COLS_REFS,
            rows: seed.refs.map(refRow),
        }),
        commits: createMockDataset({
            tableName: "commits",
            columns: COLS_COMMITS,
            rows: seed.commits.map(commitRow),
        }),
        tree_entries: createMockDataset({
            tableName: "tree_entries",
            columns: COLS_TREE_ENTRIES,
            rows: seed.treeEntries.map(treeEntryRow),
        }),
        issues: createMockDataset({
            tableName: "issues",
            columns: COLS_ISSUES,
            rows: seed.issues.map(issueRow),
        }),
        issue_comments: createMockDataset({
            tableName: "issue_comments",
            columns: COLS_ISSUE_COMMENTS,
            rows: seed.issueComments.map(issueCommentRow),
        }),
        repo_collaborators: createMockDataset({
            tableName: "repo_collaborators",
            columns: COLS_REPO_COLLABORATORS,
            rows: seed.repoCollaborators.map(repoCollaboratorRow),
        }),
    };

    return {
        get(table) {
            const h = handles[table];
            if (!h) {
                throw new Error(
                    `github-viewer provider: unknown table ${JSON.stringify(table)}`,
                );
            }
            return h.dataset;
        },
    };
}

// ---------------------------------------------------------------------------
// Blob-store seeder — pumps every entry in seed/blobs.json into a
// fresh createInMemoryBlobStore(). The file view + diff view read
// through this handle.
// ---------------------------------------------------------------------------
export async function createSeededBlobStore(blobs) {
    const store = createInMemoryBlobStore();
    const encoder = new TextEncoder();
    for (const b of blobs) {
        await store.put({
            key: b.key,
            contentType: b.content_type,
            bytes: encoder.encode(b.content),
        });
    }
    return store;
}

// ---------------------------------------------------------------------------
// Seed loader — Vite transforms `.json` imports into ES modules.
// ---------------------------------------------------------------------------
export async function loadGithubSeed() {
    const [
        users,
        repos,
        refs,
        commits,
        treeEntries,
        issues,
        issueComments,
        repoCollaborators,
        blobs,
        commitChanges,
    ] = await Promise.all([
        import("../seed/users.json").then((m) => m.default),
        import("../seed/repos.json").then((m) => m.default),
        import("../seed/refs.json").then((m) => m.default),
        import("../seed/commits.json").then((m) => m.default),
        import("../seed/tree-entries.json").then((m) => m.default),
        import("../seed/issues.json").then((m) => m.default),
        import("../seed/issue-comments.json").then((m) => m.default),
        import("../seed/repo-collaborators.json").then((m) => m.default),
        import("../seed/blobs.json").then((m) => m.default),
        import("../seed/commit-changes.json").then((m) => m.default),
    ]);
    return {
        users,
        repos,
        refs,
        commits,
        treeEntries,
        issues,
        issueComments,
        repoCollaborators,
        blobs,
        commitChanges,
    };
}

// ---------------------------------------------------------------------------
// Language detection from path extension. Kept here so the render
// side can call it without duplicating the table. Shiki bundled
// language ids per its v1 grammar list.
// ---------------------------------------------------------------------------
const EXT_TO_LANGUAGE = new Map([
    [".ts", "typescript"],
    [".tsx", "tsx"],
    [".js", "javascript"],
    [".jsx", "jsx"],
    [".mjs", "javascript"],
    [".rs", "rust"],
    [".wit", "wit"],
    [".json", "json"],
    [".md", "markdown"],
    [".css", "css"],
    [".html", "html"],
    [".sh", "bash"],
    [".toml", "toml"],
    [".yaml", "yaml"],
    [".yml", "yaml"],
]);

export function detectLanguageFromPath(path) {
    if (typeof path !== "string" || path.length === 0) return "text";
    const lastSlash = path.lastIndexOf("/");
    const filename = lastSlash === -1 ? path : path.slice(lastSlash + 1);
    const lastDot = filename.lastIndexOf(".");
    if (lastDot === -1) return "text";
    const ext = filename.slice(lastDot).toLowerCase();
    return EXT_TO_LANGUAGE.get(ext) ?? "text";
}
