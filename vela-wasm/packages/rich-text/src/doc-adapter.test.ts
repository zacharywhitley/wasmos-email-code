// Tests for `bindToDocument` — the JS-side adapter between a
// `VelaEditor` and a `@wasmos/rich-text-doc` `Document` handle.
//
// Every test builds an in-memory document store (the reference
// provider `createInMemoryDocumentStore` ships in `@wasmos/rich-text-doc`),
// creates a fresh document, wires it to an editor, and asserts the
// binding invariants: initial load, debounced write, incoming-patch
// merge, dispose.

import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { $createParagraphNode, $createTextNode, $getRoot } from "lexical";
import { createInMemoryDocumentStore } from "@wasmos/rich-text-doc";

import { createEditor, type VelaEditor } from "./editor.js";
import { bindToDocument, type BindingHandle } from "./doc-adapter.js";
import { stringifyEditorState } from "./serialization.js";

const encoder = new TextEncoder();

function mount(): { el: HTMLElement; editor: VelaEditor } {
  const el = document.createElement("div");
  el.setAttribute("contenteditable", "true");
  document.body.appendChild(el);
  const editor = createEditor(el);
  return { el, editor };
}

function unmount(el: HTMLElement, editor: VelaEditor): void {
  editor.dispose();
  el.remove();
}

function sleep(ms: number): Promise<void> {
  return new Promise((res) => setTimeout(res, ms));
}

describe("bindToDocument — initial load", () => {
  let el: HTMLElement;
  let editor: VelaEditor;
  let handle: BindingHandle | null = null;

  beforeEach(() => {
    const m = mount();
    el = m.el;
    editor = m.editor;
  });

  afterEach(() => {
    handle?.dispose();
    unmount(el, editor);
  });

  it("skips load for a fresh (v0) document", async () => {
    const store = createInMemoryDocumentStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    handle = bindToDocument(editor, doc, { debounceMs: 0 });
    await sleep(5);
    expect(handle.version()).toBe(0n);
    // Editor state remains empty (no prior state to load).
    expect(editor.serialize().root.children).toEqual([]);
  });

  it("loads existing state into the editor", async () => {
    const store = createInMemoryDocumentStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    const seed = {
      root: {
        type: "root",
        version: 1,
        format: "",
        indent: 0,
        direction: null,
        children: [
          {
            type: "paragraph",
            version: 1,
            format: "",
            indent: 0,
            direction: null,
            textFormat: 0,
            textStyle: "",
            children: [
              {
                type: "text",
                version: 1,
                text: "loaded",
                format: 0,
                mode: "normal",
                style: "",
                detail: 0,
              },
            ],
          },
        ],
      },
    };
    const bytes = encoder.encode(JSON.stringify(seed));
    await doc.applyPatch(bytes, 0n);
    handle = bindToDocument(editor, doc, { debounceMs: 0 });
    await sleep(20);
    const state = editor.serialize();
    expect(state.root.children.length).toBe(1);
    expect(state.root.children[0]?.type).toBe("paragraph");
  });
});

describe("bindToDocument — debounced write", () => {
  let el: HTMLElement;
  let editor: VelaEditor;
  let handle: BindingHandle | null = null;

  beforeEach(() => {
    const m = mount();
    el = m.el;
    editor = m.editor;
  });

  afterEach(() => {
    handle?.dispose();
    unmount(el, editor);
  });

  it("coalesces multiple edits into a single write", async () => {
    const store = createInMemoryDocumentStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    let writes = 0;
    handle = bindToDocument(editor, doc, {
      debounceMs: 30,
      onWrite: () => {
        writes += 1;
      },
    });
    // Two edits inside the debounce window — should coalesce to one write.
    editor.lexical.update(
      () => {
        const root = $getRoot();
        const p = $createParagraphNode();
        p.append($createTextNode("one"));
        root.append(p);
      },
      { discrete: true },
    );
    editor.lexical.update(
      () => {
        const root = $getRoot();
        const first = root.getChildren()[0];
        if (first) first.remove();
        const p = $createParagraphNode();
        p.append($createTextNode("two"));
        root.append(p);
      },
      { discrete: true },
    );
    await handle.flush();
    expect(writes).toBe(1);
    // The persisted state reflects the LAST edit.
    const loaded = await doc.load();
    const text = new TextDecoder().decode(loaded);
    expect(text).toContain("two");
    expect(text).not.toContain("one");
  });

  it("writes update the store's version monotonically", async () => {
    const store = createInMemoryDocumentStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    handle = bindToDocument(editor, doc, { debounceMs: 0 });
    // Wait for initial load's version tracking to settle.
    await sleep(5);
    for (let i = 0; i < 3; i++) {
      editor.lexical.update(
        () => {
          const root = $getRoot();
          root.clear();
          const p = $createParagraphNode();
          p.append($createTextNode(`edit ${i}`));
          root.append(p);
        },
        { discrete: true },
      );
      await handle.flush();
    }
    const finalMeta = await doc.getMetadata();
    expect(finalMeta.version).toBe(3n);
    expect(handle.version()).toBe(3n);
  });

  it("`flush()` forces the pending write immediately", async () => {
    const store = createInMemoryDocumentStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    handle = bindToDocument(editor, doc, { debounceMs: 10_000 });
    editor.lexical.update(
      () => {
        const root = $getRoot();
        const p = $createParagraphNode();
        p.append($createTextNode("flushed"));
        root.append(p);
      },
      { discrete: true },
    );
    await handle.flush();
    const bytes = await doc.load();
    expect(new TextDecoder().decode(bytes)).toContain("flushed");
  });

  it("skips a no-op write (byte-identical state)", async () => {
    const store = createInMemoryDocumentStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    let writes = 0;
    handle = bindToDocument(editor, doc, {
      debounceMs: 0,
      onWrite: () => {
        writes += 1;
      },
    });
    // First edit triggers a write.
    editor.lexical.update(
      () => {
        const root = $getRoot();
        const p = $createParagraphNode();
        p.append($createTextNode("same"));
        root.append(p);
      },
      { discrete: true },
    );
    await handle.flush();
    expect(writes).toBe(1);
    // Second update produces the same JSON (setEditorState to same
    // snapshot) — should not trigger a second write.
    const snap = editor.serialize();
    editor.deserialize(snap);
    await handle.flush();
    expect(writes).toBe(1);
  });
});

describe("bindToDocument — incoming patch merge", () => {
  let el: HTMLElement;
  let editor: VelaEditor;
  let handle: BindingHandle | null = null;

  beforeEach(() => {
    const m = mount();
    el = m.el;
    editor = m.editor;
  });

  afterEach(() => {
    handle?.dispose();
    unmount(el, editor);
  });

  it("merges an incoming patch into the editor", async () => {
    const store = createInMemoryDocumentStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    let incomingSeen = 0;
    handle = bindToDocument(editor, doc, {
      debounceMs: 0,
      onIncoming: () => {
        incomingSeen += 1;
      },
    });
    // Wait for the subscription to be established (after initial load).
    await sleep(10);
    // Fire an external write.
    const incoming = {
      root: {
        type: "root",
        version: 1,
        format: "",
        indent: 0,
        direction: null,
        children: [
          {
            type: "paragraph",
            version: 1,
            format: "",
            indent: 0,
            direction: null,
            textFormat: 0,
            textStyle: "",
            children: [
              {
                type: "text",
                version: 1,
                text: "from peer",
                format: 0,
                mode: "normal",
                style: "",
                detail: 0,
              },
            ],
          },
        ],
      },
    };
    await doc.applyPatch(encoder.encode(JSON.stringify(incoming)), 0n);
    // Wait for the async subscribe callback to fire.
    await sleep(20);
    const state = editor.serialize();
    expect(state.root.children.length).toBe(1);
    expect(incomingSeen).toBeGreaterThanOrEqual(1);
  });

  it("ignores an echo of our own write", async () => {
    const store = createInMemoryDocumentStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    let incomingSeen = 0;
    handle = bindToDocument(editor, doc, {
      debounceMs: 0,
      onIncoming: () => {
        incomingSeen += 1;
      },
    });
    await sleep(5);
    editor.lexical.update(
      () => {
        const root = $getRoot();
        const p = $createParagraphNode();
        p.append($createTextNode("mine"));
        root.append(p);
      },
      { discrete: true },
    );
    await handle.flush();
    await sleep(20);
    // The subscribe loop saw the echo of our write; the adapter
    // filtered it — onIncoming did NOT fire.
    expect(incomingSeen).toBe(0);
  });
});

describe("bindToDocument — dispose", () => {
  let el: HTMLElement;
  let editor: VelaEditor;

  beforeEach(() => {
    const m = mount();
    el = m.el;
    editor = m.editor;
  });

  afterEach(() => {
    unmount(el, editor);
  });

  it("stops writing after dispose", async () => {
    const store = createInMemoryDocumentStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    let writes = 0;
    const handle = bindToDocument(editor, doc, {
      debounceMs: 0,
      onWrite: () => {
        writes += 1;
      },
    });
    editor.lexical.update(
      () => {
        const root = $getRoot();
        const p = $createParagraphNode();
        p.append($createTextNode("first"));
        root.append(p);
      },
      { discrete: true },
    );
    await handle.flush();
    expect(writes).toBe(1);
    handle.dispose();
    editor.lexical.update(
      () => {
        const root = $getRoot();
        root.clear();
        const p = $createParagraphNode();
        p.append($createTextNode("after"));
        root.append(p);
      },
      { discrete: true },
    );
    await sleep(20);
    expect(writes).toBe(1);
  });

  it("dispose is idempotent", async () => {
    const store = createInMemoryDocumentStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    const handle = bindToDocument(editor, doc, { debounceMs: 0 });
    handle.dispose();
    expect(() => handle.dispose()).not.toThrow();
  });

  it("cancels pending debounced write on dispose", async () => {
    const store = createInMemoryDocumentStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    let writes = 0;
    const handle = bindToDocument(editor, doc, {
      debounceMs: 10_000,
      onWrite: () => {
        writes += 1;
      },
    });
    editor.lexical.update(
      () => {
        const root = $getRoot();
        const p = $createParagraphNode();
        p.append($createTextNode("queued"));
        root.append(p);
      },
      { discrete: true },
    );
    handle.dispose();
    await sleep(30);
    expect(writes).toBe(0);
  });
});

describe("stringifyEditorState — canonical bytes", () => {
  it("produces stable output for the same state", () => {
    const state = {
      root: {
        type: "root",
        version: 1,
        format: "",
        indent: 0,
        direction: null,
        children: [],
      },
    };
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const a = stringifyEditorState(state as any);
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const b = stringifyEditorState(state as any);
    expect(a).toBe(b);
  });
});
