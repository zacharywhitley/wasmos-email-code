# @vela/rich-text

Vela-shaped block editor built on Lexical's vanilla core.

Ships:

- A `createEditor(rootEl, options?)` constructor that wraps Lexical
  with the Vela block registry (paragraph / heading / list / quote /
  code / image / embed / callout / divider), Vela-standard theme
  classes, and Markdown-shortcut wiring.
- A `stateCell()` bridge that exposes editor state as a
  `@vela/reactive` `ReadonlyCell<SerializedEditorState>` — the
  reactive substrate for auto-save, word-count, dirty-flag, cross-tab
  sync, and every other "watch the state" surface.
- A `bindToDocument(editor, doc, options?)` adapter that wires a
  `@wasmos/rich-text-doc` `Document` handle for load + debounced
  auto-save + subscribe-driven peer merge.
- Serialization helpers: `serializeToMarkdown()` (via
  `@lexical/markdown`), `serializeToHtml()` (deterministic
  structural render), `stringifyEditorState()` (canonical JSON).

Row A2 of the [block-based rich-text editor plan](../../docs/vela-rich-text-editor.md).
Ships on top of [row A1](../rich-text-doc/) (2026-08-09).

## Install

```bash
pnpm add @vela/rich-text @wasmos/rich-text-doc @wasmos/blob-store @vela/reactive @vela/code-render
```

## Worked example

```ts
import { createEditor, bindToDocument } from "@vela/rich-text";
import { createInMemoryDocumentStore } from "@wasmos/rich-text-doc";
import { createInMemoryBlobStore } from "@wasmos/blob-store";
import { highlight } from "@vela/code-render";

// Mount the editor.
const rootEl = document.getElementById("editor")!;
const blobs = createInMemoryBlobStore();
const editor = createEditor(rootEl, {
  // Wire the code-block DecoratorNode's highlighter to
  // @vela/code-render. Optional — code blocks fall back to plain
  // <pre><code> without one.
  codeBlockHighlighter: (code, lang) =>
    highlight(code, { language: lang ?? "text", theme: "github-dark" }),
  // Wire the image DecoratorNode's loader to @wasmos/blob-store's
  // get(). Optional — image blocks fall back to whatever
  // `initialDataUrl` was provided at construction.
  imageLoader: async (key) => {
    const { bytes, metadata } = await blobs.get(key);
    const blob = new Blob([bytes], { type: metadata.contentType });
    return URL.createObjectURL(blob);
  },
});

// Bind to a wasmos:rich-text-doc document.
const store = createInMemoryDocumentStore();
const meta = await store.createDocument("My draft");
const doc = store.document(meta.id);
const handle = bindToDocument(editor, doc, { debounceMs: 500 });

// Consume the reactive state cell for a live word-count.
const cell = editor.stateCell();
cell.subscribe((state) => {
  console.log("state changed", state.root.children.length, "blocks");
});

// Tear down when leaving the page.
window.addEventListener("beforeunload", () => {
  handle.dispose();
  editor.dispose();
});
```

## API surface

```ts
createEditor(rootEl, options?): VelaEditor;

interface VelaEditor {
  stateCell(): ReadonlyCell<SerializedEditorState>;
  serialize(): SerializedEditorState;
  serializeToMarkdown(): string;
  serializeToHtml(): string;
  deserialize(state: SerializedEditorState): void;
  loadFromMarkdown(markdown: string): void;
  setEditable(editable: boolean): void;
  isEditable(): boolean;
  dispose(): void;
  readonly lexical: LexicalEditor;   // ← escape hatch
}

bindToDocument(editor, doc, options?): BindingHandle;

interface BindingHandle {
  version(): bigint | null;
  flush(): Promise<void>;
  dispose(): void;
}
```

### The `.lexical` escape hatch

`VelaEditor.lexical` is the raw `LexicalEditor` instance. Reach for
it when you need to:

- Register a custom command (`editor.lexical.registerCommand(...)`)
- Add a bespoke node transform
  (`editor.lexical.registerNodeTransform(...)`)
- Wire a custom mutation listener
  (`editor.lexical.registerMutationListener(...)`)
- Insert a Lexical node type Vela doesn't yet ship

**Trade-off** (per [plan-doc §Design calls](../../docs/vela-rich-text-editor.md#design-calls-to-make-at-landing-time)):
exposing this locks callers to Lexical's API. A future Vela major
may insulate the surface, at which point escape-hatch consumers are
on the hook to adapt. Extension code is invited to prefer Vela's
public surface (`createEditor(..., { additionalNodes: [...] })` for
custom nodes) over `.lexical` when both work.

### Auto-save debounce lives in `bindToDocument`

Per [plan-doc §Design calls](../../docs/vela-rich-text-editor.md#design-calls-to-make-at-landing-time):
the auto-save debounce is a `bindToDocument` option, not an editor
setting. Rationale:

- The debounce is a persistence concern, not an editor concern.
- Consumers wiring the editor without persistence (a preview pane,
  an SSR pass) pay no debounce cost.
- Callers wiring MULTIPLE documents (a preview alongside the editor
  binding to a draft store) get independent debounce values per
  binding.

### Image blocks: blob-store key + initial data URL

Per [plan-doc §Design calls](../../docs/vela-rich-text-editor.md#design-calls-to-make-at-landing-time):
image blocks store the blob-store key as a data attribute (so a
cross-device share is safe) and accept an optional `initialDataUrl`
for the first paint (so an offline / no-provider consumer sees
something). The persisted `SerializedImageNode` carries the key +
alt + dimensions; the initial data URL is NOT serialized.

### Cross-tab conflict: last-writer-wins in Phase A

`bindToDocument` uses the store's optimistic-concurrency
`expected_version`. On conflict, the adapter reloads the current
state, deserializes it into the editor (blowing away in-flight
edits — the last-writer-wins clause of the plan doc), and retries
the write once. Repeated conflicts flow through `options.onError`.

Phase B (CRDT-backed provider) swaps this for a proper merge; the
adapter's surface stays the same.

## Subpath imports

The package's `exports` field surfaces individual entry points for
tighter tree-shaking:

```ts
import { createEditor } from "@vela/rich-text/editor";
import { bindToDocument } from "@vela/rich-text/doc-adapter";
import { $createCalloutNode } from "@vela/rich-text/nodes";
import { renderEditorStateToHtml } from "@vela/rich-text/serialization";
```

## Vela block types

Every block type has an `$create*` factory (idiomatic Lexical) and
an `$is*` predicate. Custom blocks (image / embed / callout / code
DecoratorNode / horizontal-rule / vela-code-block) round-trip
through `SerializedEditorState` JSON. See [`src/nodes/`](./src/nodes/)
for the individual node files.

| Type | Node class | Serialized `type` |
|---|---|---|
| Paragraph | `ParagraphNode` (Lexical built-in) | `paragraph` |
| Heading (h1-h6) | `HeadingNode` (`@lexical/rich-text`) | `heading` |
| Bullet / ordered / check list | `ListNode` + `ListItemNode` (`@lexical/list`) | `list` / `listitem` |
| Quote | `QuoteNode` (`@lexical/rich-text`) | `quote` |
| Native code block (in-place tokens) | `NativeCodeNode` (`@lexical/code`) | `code` |
| Vela code block (display-first) | `CodeBlockNode` | `vela-code-block` |
| Image | `ImageNode` | `vela-image` |
| Embed (link / video / PDF / custom) | `EmbedNode` | `vela-embed` |
| Callout (Notion-style aside) | `CalloutNode` | `vela-callout` |
| Horizontal rule | `HorizontalRuleNode` | `vela-horizontal-rule` |
| Link | `LinkNode` (`@lexical/link`) | `link` |

## Testing

```bash
pnpm -F @vela/rich-text test
```

The suite is happy-dom-backed; Lexical mounts against a synthetic
`contenteditable` element and every block type's serialize +
deserialize round-trip is asserted.
