// examples/vela-github-viewer — the Phase-3 GitHub-viewer demo's
// entry point.
//
// Composes:
//   - @wasmos/dataset          — the read-side dataset that carries
//                                 repos / refs / commits / tree_entries
//                                 / issues / issue_comments /
//                                 repo_collaborators. Mock provider
//                                 over the seed rows; no writes.
//   - @wasmos/blob-store       — the source of truth for file bytes.
//                                 In-memory reference seeded from
//                                 seed/blobs.json at boot.
//   - @vela/code-render        — highlight(text, {language}) for the
//                                 file view; diff(before, after,
//                                 {language, wordDiff: true}) for the
//                                 commit view. Language auto-detected
//                                 from the path extension.
//   - @vela/router             — six patterns for the read-only
//                                 navigation graph (repo list, repo
//                                 landing, file view, commit diff,
//                                 issue list, single issue).
//   - fake AuthRuntime         — three hardcoded users (alice/member,
//                                 bob/member, carol/admin) satisfying
//                                 the same `{ getPrincipal, subscribe }`
//                                 shape @vela/auth-reactive accepts.
//                                 A swap-in to @vela/identity-local +
//                                 @wasmos/auth is a caller-side change.
//   - policy check             — the private-repo access rule from
//                                 policy/github-viewer.policy. Hard-
//                                 coded in JS below with a TODO
//                                 pointing at the .policy file as
//                                 source of truth.
//
// Read-only: the demo never issues dataset.apply. See
// docs/vela-phase-3-github-viewer.md for the plan doc.

import { subscribeWithCallbacks } from "@wasmos/dataset";
import { Router, installBrowserHistory } from "@vela/router";

// Lazy-import @vela/code-render — the Shiki core + jsdiff chunk it
// pulls in is ~50 KB gzipped and would dominate the shell if
// imported eagerly. Only the file / commit / repo-landing (README
// fence) views need it; the repo list + issue list + issue view do
// not. A single Promise-cached `loadCodeRender()` de-dupes the
// import across all callers.
let codeRenderPromise = null;
function loadCodeRender() {
    if (!codeRenderPromise) {
        codeRenderPromise = import("@vela/code-render");
    }
    return codeRenderPromise;
}
async function highlight(text, options) {
    const mod = await loadCodeRender();
    return mod.highlight(text, options);
}
async function diff(before, after, options) {
    const mod = await loadCodeRender();
    return mod.diff(before, after, options);
}

import {
    createGithubProvider,
    createSeededBlobStore,
    detectLanguageFromPath,
    loadGithubSeed,
    readCommitRow,
    readIssueCommentRow,
    readIssueRow,
    readRefRow,
    readRepoCollaboratorRow,
    readRepoRow,
    readTreeEntryRow,
    readUserRow,
} from "./demo-data.mjs";

const statusEl = document.getElementById("status");
const mainEl = document.getElementById("main");
const badgePrincipal = document.getElementById("badge-principal");
const badgeRole = document.getElementById("badge-role");

function setStatus(msg) {
    if (statusEl) statusEl.textContent = msg;
}

// ---------------------------------------------------------------------------
// Fake AuthRuntime — same `{ getPrincipal, subscribe }` shape
// @vela/auth-reactive's `AuthRuntime` interface accepts. A production
// deployment swaps this for `createLocalProvider()` + `installAuth`.
// ---------------------------------------------------------------------------
function principalFor(user) {
    if (!user) return null;
    return {
        id: user.id,
        kind: { tag: "human-user" },
        issuer: "vela:github-viewer-demo",
        claims: [
            { uri: "https://schemas.vela.dev/role", value: user.role },
        ],
    };
}

function roleOf(principal) {
    if (!principal) return "";
    const claim = principal.claims?.find(
        (c) => c.uri === "https://schemas.vela.dev/role",
    );
    return claim?.value ?? "";
}

function makeAuthRuntime() {
    let principal = null;
    const listeners = new Set();
    return {
        getPrincipal() {
            return principal ?? undefined;
        },
        subscribe(listener) {
            listeners.add(listener);
            return () => listeners.delete(listener);
        },
        _setPrincipal(next) {
            principal = next;
            for (const l of listeners) l();
        },
    };
}
const authRuntime = makeAuthRuntime();

function renderAuthBadge() {
    const p = authRuntime.getPrincipal();
    badgePrincipal.textContent = p?.id ?? "(anonymous)";
    badgeRole.textContent = roleOf(p) || "no role";
    // The composed views depend on the principal — repo list
    // visibility gates on collaborator status, so re-render on flip.
    scheduleRender();
}
authRuntime.subscribe(renderAuthBadge);

// ---------------------------------------------------------------------------
// Policy check — hardcoded to match policy/github-viewer.policy. When
// a JS-side wasmos-policy runtime lands, replace this with a compiled
// authorization-record consultation. Until then, this JS mirror IS
// the enforcement seam; the .policy file is the human-readable source
// of truth that a reviewer diffs against this function.
//
// TODO(vela-phase-3-github-viewer): swap this hand-authored evaluation
// for a `@vela/policy` compiled-record consumer once the JS-side
// policy runtime lands. See policy/github-viewer.policy for the
// source of truth.
// ---------------------------------------------------------------------------
function evaluateRepoRead({ principal, repo, collaboratorReposByUser }) {
    if (!repo) return { allowed: false };
    if (repo.visibility === "public") return { allowed: true };
    if (!principal) return { allowed: false };
    const collabs = collaboratorReposByUser.get(principal.id) ?? new Set();
    // `allow repo.read(repo) if action.target_visibility == "public"
    //     or action.target_repo in principal.collaborator_repos`
    if (collabs.has(repo.id)) return { allowed: true };
    return { allowed: false };
}

// ---------------------------------------------------------------------------
// Boot: router, provider, blob-store, subscriptions.
// ---------------------------------------------------------------------------
const { history } = installBrowserHistory();
const router = new Router({
    history,
    routes: [
        { pattern: "/" },
        { pattern: "/:owner/:repo" },
        { pattern: "/:owner/:repo/blob/:branch/*path" },
        { pattern: "/:owner/:repo/commit/:sha" },
        { pattern: "/:owner/:repo/issues" },
        { pattern: "/:owner/:repo/issues/:number" },
    ],
});

const seed = await loadGithubSeed();
const provider = createGithubProvider(seed);
const blobStore = await createSeededBlobStore(seed.blobs);

// Fast lookup for commit_changes — keyed by commit_sha → [{path, kind,
// before_blob_key, after_blob_key}]. commit_changes is a small
// static table shipped with the seed; keep it in-memory rather than
// modeling as another dataset.
const commitChangesBySha = new Map();
for (const c of seed.commitChanges) {
    let list = commitChangesBySha.get(c.commit_sha);
    if (!list) {
        list = [];
        commitChangesBySha.set(c.commit_sha, list);
    }
    list.push({
        path: c.path,
        kind: c.kind,
        before_blob_key: c.before_blob_key,
        after_blob_key: c.after_blob_key,
    });
}

// Mirrors of the tables — updated by the subscribe callbacks. Render
// reads exclusively from these mirrors so there's no async work in
// the render path.
//
// `var` on renderQueued + friends — load-bearing, not stylistic. The
// subscribe callbacks fire during module init (subscribeWithCallbacks
// spawns an async pull loop; the loop reads the initial buffered
// update and invokes onInitial while a later `await` in this module
// is still pending). A `let` at the same lexical position would sit
// in TDZ when the callback fires. Function declarations below are
// hoisted so scheduleRender / render / renderRepoList / etc. are all
// callable from callbacks that fire before the file's textual bottom
// is reached.
var renderQueued = false;
const usersById = new Map();
const reposById = new Map();
const refsByRepoAndName = new Map();
const commitsBySha = new Map();
const commitsByRepo = new Map();
const treeEntriesByRepoAndSha = new Map();
const issuesById = new Map();
const issuesByRepoAndNumber = new Map();
const issuesByRepo = new Map();
const issueCommentsByIssue = new Map();
const collaboratorReposByUser = new Map();

// Users.
subscribeWithCallbacks(
    await provider.get("users").subscribe({
        sql: "SELECT * FROM t",
        parameters: { tag: "positional", val: [] },
    }),
    {
        onInitial(data) {
            usersById.clear();
            for (const r of data.rows) {
                const u = readUserRow(r);
                usersById.set(u.id, u);
            }
            scheduleRender();
        },
        onDelta(delta) {
            for (const neg of delta.negative) {
                const u = readUserRow(neg);
                usersById.delete(u.id);
            }
            for (const pos of delta.positive) {
                const u = readUserRow(pos);
                usersById.set(u.id, u);
            }
            scheduleRender();
        },
    },
);

// Repos.
subscribeWithCallbacks(
    await provider.get("repos").subscribe({
        sql: "SELECT * FROM t",
        parameters: { tag: "positional", val: [] },
    }),
    {
        onInitial(data) {
            reposById.clear();
            for (const r of data.rows) {
                const rep = readRepoRow(r);
                reposById.set(rep.id, rep);
            }
            scheduleRender();
        },
        onDelta(delta) {
            for (const neg of delta.negative) {
                const rep = readRepoRow(neg);
                reposById.delete(rep.id);
            }
            for (const pos of delta.positive) {
                const rep = readRepoRow(pos);
                reposById.set(rep.id, rep);
            }
            scheduleRender();
        },
    },
);

// Refs.
subscribeWithCallbacks(
    await provider.get("refs").subscribe({
        sql: "SELECT * FROM t",
        parameters: { tag: "positional", val: [] },
    }),
    {
        onInitial(data) {
            refsByRepoAndName.clear();
            for (const r of data.rows) {
                const ref = readRefRow(r);
                refsByRepoAndName.set(`${ref.repo_id}|${ref.name}`, ref);
            }
            scheduleRender();
        },
        onDelta(delta) {
            for (const neg of delta.negative) {
                const ref = readRefRow(neg);
                refsByRepoAndName.delete(`${ref.repo_id}|${ref.name}`);
            }
            for (const pos of delta.positive) {
                const ref = readRefRow(pos);
                refsByRepoAndName.set(`${ref.repo_id}|${ref.name}`, ref);
            }
            scheduleRender();
        },
    },
);

// Commits.
subscribeWithCallbacks(
    await provider.get("commits").subscribe({
        sql: "SELECT * FROM t",
        parameters: { tag: "positional", val: [] },
    }),
    {
        onInitial(data) {
            commitsBySha.clear();
            commitsByRepo.clear();
            for (const r of data.rows) {
                const c = readCommitRow(r);
                commitsBySha.set(c.sha, c);
                addToListMap(commitsByRepo, c.repo_id, c);
            }
            scheduleRender();
        },
        onDelta(delta) {
            const posShas = new Set(delta.positive.map((p) => readCommitRow(p).sha));
            for (const neg of delta.negative) {
                const c = readCommitRow(neg);
                if (!posShas.has(c.sha)) {
                    commitsBySha.delete(c.sha);
                    removeFromListMap(
                        commitsByRepo,
                        c.repo_id,
                        (v) => v.sha === c.sha,
                    );
                }
            }
            for (const pos of delta.positive) {
                const c = readCommitRow(pos);
                commitsBySha.set(c.sha, c);
                addToListMap(commitsByRepo, c.repo_id, c);
            }
            scheduleRender();
        },
    },
);

// Tree entries.
subscribeWithCallbacks(
    await provider.get("tree_entries").subscribe({
        sql: "SELECT * FROM t",
        parameters: { tag: "positional", val: [] },
    }),
    {
        onInitial(data) {
            treeEntriesByRepoAndSha.clear();
            for (const r of data.rows) {
                const t = readTreeEntryRow(r);
                const key = `${t.repo_id}|${t.sha}`;
                addToListMap(treeEntriesByRepoAndSha, key, t);
            }
            scheduleRender();
        },
        onDelta() {
            // Read-only demo — no deltas expected. Kept for shape.
            scheduleRender();
        },
    },
);

// Issues.
subscribeWithCallbacks(
    await provider.get("issues").subscribe({
        sql: "SELECT * FROM t",
        parameters: { tag: "positional", val: [] },
    }),
    {
        onInitial(data) {
            issuesById.clear();
            issuesByRepoAndNumber.clear();
            issuesByRepo.clear();
            for (const r of data.rows) {
                const i = readIssueRow(r);
                issuesById.set(i.id, i);
                issuesByRepoAndNumber.set(`${i.repo_id}|${i.number}`, i);
                addToListMap(issuesByRepo, i.repo_id, i);
            }
            scheduleRender();
        },
        onDelta() {
            scheduleRender();
        },
    },
);

// Issue comments.
subscribeWithCallbacks(
    await provider.get("issue_comments").subscribe({
        sql: "SELECT * FROM t",
        parameters: { tag: "positional", val: [] },
    }),
    {
        onInitial(data) {
            issueCommentsByIssue.clear();
            for (const r of data.rows) {
                const c = readIssueCommentRow(r);
                addToListMap(issueCommentsByIssue, c.issue_id, c);
            }
            scheduleRender();
        },
        onDelta() {
            scheduleRender();
        },
    },
);

// Repo collaborators.
subscribeWithCallbacks(
    await provider.get("repo_collaborators").subscribe({
        sql: "SELECT * FROM t",
        parameters: { tag: "positional", val: [] },
    }),
    {
        onInitial(data) {
            collaboratorReposByUser.clear();
            for (const r of data.rows) {
                const rc = readRepoCollaboratorRow(r);
                addToSetMap(collaboratorReposByUser, rc.user_id, rc.repo_id);
            }
            scheduleRender();
        },
        onDelta() {
            scheduleRender();
        },
    },
);

function addToListMap(m, key, val) {
    let list = m.get(key);
    if (!list) {
        list = [];
        m.set(key, list);
    }
    list.push(val);
}
function removeFromListMap(m, key, pred) {
    const list = m.get(key);
    if (!list) return;
    const kept = list.filter((v) => !pred(v));
    if (kept.length === 0) m.delete(key);
    else m.set(key, kept);
}
function addToSetMap(m, key, val) {
    let set = m.get(key);
    if (!set) {
        set = new Set();
        m.set(key, set);
    }
    set.add(val);
}

// ---------------------------------------------------------------------------
// Router — reflect URL into currentRoute. Every route re-renders the
// main pane.
//
// `var` on routeHandle — load-bearing, not stylistic. Same TDZ-hoist
// rationale as renderQueued above: the subscribe callbacks scheduled
// during module init call scheduleRender -> render() which reads
// routeHandle.get(); a `let` here would sit in TDZ when the earliest
// scheduled microtask fires. `var` hoists the binding to the top of
// the enclosing scope so the read is defined (undefined) rather than
// throwing.
// ---------------------------------------------------------------------------
var routeHandle = router.currentRoute();
routeHandle.subscribe(() => scheduleRender());

// ---------------------------------------------------------------------------
// Render — pure function over the mirrored state + the current route.
// Small surface, so rebuild the main pane from scratch on every
// render.
// ---------------------------------------------------------------------------
function scheduleRender() {
    if (renderQueued) return;
    renderQueued = true;
    queueMicrotask(() => {
        renderQueued = false;
        void render();
    });
}

async function render() {
    // routeHandle is hoisted (`var`) so the binding exists before
    // its initializer runs — but early subscribe-callback ticks
    // reach render() before the router is wired. Skip cleanly until
    // it's ready.
    if (typeof routeHandle === "undefined" || routeHandle === null) return;
    const match = routeHandle.get();
    try {
        if (!match || match.pattern === "/") {
            renderRepoList();
        } else if (match.pattern === "/:owner/:repo") {
            await renderRepoLanding(match.params);
        } else if (match.pattern === "/:owner/:repo/blob/:branch/*path") {
            await renderFileView(match.params);
        } else if (match.pattern === "/:owner/:repo/commit/:sha") {
            await renderCommitView(match.params);
        } else if (match.pattern === "/:owner/:repo/issues") {
            renderIssueList(match.params);
        } else if (match.pattern === "/:owner/:repo/issues/:number") {
            renderIssueView(match.params);
        } else {
            renderNotFound("Unknown route.");
        }
    } catch (err) {
        console.error("[github-viewer] render failed", err);
        mainEl.textContent = "";
        const p = document.createElement("p");
        p.className = "error";
        p.textContent = `Render error: ${err?.message ?? String(err)}`;
        mainEl.appendChild(p);
    }
}

// ---------------------------------------------------------------------------
// View: repo list (route `/`). Filters to repos the principal can
// read.
// ---------------------------------------------------------------------------
function renderRepoList() {
    mainEl.textContent = "";

    const heading = document.createElement("h2");
    heading.className = "view-title";
    heading.textContent = "Repositories";
    mainEl.appendChild(heading);

    const principal = authRuntime.getPrincipal();
    const visibleRepos = [];
    for (const repo of reposById.values()) {
        const decision = evaluateRepoRead({
            principal,
            repo,
            collaboratorReposByUser,
        });
        if (decision.allowed) visibleRepos.push(repo);
    }
    visibleRepos.sort((a, b) => a.id.localeCompare(b.id));

    if (visibleRepos.length === 0) {
        const empty = document.createElement("p");
        empty.className = "empty";
        empty.dataset.testid = "empty-repo-list";
        empty.textContent = "No repositories to display.";
        mainEl.appendChild(empty);
        return;
    }

    const list = document.createElement("div");
    list.className = "repo-list";
    list.dataset.testid = "repo-list";
    for (const repo of visibleRepos) {
        const card = document.createElement("a");
        card.className = "repo-card";
        card.dataset.testid = `repo-card-${repo.id}`;
        card.href = `/${repo.id}`;
        card.addEventListener("click", (ev) => {
            ev.preventDefault();
            void router.navigate(`/${repo.id}`);
        });
        const title = document.createElement("div");
        title.className = "repo-card-title";
        title.textContent = `${repo.owner}/${repo.name}`;
        const badge = document.createElement("span");
        badge.className = "repo-visibility";
        badge.dataset.visibility = repo.visibility;
        badge.textContent = repo.visibility;
        title.appendChild(badge);
        const desc = document.createElement("div");
        desc.className = "repo-card-desc";
        desc.textContent = repo.description ?? "";
        card.appendChild(title);
        card.appendChild(desc);
        list.appendChild(card);
    }
    mainEl.appendChild(list);
}

// ---------------------------------------------------------------------------
// View: repo landing (`/:owner/:repo`). Renders file tree + README.
// ---------------------------------------------------------------------------
async function renderRepoLanding({ owner, repo }) {
    const repoId = `${owner}/${repo}`;
    const rec = reposById.get(repoId);
    const principal = authRuntime.getPrincipal();
    const decision = evaluateRepoRead({
        principal,
        repo: rec,
        collaboratorReposByUser,
    });
    if (!decision.allowed) {
        renderNotFound();
        return;
    }

    mainEl.textContent = "";
    mainEl.appendChild(renderRepoHeader(rec));

    const ref = refsByRepoAndName.get(`${repoId}|${rec.default_branch}`);
    const headSha = ref?.head_sha ?? "";
    const entries = treeEntriesByRepoAndSha.get(`${repoId}|${headSha}`) ?? [];
    const sortedEntries = entries.slice().sort((a, b) => a.path.localeCompare(b.path));

    const layout = document.createElement("div");
    layout.className = "repo-layout";
    layout.dataset.testid = "repo-layout";

    // File tree.
    const treePane = document.createElement("aside");
    treePane.className = "tree-pane";
    const treeHeader = document.createElement("div");
    treeHeader.className = "pane-header";
    treeHeader.textContent = `files @ ${rec.default_branch}`;
    treePane.appendChild(treeHeader);
    const treeList = document.createElement("div");
    treeList.className = "tree-list";
    treeList.dataset.testid = "tree-list";
    for (const entry of sortedEntries) {
        const row = document.createElement("a");
        row.className = "tree-row";
        row.dataset.testid = `tree-row-${entry.path}`;
        row.href = `/${repoId}/blob/${rec.default_branch}/${entry.path}`;
        row.addEventListener("click", (ev) => {
            ev.preventDefault();
            void router.navigate(
                `/${repoId}/blob/${rec.default_branch}/${entry.path}`,
            );
        });
        row.textContent = entry.path;
        treeList.appendChild(row);
    }
    treePane.appendChild(treeList);
    layout.appendChild(treePane);

    // README preview.
    const readmePane = document.createElement("section");
    readmePane.className = "readme-pane";
    readmePane.dataset.testid = "readme-pane";
    const readmeHeader = document.createElement("div");
    readmeHeader.className = "pane-header";
    readmeHeader.textContent = "README.md";
    readmePane.appendChild(readmeHeader);
    const readmeBody = document.createElement("div");
    readmeBody.className = "readme-body";
    const readmeEntry = entries.find(
        (e) => e.type === "blob" && e.path.toLowerCase() === "readme.md",
    );
    if (readmeEntry) {
        try {
            const { bytes } = await blobStore.get(readmeEntry.blob_key);
            const text = new TextDecoder().decode(bytes);
            readmeBody.innerHTML = await renderMarkdownToHtml(text);
        } catch (err) {
            readmeBody.textContent = `Failed to load README: ${err?.message ?? err}`;
        }
    } else {
        readmeBody.textContent = "No README.md in this repository.";
    }
    readmePane.appendChild(readmeBody);
    layout.appendChild(readmePane);

    mainEl.appendChild(layout);

    // Also add a small commit-list hint so the commit view is
    // discoverable — a real GitHub shows the latest commit + a link
    // to the full history.
    const commitsHeader = document.createElement("div");
    commitsHeader.className = "pane-header";
    commitsHeader.textContent = "recent commits";
    mainEl.appendChild(commitsHeader);
    const commitsList = document.createElement("div");
    commitsList.className = "commit-list";
    commitsList.dataset.testid = "commit-list";
    const commits = (commitsByRepo.get(repoId) ?? [])
        .slice()
        .sort((a, b) => b.ts - a.ts)
        .slice(0, 8);
    for (const c of commits) {
        const row = document.createElement("a");
        row.className = "commit-row";
        row.dataset.testid = `commit-row-${c.sha}`;
        row.href = `/${repoId}/commit/${c.sha}`;
        row.addEventListener("click", (ev) => {
            ev.preventDefault();
            void router.navigate(`/${repoId}/commit/${c.sha}`);
        });
        const sha = document.createElement("span");
        sha.className = "commit-sha";
        sha.textContent = c.sha;
        const msg = document.createElement("span");
        msg.className = "commit-message";
        msg.textContent = c.message;
        const author = document.createElement("span");
        author.className = "commit-author";
        author.textContent = usersById.get(c.author_id)?.display_name ?? c.author_id;
        row.appendChild(sha);
        row.appendChild(msg);
        row.appendChild(author);
        commitsList.appendChild(row);
    }
    mainEl.appendChild(commitsList);

    // Issues link.
    const issuesLink = document.createElement("a");
    issuesLink.className = "issues-link";
    issuesLink.dataset.testid = "issues-link";
    issuesLink.href = `/${repoId}/issues`;
    issuesLink.textContent = `Issues (${(issuesByRepo.get(repoId) ?? []).length})`;
    issuesLink.addEventListener("click", (ev) => {
        ev.preventDefault();
        void router.navigate(`/${repoId}/issues`);
    });
    mainEl.appendChild(issuesLink);
}

// ---------------------------------------------------------------------------
// View: file view (`/:owner/:repo/blob/:branch/*path`). Syntax-
// highlighted through @vela/code-render.
// ---------------------------------------------------------------------------
async function renderFileView({ owner, repo, branch, path }) {
    const repoId = `${owner}/${repo}`;
    const rec = reposById.get(repoId);
    const principal = authRuntime.getPrincipal();
    const decision = evaluateRepoRead({
        principal,
        repo: rec,
        collaboratorReposByUser,
    });
    if (!decision.allowed) {
        renderNotFound();
        return;
    }

    mainEl.textContent = "";
    mainEl.appendChild(renderRepoHeader(rec));

    const crumb = document.createElement("div");
    crumb.className = "breadcrumb";
    crumb.dataset.testid = "breadcrumb";
    crumb.textContent = `${branch} / ${path}`;
    mainEl.appendChild(crumb);

    const ref = refsByRepoAndName.get(`${repoId}|${branch}`);
    const headSha = ref?.head_sha ?? "";
    const entries = treeEntriesByRepoAndSha.get(`${repoId}|${headSha}`) ?? [];
    const entry = entries.find((e) => e.type === "blob" && e.path === path);

    const filePane = document.createElement("section");
    filePane.className = "file-pane";
    filePane.dataset.testid = "file-pane";

    if (!entry) {
        const empty = document.createElement("p");
        empty.className = "empty";
        empty.dataset.testid = "file-not-found";
        empty.textContent = `File not found: ${path}`;
        filePane.appendChild(empty);
        mainEl.appendChild(filePane);
        return;
    }

    try {
        const { bytes } = await blobStore.get(entry.blob_key);
        const text = new TextDecoder().decode(bytes);
        const language = detectLanguageFromPath(path);
        const html = await highlight(text, {
            language,
            theme: "github-dark",
        });
        const codeHost = document.createElement("div");
        codeHost.className = "code-host";
        codeHost.dataset.testid = "code-host";
        codeHost.dataset.language = language;
        codeHost.innerHTML = html;
        filePane.appendChild(codeHost);
    } catch (err) {
        const p = document.createElement("p");
        p.className = "error";
        p.textContent = `Failed to load file: ${err?.message ?? err}`;
        filePane.appendChild(p);
    }
    mainEl.appendChild(filePane);
}

// ---------------------------------------------------------------------------
// View: commit view (`/:owner/:repo/commit/:sha`). Unified diff with
// word-diff intra-line highlighting through @vela/code-render's diff().
// ---------------------------------------------------------------------------
async function renderCommitView({ owner, repo, sha }) {
    const repoId = `${owner}/${repo}`;
    const rec = reposById.get(repoId);
    const principal = authRuntime.getPrincipal();
    const decision = evaluateRepoRead({
        principal,
        repo: rec,
        collaboratorReposByUser,
    });
    if (!decision.allowed) {
        renderNotFound();
        return;
    }

    mainEl.textContent = "";
    mainEl.appendChild(renderRepoHeader(rec));

    const commit = commitsBySha.get(sha);
    if (!commit || commit.repo_id !== repoId) {
        renderInline(mainEl, "p", "empty", `Commit ${sha} not found.`, {
            testid: "commit-not-found",
        });
        return;
    }

    const meta = document.createElement("div");
    meta.className = "commit-meta";
    meta.dataset.testid = "commit-meta";
    const shaEl = document.createElement("div");
    shaEl.className = "commit-sha";
    shaEl.textContent = commit.sha;
    const messageEl = document.createElement("div");
    messageEl.className = "commit-message-full";
    messageEl.textContent = commit.message;
    const authorEl = document.createElement("div");
    authorEl.className = "commit-meta-line";
    const authorName =
        usersById.get(commit.author_id)?.display_name ?? commit.author_id;
    authorEl.textContent = `${authorName} · ${new Date(commit.ts).toISOString()}`;
    meta.appendChild(shaEl);
    meta.appendChild(messageEl);
    meta.appendChild(authorEl);
    mainEl.appendChild(meta);

    const changes = commitChangesBySha.get(commit.sha) ?? [];
    if (changes.length === 0) {
        renderInline(
            mainEl,
            "p",
            "empty",
            "No changes recorded for this commit.",
            { testid: "commit-no-changes" },
        );
        return;
    }

    for (const change of changes) {
        const diffPane = document.createElement("section");
        diffPane.className = "diff-pane";
        diffPane.dataset.testid = `diff-pane-${change.path}`;
        diffPane.dataset.path = change.path;

        const header = document.createElement("div");
        header.className = "diff-file-header";
        header.textContent = `${change.kind}  ${change.path}`;
        diffPane.appendChild(header);

        let beforeText = "";
        let afterText = "";
        const decoder = new TextDecoder();
        if (change.before_blob_key) {
            try {
                const { bytes } = await blobStore.get(change.before_blob_key);
                beforeText = decoder.decode(bytes);
            } catch (err) {
                console.warn("[github-viewer] missing before blob", err);
            }
        }
        if (change.after_blob_key) {
            try {
                const { bytes } = await blobStore.get(change.after_blob_key);
                afterText = decoder.decode(bytes);
            } catch (err) {
                console.warn("[github-viewer] missing after blob", err);
            }
        }
        const language = detectLanguageFromPath(change.path);
        try {
            const html = await diff(beforeText, afterText, {
                language,
                theme: "github-dark",
                context: 3,
                wordDiff: true,
            });
            const host = document.createElement("div");
            host.className = "diff-host";
            host.dataset.testid = `diff-host-${change.path}`;
            host.innerHTML = html;
            diffPane.appendChild(host);
        } catch (err) {
            const p = document.createElement("p");
            p.className = "error";
            p.textContent = `Diff failed: ${err?.message ?? err}`;
            diffPane.appendChild(p);
        }
        mainEl.appendChild(diffPane);
    }
}

// ---------------------------------------------------------------------------
// View: issue list (`/:owner/:repo/issues`).
// ---------------------------------------------------------------------------
function renderIssueList({ owner, repo }) {
    const repoId = `${owner}/${repo}`;
    const rec = reposById.get(repoId);
    const principal = authRuntime.getPrincipal();
    const decision = evaluateRepoRead({
        principal,
        repo: rec,
        collaboratorReposByUser,
    });
    if (!decision.allowed) {
        renderNotFound();
        return;
    }

    mainEl.textContent = "";
    mainEl.appendChild(renderRepoHeader(rec));

    const heading = document.createElement("h3");
    heading.textContent = "Issues";
    mainEl.appendChild(heading);

    const issues = (issuesByRepo.get(repoId) ?? []).slice().sort(
        (a, b) => a.number - b.number,
    );
    if (issues.length === 0) {
        renderInline(mainEl, "p", "empty", "No issues.", {
            testid: "empty-issue-list",
        });
        return;
    }
    const list = document.createElement("div");
    list.className = "issue-list";
    list.dataset.testid = "issue-list";
    for (const issue of issues) {
        const row = document.createElement("a");
        row.className = "issue-row";
        row.dataset.state = issue.state;
        row.dataset.testid = `issue-row-${issue.number}`;
        row.href = `/${repoId}/issues/${issue.number}`;
        row.addEventListener("click", (ev) => {
            ev.preventDefault();
            void router.navigate(`/${repoId}/issues/${issue.number}`);
        });
        const numEl = document.createElement("span");
        numEl.className = "issue-number";
        numEl.textContent = `#${issue.number}`;
        const titleEl = document.createElement("span");
        titleEl.className = "issue-title";
        titleEl.textContent = issue.title;
        const stateEl = document.createElement("span");
        stateEl.className = "issue-state";
        stateEl.textContent = issue.state;
        row.appendChild(numEl);
        row.appendChild(titleEl);
        row.appendChild(stateEl);
        list.appendChild(row);
    }
    mainEl.appendChild(list);
}

// ---------------------------------------------------------------------------
// View: single issue with comment thread.
// ---------------------------------------------------------------------------
function renderIssueView({ owner, repo, number }) {
    const repoId = `${owner}/${repo}`;
    const rec = reposById.get(repoId);
    const principal = authRuntime.getPrincipal();
    const decision = evaluateRepoRead({
        principal,
        repo: rec,
        collaboratorReposByUser,
    });
    if (!decision.allowed) {
        renderNotFound();
        return;
    }

    mainEl.textContent = "";
    mainEl.appendChild(renderRepoHeader(rec));

    const num = Number(number);
    const issue = issuesByRepoAndNumber.get(`${repoId}|${num}`);
    if (!issue) {
        renderInline(mainEl, "p", "empty", `Issue #${number} not found.`, {
            testid: "issue-not-found",
        });
        return;
    }
    const header = document.createElement("header");
    header.className = "issue-header";
    header.dataset.testid = "issue-header";
    const titleEl = document.createElement("h2");
    titleEl.className = "issue-view-title";
    titleEl.textContent = `#${issue.number} ${issue.title}`;
    const stateEl = document.createElement("span");
    stateEl.className = "issue-state";
    stateEl.dataset.state = issue.state;
    stateEl.textContent = issue.state;
    titleEl.appendChild(stateEl);
    header.appendChild(titleEl);
    mainEl.appendChild(header);

    // Original issue body.
    const bodyPane = document.createElement("article");
    bodyPane.className = "comment";
    bodyPane.dataset.testid = "issue-body";
    const bodyMeta = document.createElement("div");
    bodyMeta.className = "comment-meta";
    const bodyAuthor =
        usersById.get(issue.author_id)?.display_name ?? issue.author_id;
    bodyMeta.textContent = `${bodyAuthor} opened this issue on ${formatDate(
        issue.created_at,
    )}`;
    bodyPane.appendChild(bodyMeta);
    const bodyContent = document.createElement("div");
    bodyContent.className = "comment-body";
    // Render Markdown → HTML synchronously with plain-text fallback
    // for code fences (avoiding an async pass here keeps the render
    // loop simpler; code fences in issue bodies are rendered as plain
    // <pre> below and re-highlighted only when composed to a code-
    // fence renderer in a future revision).
    bodyContent.innerHTML = renderMarkdownToHtmlSync(issue.body);
    bodyPane.appendChild(bodyContent);
    mainEl.appendChild(bodyPane);

    // Comments.
    const commentList = document.createElement("div");
    commentList.className = "comment-list";
    commentList.dataset.testid = "comment-list";
    const comments = (issueCommentsByIssue.get(issue.id) ?? [])
        .slice()
        .sort((a, b) => a.created_at - b.created_at);
    for (const c of comments) {
        const comment = document.createElement("article");
        comment.className = "comment";
        comment.dataset.testid = `comment-${c.id}`;
        const meta = document.createElement("div");
        meta.className = "comment-meta";
        const authorName =
            usersById.get(c.author_id)?.display_name ?? c.author_id;
        meta.textContent = `${authorName} commented on ${formatDate(
            c.created_at,
        )}`;
        comment.appendChild(meta);
        const content = document.createElement("div");
        content.className = "comment-body";
        content.innerHTML = renderMarkdownToHtmlSync(c.body);
        comment.appendChild(content);
        commentList.appendChild(comment);
    }
    mainEl.appendChild(commentList);
}

function formatDate(ms) {
    if (!Number.isFinite(ms)) return "";
    return new Date(ms).toISOString().slice(0, 10);
}

// ---------------------------------------------------------------------------
// Shared: repo header.
// ---------------------------------------------------------------------------
function renderRepoHeader(rec) {
    const header = document.createElement("header");
    header.className = "repo-header";
    header.dataset.testid = "repo-header";
    const title = document.createElement("h2");
    title.className = "repo-title";
    const link = document.createElement("a");
    link.href = `/${rec.id}`;
    link.textContent = `${rec.owner}/${rec.name}`;
    link.addEventListener("click", (ev) => {
        ev.preventDefault();
        void router.navigate(`/${rec.id}`);
    });
    title.appendChild(link);
    const badge = document.createElement("span");
    badge.className = "repo-visibility";
    badge.dataset.visibility = rec.visibility;
    badge.textContent = rec.visibility;
    title.appendChild(badge);
    header.appendChild(title);
    const desc = document.createElement("div");
    desc.className = "repo-desc";
    desc.textContent = rec.description ?? "";
    header.appendChild(desc);
    return header;
}

function renderInline(container, tag, className, text, { testid } = {}) {
    const el = document.createElement(tag);
    el.className = className;
    if (testid) el.dataset.testid = testid;
    el.textContent = text;
    container.appendChild(el);
}

// ---------------------------------------------------------------------------
// Shared: 404-like empty state. Deliberately identical for
// nonexistent + unauthorized (matches GitHub's UX — see
// docs/vela-phase-3-github-viewer.md §Policy).
// ---------------------------------------------------------------------------
function renderNotFound() {
    mainEl.textContent = "";
    const wrap = document.createElement("div");
    wrap.className = "not-found";
    wrap.dataset.testid = "not-found";
    const title = document.createElement("h2");
    title.textContent = "Repository not found";
    const body = document.createElement("p");
    body.textContent =
        "The repository you're looking for doesn't exist, or you don't have access.";
    const back = document.createElement("a");
    back.href = "/";
    back.textContent = "Back to repositories";
    back.addEventListener("click", (ev) => {
        ev.preventDefault();
        void router.navigate("/");
    });
    wrap.appendChild(title);
    wrap.appendChild(body);
    wrap.appendChild(back);
    mainEl.appendChild(wrap);
}

// ---------------------------------------------------------------------------
// Tiny Markdown renderer — headings, paragraphs, and fenced code
// blocks. Fenced code with a language tag runs through
// @vela/code-render `highlight`; without a tag, plain <pre>.
//
// A real GitHub view would use a full GFM parser (marked / micromark).
// The viewer is scoped read-only for the demo, so a minimal renderer
// keeps the surface small.
// ---------------------------------------------------------------------------
async function renderMarkdownToHtml(md) {
    // Extract code fences first; render everything else with the
    // sync fallback; splice highlighted HTML back in for each fence.
    const parts = splitMarkdownFences(md);
    const rendered = [];
    for (const part of parts) {
        if (part.kind === "code") {
            const language = part.language ?? "text";
            try {
                const html = await highlight(part.text, {
                    language,
                    theme: "github-dark",
                });
                rendered.push(html);
            } catch {
                rendered.push(
                    `<pre><code>${escapeHtml(part.text)}</code></pre>`,
                );
            }
        } else {
            rendered.push(renderMarkdownProse(part.text));
        }
    }
    return rendered.join("\n");
}

function renderMarkdownToHtmlSync(md) {
    const parts = splitMarkdownFences(md);
    const rendered = [];
    for (const part of parts) {
        if (part.kind === "code") {
            rendered.push(
                `<pre class="code-fence"><code>${escapeHtml(part.text)}</code></pre>`,
            );
        } else {
            rendered.push(renderMarkdownProse(part.text));
        }
    }
    return rendered.join("\n");
}

function splitMarkdownFences(md) {
    const parts = [];
    const lines = md.split("\n");
    let inFence = false;
    let fenceLang = null;
    let buffer = [];
    const flushProse = () => {
        if (buffer.length > 0) {
            parts.push({ kind: "prose", text: buffer.join("\n") });
            buffer = [];
        }
    };
    for (const line of lines) {
        const fenceMatch = /^```(\S*)\s*$/.exec(line);
        if (fenceMatch) {
            if (!inFence) {
                flushProse();
                inFence = true;
                fenceLang = fenceMatch[1] || null;
            } else {
                parts.push({
                    kind: "code",
                    language: fenceLang,
                    text: buffer.join("\n"),
                });
                buffer = [];
                inFence = false;
                fenceLang = null;
            }
        } else {
            buffer.push(line);
        }
    }
    if (inFence) {
        // Unclosed fence — treat as prose to avoid losing content.
        parts.push({ kind: "prose", text: buffer.join("\n") });
    } else {
        flushProse();
    }
    return parts;
}

function renderMarkdownProse(md) {
    const lines = md.split("\n");
    const out = [];
    let paragraphBuffer = [];
    const flushParagraph = () => {
        if (paragraphBuffer.length === 0) return;
        const joined = paragraphBuffer.join(" ").trim();
        if (joined.length > 0) {
            out.push(`<p>${renderInlineMarkdown(joined)}</p>`);
        }
        paragraphBuffer = [];
    };
    for (const line of lines) {
        const trimmed = line.trim();
        if (trimmed.length === 0) {
            flushParagraph();
            continue;
        }
        const h = /^(#{1,6})\s+(.+)$/.exec(trimmed);
        if (h) {
            flushParagraph();
            const level = h[1].length;
            out.push(
                `<h${level}>${renderInlineMarkdown(h[2])}</h${level}>`,
            );
            continue;
        }
        const li = /^-\s+(.+)$/.exec(trimmed);
        if (li) {
            // Coalesce contiguous list items into a single <ul>.
            let ulOpen = false;
            if (out.length > 0 && out[out.length - 1].endsWith("</ul>")) {
                out[out.length - 1] = out[out.length - 1].slice(
                    0,
                    -"</ul>".length,
                );
                ulOpen = true;
            }
            if (!ulOpen) out.push("<ul>");
            out.push(`<li>${renderInlineMarkdown(li[1])}</li>`);
            out.push("</ul>");
            continue;
        }
        paragraphBuffer.push(trimmed);
    }
    flushParagraph();
    return out.join("\n");
}

function renderInlineMarkdown(text) {
    // Escape HTML first; then re-inject the small set of inline
    // markdown patterns we support (inline `code`).
    const escaped = escapeHtml(text);
    return escaped.replace(/`([^`]+)`/g, "<code>$1</code>");
}

function escapeHtml(text) {
    return text
        .replace(/&/g, "&amp;")
        .replace(/</g, "&lt;")
        .replace(/>/g, "&gt;")
        .replace(/"/g, "&quot;")
        .replace(/'/g, "&#39;");
}

// ---------------------------------------------------------------------------
// Auth buttons — flip the fake runtime. Every flip re-renders the UI
// because the repo-list visibility gate + repo-access decision both
// consult the principal.
// ---------------------------------------------------------------------------
function usersFromSeed() {
    return {
        alice: { id: "alice", role: usersById.get("alice")?.role ?? "member" },
        bob: { id: "bob", role: usersById.get("bob")?.role ?? "member" },
        carol: { id: "carol", role: usersById.get("carol")?.role ?? "admin" },
    };
}

document.getElementById("login-alice").addEventListener("click", () => {
    authRuntime._setPrincipal(principalFor(usersFromSeed().alice));
});
document.getElementById("login-bob").addEventListener("click", () => {
    authRuntime._setPrincipal(principalFor(usersFromSeed().bob));
});
document.getElementById("login-carol").addEventListener("click", () => {
    authRuntime._setPrincipal(principalFor(usersFromSeed().carol));
});
document.getElementById("logout").addEventListener("click", () => {
    authRuntime._setPrincipal(null);
});

// Default sign-in — the demo lands as alice (member).
authRuntime._setPrincipal(principalFor({ id: "alice", role: "member" }));

// ---------------------------------------------------------------------------
// Playwright hook — spec drives principal + inspects state without
// simulating DOM interactions where it doesn't need to.
// ---------------------------------------------------------------------------
window.__velaGithubViewer = {
    authRuntime,
    router,
    provider,
    blobStore,
    principalFor,
    evaluateRepoRead,
    getRepoIds() {
        return Array.from(reposById.keys());
    },
    getVisibleRepoIds() {
        const principal = authRuntime.getPrincipal();
        const out = [];
        for (const repo of reposById.values()) {
            const d = evaluateRepoRead({
                principal,
                repo,
                collaboratorReposByUser,
            });
            if (d.allowed) out.push(repo.id);
        }
        return out;
    },
    navigate(path) {
        return router.navigate(path);
    },
    getCurrentPattern() {
        return routeHandle.get()?.pattern ?? "/";
    },
    getCommitChanges(sha) {
        return commitChangesBySha.get(sha) ?? [];
    },
};

setStatus("ready");
document.documentElement.setAttribute("data-vela-github-viewer-ready", "");

// Kick off initial render (in case the subscribe callbacks all fired
// synchronously before the microtask scheduler picked them up).
scheduleRender();
