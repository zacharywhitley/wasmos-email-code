// examples/vela-rich-text-demo - worked example for @vela/rich-text.
//
// Full-page block editor mounted against an in-memory
// wasmos:rich-text-doc document store. A live sidebar renders the
// reactive stateCell as pretty JSON. A small pair of buttons force
// an immediate flush + reload from the store.
//
// This mirrors the plan-doc's Phase A "What a developer sees":
//
//   1. Create an in-memory document store + a blob store for images.
//   2. Create a document, then seed one image blob so the editor
//      demonstrates a live blob-store handoff.
//   3. Create a Vela editor wired to the code-render highlighter +
//      the blob-store image loader.
//   4. Bind the editor to the document via bindToDocument().
//   5. Subscribe the sidebar to the stateCell so it renders live.
//   6. Prime the editor with a Markdown seed that exercises every
//      lossless block type (heading / paragraph / list / quote /
//      code fence).

import { createEditor, bindToDocument } from "@vela/rich-text";
import {
    $createCalloutNode,
    $createImageNode,
    $createHorizontalRuleNode,
} from "@vela/rich-text/nodes";
import { $createParagraphNode, $createTextNode, $getRoot } from "lexical";
import { createInMemoryDocumentStore } from "@wasmos/rich-text-doc";
import { createInMemoryBlobStore } from "@wasmos/blob-store";
import { highlight } from "@vela/code-render";

// ------------------------------------------------------------------
// DOM handles
// ------------------------------------------------------------------

const editorEl = document.getElementById("editor");
const stateEl = document.getElementById("state-json");
const versionEl = document.getElementById("version");
const statusEl = document.getElementById("status");
const saveBtn = document.getElementById("save");
const loadBtn = document.getElementById("load");

function setStatus(msg) {
    statusEl.textContent = msg;
}

// ------------------------------------------------------------------
// In-memory stores + one seed blob
// ------------------------------------------------------------------

const blobs = createInMemoryBlobStore();
const docs = createInMemoryDocumentStore();

// A tiny transparent PNG so the image block's decorator has
// something to hydrate. Base64 payload is 1x1 transparent PNG.
const SEED_PNG_B64 =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
const SEED_KEY = "images/hero.png";

function base64ToBytes(b64) {
    const raw = atob(b64);
    const bytes = new Uint8Array(raw.length);
    for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i);
    return bytes;
}

async function bootStores() {
    await blobs.put({
        key: SEED_KEY,
        contentType: "image/png",
        bytes: base64ToBytes(SEED_PNG_B64),
    });
    const meta = await docs.createDocument("Demo document");
    return docs.document(meta.id);
}

// ------------------------------------------------------------------
// Editor construction
// ------------------------------------------------------------------

async function boot() {
    setStatus("booting stores…");
    const doc = await bootStores();

    setStatus("creating editor…");
    const editor = createEditor(editorEl, {
        namespace: "vela-rich-text-demo",
        codeBlockHighlighter: (code, lang) =>
            highlight(code, {
                language: lang ?? "text",
                theme: "github-dark",
            }),
        imageLoader: async (key) => {
            const { bytes, metadata } = await blobs.get(key);
            const blob = new Blob([bytes], { type: metadata.contentType });
            return URL.createObjectURL(blob);
        },
    });

    // Prime the editor with a Markdown seed BEFORE bindToDocument
    // wires the initial load (bindToDocument will see the fresh doc
    // has version 0, so it keeps whatever we've put in the editor).
    editor.loadFromMarkdown(SEED_MARKDOWN);

    // Inject a decorator-node example ONCE the Markdown seed lands -
    // Markdown can't express image / callout / hr, but the editor
    // can hold them from a JS-side edit. This is the plan-doc's
    // Phase A demonstration of the block registry surface.
    editor.lexical.update(
        () => {
            const root = $getRoot();
            root.append($createHorizontalRuleNode());
            root.append($createImageNode({ blobKey: SEED_KEY, alt: "hero" }));
            const callout = $createCalloutNode({
                icon: "★",
                colorRole: "warning",
            });
            const p = $createParagraphNode();
            p.append(
                $createTextNode(
                    "This callout was inserted via the JS-side block registry - Markdown can't express it, but the editor can hold it.",
                ),
            );
            callout.append(p);
            root.append(callout);
        },
        { discrete: true },
    );

    setStatus("binding to document…");
    const handle = bindToDocument(editor, doc, {
        debounceMs: 500,
        onWrite: (version) => {
            versionEl.textContent = `v${version}`;
            setStatus(`saved at v${version}`);
        },
        onError: (err) => {
            setStatus(`error: ${err?.message ?? String(err)}`);
        },
    });

    // ------------------------------------------------------------
    // Reactive sidebar
    // ------------------------------------------------------------
    const cell = editor.stateCell();
    const paintSidebar = (state) => {
        stateEl.textContent = JSON.stringify(state, null, 2);
    };
    paintSidebar(cell.get());
    cell.subscribe(paintSidebar);

    // ------------------------------------------------------------
    // Wire buttons
    // ------------------------------------------------------------
    saveBtn.addEventListener("click", async () => {
        setStatus("flushing…");
        try {
            await handle.flush();
            setStatus(`saved at v${handle.version()}`);
        } catch (err) {
            setStatus(`save failed: ${err?.message ?? String(err)}`);
        }
    });

    loadBtn.addEventListener("click", async () => {
        setStatus("reloading from store…");
        try {
            const bytes = await doc.load();
            if (bytes.length === 0) {
                setStatus("store has no state; keeping editor as-is");
                return;
            }
            const parsed = JSON.parse(new TextDecoder().decode(bytes));
            editor.deserialize(parsed);
            setStatus(`reloaded at v${handle.version()}`);
        } catch (err) {
            setStatus(`reload failed: ${err?.message ?? String(err)}`);
        }
    });

    // Kick a first save so the sidebar's "vN" indicator moves off 0.
    await handle.flush();
    setStatus(
        `ready · editor bound to doc.id=${doc.id.slice(0, 8)}…  · debounceMs=500`,
    );
}

// ------------------------------------------------------------------
// Seed content
// ------------------------------------------------------------------

const SEED_MARKDOWN = `# @vela/rich-text demo

This is a Vela block editor built on **Lexical** with a Vela-shaped
block registry. Try:

- **Ctrl+B** for bold
- Type \`#\` at the start of a line for a heading
- Type \`-\` for a bullet list
- Type \`>\` for a blockquote
- Type \`\`\`js\` to open a code fence

The sidebar to the right shows the *live* \`SerializedEditorState\`
JSON - it updates on every accepted change via the reactive
\`stateCell()\`.

## Persistence

Every change is coalesced into a single \`applyPatch\` call against
the in-memory \`wasmos:rich-text-doc\` document, via
\`bindToDocument(editor, doc, { debounceMs: 500 })\`. Watch the
version indicator tick after every edit lull.
`;

boot().catch((err) => {
    console.error(err);
    setStatus(`boot failed: ${err?.message ?? String(err)}`);
});
