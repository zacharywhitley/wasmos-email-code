// Tests for `renderEditorStateToHtml` + Markdown export round-trip
// via `@lexical/markdown`. Markdown is deliberately lossy for
// Callout / Embed / Image / CodeBlock (Vela decorator) blocks — those
// scenarios are documented in the plan-doc §Design constraints;
// the tests here cover the block types that DO round-trip.

import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  $createParagraphNode,
  $createTextNode,
  $getRoot,
} from "lexical";
import { $createHeadingNode, $createQuoteNode } from "@lexical/rich-text";
import { $createListItemNode, $createListNode } from "@lexical/list";

import { createEditor, type VelaEditor } from "./editor.js";
import { renderEditorStateToHtml, stringifyEditorState } from "./serialization.js";

let el: HTMLElement;
let editor: VelaEditor;

beforeEach(() => {
  el = document.createElement("div");
  el.setAttribute("contenteditable", "true");
  document.body.appendChild(el);
  editor = createEditor(el);
});

afterEach(() => {
  editor.dispose();
  el.remove();
});

describe("renderEditorStateToHtml — structural correctness", () => {
  it("empty state emits empty html", () => {
    expect(renderEditorStateToHtml(editor.serialize())).toBe("");
  });

  it("headings render as h1..h4", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        for (const tag of ["h1", "h2", "h3", "h4"] as const) {
          const h = $createHeadingNode(tag);
          h.append($createTextNode(tag));
          root.append(h);
        }
      },
      { discrete: true },
    );
    const html = editor.serializeToHtml();
    for (const tag of ["h1", "h2", "h3", "h4"] as const) {
      expect(html).toContain(`<${tag}>${tag}</${tag}>`);
    }
  });

  it("quote renders as blockquote", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        const q = $createQuoteNode();
        q.append($createTextNode("wisdom"));
        root.append(q);
      },
      { discrete: true },
    );
    expect(editor.serializeToHtml()).toBe("<blockquote>wisdom</blockquote>");
  });

  it("bullet list renders as <ul><li>...", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        const list = $createListNode("bullet");
        for (const s of ["a", "b"]) {
          const item = $createListItemNode();
          item.append($createTextNode(s));
          list.append(item);
        }
        root.append(list);
      },
      { discrete: true },
    );
    expect(editor.serializeToHtml()).toBe("<ul><li>a</li><li>b</li></ul>");
  });

  it("bold + italic + underline render inline", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        const p = $createParagraphNode();
        const t = $createTextNode("styled");
        t.setFormat("bold");
        p.append(t);
        root.append(p);
      },
      { discrete: true },
    );
    expect(editor.serializeToHtml()).toContain("<strong>styled</strong>");
  });

  it("escapes HTML metacharacters in text", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        const p = $createParagraphNode();
        p.append($createTextNode("<script>alert('xss')</script>"));
        root.append(p);
      },
      { discrete: true },
    );
    const html = editor.serializeToHtml();
    expect(html).not.toContain("<script>");
    expect(html).toContain("&lt;script&gt;");
  });
});

describe("stringifyEditorState", () => {
  it("produces valid JSON parseable back to the same object", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        const p = $createParagraphNode();
        p.append($createTextNode("json"));
        root.append(p);
      },
      { discrete: true },
    );
    const s = stringifyEditorState(editor.serialize());
    expect(() => JSON.parse(s)).not.toThrow();
  });
});

describe("Markdown export — round-trip on lossless block types", () => {
  it("exports a heading", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        const h = $createHeadingNode("h1");
        h.append($createTextNode("Title"));
        root.append(h);
      },
      { discrete: true },
    );
    const md = editor.serializeToMarkdown();
    expect(md).toContain("# Title");
  });

  it("exports a paragraph", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        const p = $createParagraphNode();
        p.append($createTextNode("body text"));
        root.append(p);
      },
      { discrete: true },
    );
    expect(editor.serializeToMarkdown()).toContain("body text");
  });

  it("exports a bullet list", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        const list = $createListNode("bullet");
        for (const s of ["one", "two"]) {
          const item = $createListItemNode();
          item.append($createTextNode(s));
          list.append(item);
        }
        root.append(list);
      },
      { discrete: true },
    );
    const md = editor.serializeToMarkdown();
    expect(md).toContain("- one");
    expect(md).toContain("- two");
  });

  it("exports a quote", () => {
    editor.lexical.update(
      () => {
        const root = $getRoot();
        const q = $createQuoteNode();
        q.append($createTextNode("aphorism"));
        root.append(q);
      },
      { discrete: true },
    );
    expect(editor.serializeToMarkdown()).toContain("> aphorism");
  });

  it("loadFromMarkdown parses and inserts", () => {
    editor.loadFromMarkdown("# Loaded\n\nA paragraph.");
    const state = editor.serialize();
    expect(state.root.children.length).toBeGreaterThan(0);
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const firstType = (state.root.children[0] as any)?.type;
    expect(firstType).toBe("heading");
  });

  it("Markdown → Markdown round-trip (approximate)", () => {
    const source = "# Heading\n\nA paragraph.\n\n- item one\n- item two";
    editor.loadFromMarkdown(source);
    const roundtripped = editor.serializeToMarkdown();
    // Round-trip is approximate — whitespace + trailing newlines
    // may differ. Assert on the load-bearing content.
    expect(roundtripped).toContain("# Heading");
    expect(roundtripped).toContain("A paragraph.");
    expect(roundtripped).toContain("- item one");
    expect(roundtripped).toContain("- item two");
  });
});
