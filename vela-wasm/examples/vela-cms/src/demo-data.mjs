// examples/vela-cms/src/demo-data.mjs
//
// The CMS demo's dataset + document-store + blob-store providers.
//
// - Three relational tables (users, articles, categories) via one
//   `createMockDataset` handle per table wrapped by a `resolve(table)`
//   seam. `articles` is the only table the demo mutates (via the
//   D-018 write-side `apply` verb — one update per publish, one
//   insert per new-article, one update per title rename).
// - One `createInMemoryDocumentStore()` handle seeded from
//   `seed/documents.json`. Each article's `doc_id` keys into it;
//   the editor persists edits through the `bindToDocument` adapter.
// - One `createInMemoryBlobStore()` handle seeded from
//   `seed/blobs.json`. Image blocks reference blob keys; drag-drop
//   uploads add fresh entries via `put()`.

import { createMockDataset } from "@wasmos/dataset/mock";
import { createInMemoryBlobStore } from "@wasmos/blob-store";
import { createInMemoryDocumentStore } from "@wasmos/rich-text-doc";

// ---------------------------------------------------------------------------
// Cell helpers — wire shape @wasmos/dataset consumes for rows +
// parameter binds.
// ---------------------------------------------------------------------------
const str = (val) => ({ tag: "string-cell", val });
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
// Column schemas — kept in sync with docs/vela-phase-3-cms.md
// §"Data model". Column order matters — the `subscribe` callers
// index cells by position (via the column-name lookup baked into
// createMockDataset).
// ---------------------------------------------------------------------------
const COLS_USERS = [
    { name: "id", type: { tag: "string-type" } },
    { name: "display_name", type: { tag: "string-type" } },
    { name: "role", type: { tag: "string-type" } },
];
const COLS_ARTICLES = [
    { name: "id", type: { tag: "string-type" } },
    { name: "slug", type: { tag: "string-type" } },
    { name: "title", type: { tag: "string-type" } },
    { name: "doc_id", type: { tag: "string-type" } },
    { name: "author_id", type: { tag: "string-type" } },
    { name: "status", type: { tag: "string-type" } },
    { name: "category_id", type: { tag: "string-type" } },
    { name: "created_at_ms", type: { tag: "temporal-type" } },
    { name: "published_at_ms", type: { tag: "temporal-type" } },
];
const COLS_CATEGORIES = [
    { name: "id", type: { tag: "string-type" } },
    { name: "name", type: { tag: "string-type" } },
];

// ---------------------------------------------------------------------------
// Row constructors — lift JSON seed objects into Row shape.
// ---------------------------------------------------------------------------
function userRow(u) {
    return row(str(u.id), str(u.display_name), str(u.role));
}
function articleRow(a) {
    return row(
        str(a.id),
        str(a.slug),
        str(a.title),
        str(a.doc_id),
        str(a.author_id),
        str(a.status),
        str(a.category_id ?? ""),
        tsc(a.created_at_ms),
        tsc(a.published_at_ms ?? 0),
    );
}
function categoryRow(c) {
    return row(str(c.id), str(c.name));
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
export function readArticleRow(r) {
    const [id, slug, title, docId, authorId, status, categoryId, createdAt, publishedAt] = r.cells;
    return {
        id: id.val,
        slug: slug.val,
        title: title.val,
        doc_id: docId.val,
        author_id: authorId.val,
        status: status.val,
        category_id: categoryId.val,
        created_at_ms: Number(createdAt.val),
        published_at_ms: Number(publishedAt.val),
    };
}
export function readCategoryRow(r) {
    const [id, name] = r.cells;
    return { id: id.val, name: name.val };
}

// ---------------------------------------------------------------------------
// ApplySpec builders — the demo issues three mutation shapes against
// `articles`:
//
//   - insert on new-article
//   - update title (single column) on rename
//   - update status + published_at_ms on publish
//
// Isolated as named helpers so any future write path shares the
// same shape as the local handler.
// ---------------------------------------------------------------------------
export function buildArticleInsertSpec(article) {
    return {
        table: "articles",
        op: {
            tag: "insert",
            val: {
                rows: [articleRow(article)],
            },
        },
    };
}

export function buildArticleTitleUpdateSpec({ articleId, title }) {
    return {
        table: "articles",
        op: {
            tag: "update",
            val: {
                set: [
                    { name: "title", value: { tag: "string-value", val: title } },
                ],
                where: {
                    sql: `id = '${articleId.replace(/'/g, "''")}'`,
                    parameters: { tag: "positional", val: [] },
                },
            },
        },
    };
}

export function buildArticlePublishSpec({ articleId, publishedAtMs }) {
    return {
        table: "articles",
        op: {
            tag: "update",
            val: {
                set: [
                    { name: "status", value: { tag: "string-value", val: "published" } },
                    {
                        name: "published_at_ms",
                        value: { tag: "temporal-value", val: BigInt(publishedAtMs) },
                    },
                ],
                where: {
                    sql: `id = '${articleId.replace(/'/g, "''")}'`,
                    parameters: { tag: "positional", val: [] },
                },
            },
        },
    };
}

// ---------------------------------------------------------------------------
// The dataset provider. Wraps three independent createMockDataset
// handles behind a `get(table)` seam. No BroadcastChannel — the
// demo is single-tab; cross-tab collaboration is B2 Notion territory.
// ---------------------------------------------------------------------------
export function createCmsProvider(seed) {
    const handles = {
        users: createMockDataset({
            tableName: "users",
            columns: COLS_USERS,
            rows: seed.users.map(userRow),
        }),
        articles: createMockDataset({
            tableName: "articles",
            columns: COLS_ARTICLES,
            rows: seed.articles.map(articleRow),
        }),
        categories: createMockDataset({
            tableName: "categories",
            columns: COLS_CATEGORIES,
            rows: seed.categories.map(categoryRow),
        }),
    };

    return {
        get(table) {
            const h = handles[table];
            if (!h) {
                throw new Error(
                    `cms provider: unknown table ${JSON.stringify(table)}`,
                );
            }
            return h.dataset;
        },
    };
}

// ---------------------------------------------------------------------------
// Document store seeder — pumps every entry in seed/documents.json
// into a fresh createInMemoryDocumentStore(). The mock store's
// createDocument mints a fresh id; the demo overrides the id
// generator so seeded documents keep their stable `doc-NNN` ids
// (matching what articles.json's `doc_id` column references).
// ---------------------------------------------------------------------------
const encoder = new TextEncoder();

export async function createSeededDocumentStore(documents) {
    // Feed the seed doc ids in order to the store's id generator so
    // the created documents carry the stable ids articles.json
    // references. The mock store bumps monotonically — safe here
    // because we know createDocument runs exactly N times before any
    // caller writes.
    const seedIds = Object.keys(documents);
    let cursor = 0;
    const store = createInMemoryDocumentStore({
        nextId: () => {
            const id = seedIds[cursor] ?? `runtime-${cursor}`;
            cursor += 1;
            return id;
        },
    });
    for (const [docId, state] of Object.entries(documents)) {
        // createDocument uses the pinned id source; the returned
        // metadata carries the exact id. Title is a demo constant —
        // the article title lives in the dataset, not the doc-store.
        await store.createDocument(`article ${docId}`);
        const doc = store.document(docId);
        // Seed the document's state directly via a v0 → v1 patch
        // carrying the canonical SerializedEditorState JSON.
        const bytes = encoder.encode(JSON.stringify(state));
        await doc.applyPatch(bytes, 0n);
    }
    return store;
}

// ---------------------------------------------------------------------------
// Blob-store seeder — pumps every entry in seed/blobs.json into a
// fresh createInMemoryBlobStore(). Bytes are stored as base64 in
// the JSON so hero images can be committed as text-friendly source.
// ---------------------------------------------------------------------------
function base64ToBytes(b64) {
    const raw = atob(b64);
    const bytes = new Uint8Array(raw.length);
    for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i);
    return bytes;
}

export async function createSeededBlobStore(blobs) {
    const store = createInMemoryBlobStore();
    for (const b of blobs) {
        await store.put({
            key: b.key,
            contentType: b.content_type,
            bytes: base64ToBytes(b.base64),
        });
    }
    return store;
}

// ---------------------------------------------------------------------------
// Seed loader — Vite transforms `.json` imports into ES modules.
// ---------------------------------------------------------------------------
export async function loadCmsSeed() {
    const [users, articles, categories, documents, blobs] = await Promise.all([
        import("../seed/users.json").then((m) => m.default),
        import("../seed/articles.json").then((m) => m.default),
        import("../seed/categories.json").then((m) => m.default),
        import("../seed/documents.json").then((m) => m.default),
        import("../seed/blobs.json").then((m) => m.default),
    ]);
    return { users, articles, categories, documents, blobs };
}

// ---------------------------------------------------------------------------
// Slug helper — Vela CMS URLs use readable slugs. Kept here so the
// new-article path + any future rename-slug affordance share one
// implementation.
// ---------------------------------------------------------------------------
export function toSlug(title) {
    return (title || "untitled")
        .toLowerCase()
        .replace(/[^a-z0-9\s-]/g, "")
        .trim()
        .replace(/\s+/g, "-")
        .replace(/-+/g, "-")
        .slice(0, 80) || "untitled";
}
