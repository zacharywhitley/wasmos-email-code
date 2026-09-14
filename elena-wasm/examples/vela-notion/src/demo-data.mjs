// examples/vela-notion/src/demo-data.mjs
//
// Seed loader for the vela-notion demo. Reads the four seed JSONs
// under ../seed/ and returns:
//
//   { users, workspaces, pages, pagePermissions, documents }
//
// where:
//   - `users` is a Map<user_id, { id, display_name, role }>.
//   - `workspaces` is a Map<workspace_id, { id, display_name }>.
//   - `pages` is a Map<page_id, { id, workspace_id, title, owner_id,
//                                  doc_id, editors: Set<user_id>,
//                                  viewers: Set<user_id> }>.
//   - `pagePermissions` is the raw seed array (for a JS mirror of
//     the D-017 rule that inspects page-level roles).
//   - `documents` is a Map<doc_id, SerializedEditorState> — the
//     Lexical JSON seed for each page. The Loro-backed rich-text
//     store seeds these into its documents on first open.
//
// Unlike vela-chat / vela-kanban / vela-github-viewer, the metadata
// tables in this demo aren't dataset-backed — the demo's WRITE side
// is entirely page-CONTENT via @wasmos/rich-text-doc-loro, and the
// metadata tables are read-only static seed. If a follow-up wants
// per-page permission mutation from the UI, the seed shape mirrors
// the vela-chat channel_members table closely enough that lifting
// it into a dataset is a straightforward change.

import users from "../seed/users.json";
import workspaces from "../seed/workspaces.json";
import pages from "../seed/pages.json";
import pagePermissions from "../seed/page-permissions.json";
import documents from "../seed/documents.json";

export function loadSeed() {
    const usersById = new Map();
    for (const u of users) usersById.set(u.id, u);

    const workspacesById = new Map();
    for (const w of workspaces) workspacesById.set(w.id, w);

    // Per-page editor + viewer sets derived from the permissions
    // seed. Editors have write; anyone with any role (editor OR
    // viewer) is a viewer. Admins short-circuit both in the policy
    // mirror.
    const pagesById = new Map();
    for (const p of pages) {
        pagesById.set(p.id, {
            ...p,
            editors: new Set(),
            viewers: new Set(),
        });
    }
    for (const perm of pagePermissions) {
        const page = pagesById.get(perm.page_id);
        if (!page) continue;
        page.viewers.add(perm.user_id);
        if (perm.role === "editor") page.editors.add(perm.user_id);
    }

    const documentsByDocId = new Map();
    for (const [docId, state] of Object.entries(documents)) {
        documentsByDocId.set(docId, state);
    }

    return {
        users: usersById,
        workspaces: workspacesById,
        pages: pagesById,
        pagePermissions,
        documents: documentsByDocId,
    };
}
